//! Scheduled tasks: a prompt (or a skill) run on a cron schedule while the
//! app is open, each run in its own chat. Times are local.
//!
//! A schedule is a five-field cron expression (`minute hour day month
//! weekday`, with `*`, lists, ranges, `*/n` steps and three-letter names) or
//! one of these phrases (case and extra spaces do not matter):
//!
//! - `every minute`, `every 15 minutes`, `hourly`, `every hour`, `every 2 hours`
//! - `daily`, `every day`, `every day at 8am`, `daily at 18:30`
//! - `every weekday at 8am` (Monday to Friday), `every weekend at 10am`
//! - `every monday at 9:15am`, `every mon, wed and fri at noon`
//! - `weekly` (Sunday at midnight), `monthly` (the 1st at midnight)
//! - `every month on the 15th at 9am`
//!
//! Times: `8am`, `8:30 pm`, `08:30`, `20:00`, `noon`, `midnight`. Phrases
//! without a time run at midnight.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use chrono::{Datelike, Duration, Local, NaiveDate, NaiveDateTime, TimeZone, Timelike};
use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use crate::llm::{Message, ToolSpec};
use crate::store::{NewConversation, Schedule, Store, now};
use crate::subagents::Runner;
use crate::tools::safety::Guard;
use crate::tools::{Tool, ToolResult, arg};

/// Approval kinds the owner may pre-approve for a task, with labels for the UI.
pub const PREAPPROVABLE: &[(&str, &str)] =
    &[("command", "Run commands"), ("code", "Run scripts"), ("write", "Write files"), ("patch", "Edit files")];

/// A parsed schedule: one bit per allowed value of each field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cron {
    minutes: u64,
    hours: u64,
    days: u64,
    months: u64,
    weekdays: u64,
    any_day: bool,
    any_weekday: bool,
}

const DAYS: &[&str] = &["sun", "mon", "tue", "wed", "thu", "fri", "sat"];
const MONTHS: &[&str] = &["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];

/// Bits for one cron field and whether it was `*`.
fn field(text: &str, min: u32, max: u32, names: &[&str], name_base: u32) -> Result<(u64, bool), String> {
    let mut bits = 0u64;
    let value = |s: &str| -> Result<u32, String> {
        if let Some(i) = names.iter().position(|n| s.eq_ignore_ascii_case(n)) {
            return Ok(i as u32 + name_base);
        }
        s.parse::<u32>().map_err(|_| format!("`{s}` is not a number"))
    };
    for part in text.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((r, s)) => (r, s.parse::<u32>().ok().filter(|s| *s > 0).ok_or_else(|| format!("bad step in `{part}`"))?),
            None => (part, 1),
        };
        let (lo, hi) = match range {
            "*" => (min, max),
            r => match r.split_once('-') {
                Some((a, b)) => (value(a)?, value(b)?),
                None if step > 1 => (value(r)?, max),
                None => (value(r)?, value(r)?),
            },
        };
        if lo < min || hi > max || lo > hi {
            return Err(format!("`{part}` is outside {min}-{max}"));
        }
        for v in (lo..=hi).step_by(step as usize) {
            bits |= 1 << v;
        }
    }
    Ok((bits, text == "*"))
}

impl Cron {
    /// A five-field cron expression.
    pub fn parse_cron(expr: &str) -> Result<Self, String> {
        let f: Vec<&str> = expr.split_whitespace().collect();
        let [m, h, dom, mon, dow] = f[..] else { return Err("a cron expression has five fields".into()) };
        let (minutes, _) = field(m, 0, 59, &[], 0)?;
        let (hours, _) = field(h, 0, 23, &[], 0)?;
        let (days, any_day) = field(dom, 1, 31, &[], 0)?;
        let (months, _) = field(mon, 1, 12, MONTHS, 1)?;
        let (mut weekdays, any_weekday) = field(dow, 0, 7, DAYS, 0)?;
        if weekdays & (1 << 7) != 0 {
            weekdays = (weekdays | 1) & !(1 << 7); // 7 is Sunday too
        }
        Ok(Self { minutes, hours, days, months, weekdays, any_day, any_weekday })
    }

    fn day_matches(&self, d: NaiveDate) -> bool {
        let dom = self.days & (1 << d.day()) != 0;
        let dow = self.weekdays & (1 << d.weekday().num_days_from_sunday()) != 0;
        // Standard cron: when both are restricted, either one matching is enough.
        match (self.any_day, self.any_weekday) {
            (true, true) => true,
            (true, false) => dow,
            (false, true) => dom,
            (false, false) => dom || dow,
        }
    }

    /// The first matching minute strictly after `after`, within four years.
    pub fn next_after(&self, after: NaiveDateTime) -> Option<NaiveDateTime> {
        let mut t = after.with_second(0)?.with_nanosecond(0)? + Duration::minutes(1);
        let limit = after + Duration::days(366 * 4);
        while t <= limit {
            if self.months & (1 << t.month()) == 0 {
                let (y, m) = if t.month() == 12 { (t.year() + 1, 1) } else { (t.year(), t.month() + 1) };
                t = NaiveDate::from_ymd_opt(y, m, 1)?.and_hms_opt(0, 0, 0)?;
            } else if !self.day_matches(t.date()) {
                t = (t.date() + Duration::days(1)).and_hms_opt(0, 0, 0)?;
            } else if self.hours & (1 << t.hour()) == 0 {
                t = t.with_minute(0)? + Duration::hours(1);
            } else if self.minutes & (1 << t.minute()) == 0 {
                t += Duration::minutes(1);
            } else {
                return Some(t);
            }
        }
        None
    }

    /// Next run as epoch ms after `now_ms`, in local time. Skips times a DST change removes.
    pub fn next_run(&self, now_ms: i64) -> Option<i64> {
        let mut t = Local.timestamp_millis_opt(now_ms).single()?.naive_local();
        for _ in 0..1000 {
            t = self.next_after(t)?;
            if let Some(local) = Local.from_local_datetime(&t).earliest() {
                return Some(local.timestamp_millis());
            }
        }
        None
    }
}

/// `8am`, `8:30 pm`, `08:30`, `noon`, `midnight` as (hour, minute).
fn parse_time(text: &str) -> Result<(u32, u32), String> {
    let t = text.trim().replace(' ', "");
    match t.as_str() {
        "noon" | "midday" => return Ok((12, 0)),
        "midnight" => return Ok((0, 0)),
        _ => {}
    }
    let (clock, suffix) = match t.strip_suffix("am").or_else(|| t.strip_suffix("a.m.")) {
        Some(c) => (c, Some(false)),
        None => match t.strip_suffix("pm").or_else(|| t.strip_suffix("p.m.")) {
            Some(c) => (c, Some(true)),
            None => (t.as_str(), None),
        },
    };
    let (h, m) = clock.split_once(':').unwrap_or((clock, "0"));
    let bad = || format!("`{text}` is not a time like 8am, 8:30pm or 20:00");
    let (mut h, m): (u32, u32) = (h.parse().map_err(|_| bad())?, m.parse().map_err(|_| bad())?);
    if let Some(pm) = suffix {
        if !(1..=12).contains(&h) {
            return Err(bad());
        }
        h = match (h, pm) {
            (12, false) => 0,
            (12, true) => 12,
            (h, true) => h + 12,
            (h, false) => h,
        };
    }
    if h > 23 || m > 59 {
        return Err(bad());
    }
    Ok((h, m))
}

/// A phrase from the module docs as a cron expression.
pub fn phrase_to_cron(phrase: &str) -> Result<String, String> {
    let text = phrase.trim().to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ");
    let (when, time) = match text.split_once(" at ") {
        Some((w, t)) => (w.to_string(), Some(parse_time(t)?)),
        None => (text.clone(), None),
    };
    let when = when.strip_prefix("every ").map(str::to_string).unwrap_or(when);
    let (h, m) = time.unwrap_or((0, 0));
    let no_time = |cron: String| if time.is_some() { Err(format!("`{phrase}` can't take a time")) } else { Ok(cron) };
    let n = |s: &str| s.parse::<u32>().map_err(|_| format!("`{s}` is not a number"));
    let words: Vec<&str> = when.split(' ').collect();
    let unknown = || {
        format!("`{phrase}` is not a schedule I know. Try a cron expression or a phrase like \"every weekday at 8am\" or \"every 2 hours\".")
    };
    match words[..] {
        ["minute"] => no_time("* * * * *".into()),
        [k, "minutes"] if (1..=59).contains(&n(k)?) => no_time(format!("*/{} * * * *", n(k)?)),
        ["hourly"] | ["hour"] => no_time("0 * * * *".into()),
        [k, "hours"] if (1..=23).contains(&n(k)?) => no_time(format!("0 */{} * * *", n(k)?)),
        ["daily"] | ["day"] => Ok(format!("{m} {h} * * *")),
        ["weekday"] | ["weekdays"] => Ok(format!("{m} {h} * * 1-5")),
        ["weekend"] | ["weekends"] => Ok(format!("{m} {h} * * 0,6")),
        ["weekly"] | ["week"] => Ok(format!("{m} {h} * * 0")),
        ["monthly"] | ["month"] => Ok(format!("{m} {h} 1 * *")),
        ["month", "on", "the", day] | ["month", "on", day] => {
            let d = n(day.trim_end_matches(|c: char| c.is_alphabetic()))?;
            if !(1..=31).contains(&d) {
                return Err(unknown());
            }
            Ok(format!("{m} {h} {d} * *"))
        }
        _ => {
            // A list of weekday names: "monday", "mon, wed and fri".
            let mut days = Vec::new();
            for w in when.split([',', ' ']).filter(|w| !w.is_empty() && *w != "and") {
                let w = w.trim_end_matches('s'); // "mondays"
                let i = DAYS.iter().position(|d| w.len() >= 3 && d.starts_with(&w[..3]) && w.chars().all(char::is_alphabetic));
                match i {
                    Some(i) if !days.contains(&i) => days.push(i),
                    Some(_) => {}
                    None => return Err(unknown()),
                }
            }
            if days.is_empty() {
                return Err(unknown());
            }
            days.sort();
            Ok(format!("{m} {h} * * {}", days.iter().map(|d| d.to_string()).collect::<Vec<_>>().join(",")))
        }
    }
}

/// A cron expression or a phrase.
pub fn parse(spec: &str) -> Result<Cron, String> {
    let spec = spec.trim();
    let looks_like_cron = spec.split_whitespace().count() == 5 && !spec.to_lowercase().starts_with("every");
    if looks_like_cron { Cron::parse_cron(spec) } else { Cron::parse_cron(&phrase_to_cron(spec)?) }
}

/// Task ids with a run in progress in this process, so a slow run is not doubled up.
static RUNNING: Mutex<Option<HashSet<i64>>> = Mutex::new(None);

fn set_running(id: i64, on: bool) -> bool {
    let mut guard = RUNNING.lock().unwrap();
    let set = guard.get_or_insert_with(HashSet::new);
    if on { set.insert(id) } else { set.remove(&id) }
}

/// Tasks due at `now`, each returned once: their next run moves past `now`
/// before they are returned. Runs missed while the app was closed show up
/// here once on the next launch, however many were missed. A task still
/// running from its last slot is skipped for this slot.
pub fn take_due(store: &Mutex<Store>, now_ms: i64) -> Vec<Schedule> {
    let store = store.lock().unwrap();
    let due = store.due_schedules(now_ms).unwrap_or_default();
    let mut out = Vec::new();
    for s in due {
        let next = parse(&s.spec).ok().and_then(|c| c.next_run(now_ms));
        let _ = store.mark_schedule(s.id, Some(next), None, s.last_status.as_deref().unwrap_or(""), None);
        let busy = RUNNING.lock().unwrap().as_ref().is_some_and(|r| r.contains(&s.id));
        if !busy {
            out.push(s);
        }
    }
    out
}

/// The first message of a run: the skill's instructions (if any), then the prompt.
fn opening_message(s: &Schedule, skills_dir: &std::path::Path, disabled: &[String]) -> Result<String, String> {
    let mut text = String::new();
    if let Some(name) = s.skill.as_deref().filter(|n| !n.is_empty()) {
        let skill = crate::skills::load(skills_dir, name, disabled)?;
        text.push_str(&format!("Follow the skill `{}` ({}):\n\n{}\n\n", skill.name, skill.description, skill.body));
    }
    text.push_str(s.prompt.trim());
    if text.trim().is_empty() {
        return Err("the task has no prompt or skill".into());
    }
    Ok(text)
}

/// Runs one task in a new chat marked as scheduled and records how it went.
/// Returns the chat's id.
pub async fn run_task(store: Arc<Mutex<Store>>, runner: Arc<dyn Runner>, s: Schedule, skills_dir: PathBuf, disabled: Vec<String>) -> Option<i64> {
    let started = now();
    let opening = match opening_message(&s, &skills_dir, &disabled) {
        Ok(t) => t,
        Err(e) => {
            let _ = store.lock().unwrap().mark_schedule(s.id, None, Some(started), &format!("failed: {e}"), None);
            return None;
        }
    };
    let id = {
        let db = store.lock().unwrap();
        let title = format!("{} (scheduled)", s.name);
        let c = db
            .create_special(&NewConversation {
                title: &title,
                kind: "scheduled",
                working_folder: s.working_folder.as_deref(),
                preapproved: &s.preapproved,
                ..Default::default()
            })
            .ok()?;
        db.add_message(c.id, &Message::user(opening), "").ok()?;
        let _ = db.mark_schedule(s.id, None, Some(started), "running", Some(c.id));
        c.id
    };
    set_running(s.id, true);
    let end = runner.run_turn(id, std::future::pending().boxed()).await;
    set_running(s.id, false);
    let status = match (&end.error, end.stopped) {
        (_, true) => "stopped".to_string(),
        (Some(e), _) => format!("failed: {e}"),
        (None, false) => "done".to_string(),
    };
    let _ = store.lock().unwrap().mark_schedule(s.id, None, None, &status, None);
    runner.schedule_finished(&s, id, &end);
    Some(id)
}

/// Checks and fills in a task the owner or model wrote: trims, validates the
/// schedule and sets the next run.
pub fn prepare(mut s: Schedule, now_ms: i64) -> Result<Schedule, String> {
    s.name = s.name.trim().to_string();
    s.spec = s.spec.trim().to_string();
    s.skill = s.skill.map(|k| k.trim().to_string()).filter(|k| !k.is_empty());
    if s.name.is_empty() {
        return Err("give the task a name".into());
    }
    if s.prompt.trim().is_empty() && s.skill.is_none() {
        return Err("give the task a prompt or a skill".into());
    }
    s.preapproved.retain(|k| PREAPPROVABLE.iter().any(|(id, _)| id == k));
    let cron = parse(&s.spec)?;
    s.next_run = if s.enabled { Some(cron.next_run(now_ms).ok_or("that schedule never runs")?) } else { None };
    Ok(s)
}

pub struct ScheduleTool {
    pub store: Arc<Mutex<Store>>,
    pub runner: Arc<dyn Runner>,
    pub guard: Arc<Guard>,
    pub skills_dir: PathBuf,
    pub disabled_skills: Vec<String>,
}

fn describe(s: &Schedule) -> String {
    let next = s.next_run.map_or("paused".to_string(), |t| {
        Local.timestamp_millis_opt(t).single().map_or_else(String::new, |d| d.format("%a %Y-%m-%d %H:%M").to_string())
    });
    let skill = s.skill.as_deref().map_or(String::new(), |k| format!(", skill {k}"));
    let last = s.last_status.as_deref().map_or(String::new(), |l| format!(", last run: {l}"));
    format!("{}. {} [{}{skill}] next: {next}{last}\n   {}", s.id, s.name, s.spec, s.prompt.trim().replace('\n', " "))
}

impl Tool for ScheduleTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec::function(
            "schedule",
            "Manage tasks that run on a schedule while the app is open, each in its own chat. A schedule is a cron \
             expression or a phrase like \"every weekday at 8am\", \"every 2 hours\", \"every monday at 9:15am\", \
             \"every month on the 1st at 9am\". Runs only use tools that need no approval. Creating or changing a task \
             needs the owner's approval.",
            json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["create", "list", "update", "pause", "resume", "run_now", "delete"] },
                    "id": { "type": "integer" },
                    "name": { "type": "string" },
                    "prompt": { "type": "string", "description": "What to do on each run" },
                    "schedule": { "type": "string" },
                    "skill": { "type": "string", "description": "Optional skill to follow" },
                    "notify": { "type": "boolean", "description": "OS notification when a run finishes" }
                },
                "required": ["action"]
            }),
        )
    }

    fn call(&self, args: Value) -> BoxFuture<'_, ToolResult> {
        async move {
            let db = |e: crate::store::Error| e.to_string();
            let find = || -> Result<Schedule, String> {
                let id = args.get("id").and_then(Value::as_i64).ok_or("missing integer argument `id`")?;
                self.store.lock().unwrap().schedule(id).map_err(db)?.ok_or(format!("no task {id}"))
            };
            let text = |k: &str| args.get(k).and_then(Value::as_str).map(String::from);
            match arg(&args, "action")? {
                "list" => {
                    let all = self.store.lock().unwrap().schedules().map_err(db)?;
                    Ok(if all.is_empty() { "No scheduled tasks.".into() } else { all.iter().map(describe).collect::<Vec<_>>().join("\n") })
                }
                action @ ("create" | "update") => {
                    let mut s = if action == "create" { Schedule { enabled: true, ..Default::default() } } else { find()? };
                    if action == "create" {
                        s.name = text("name").ok_or("missing string argument `name`")?;
                        s.spec = text("schedule").ok_or("missing string argument `schedule`")?;
                    }
                    s.name = text("name").unwrap_or(s.name);
                    s.spec = text("schedule").unwrap_or(s.spec);
                    s.prompt = text("prompt").unwrap_or(s.prompt);
                    s.skill = text("skill").or(s.skill);
                    s.notify = args.get("notify").and_then(Value::as_bool).unwrap_or(s.notify);
                    let s = prepare(s, now())?;
                    if let Some(k) = &s.skill {
                        crate::skills::load(&self.skills_dir, k, &self.disabled_skills)?;
                    }
                    let subject = format!("{} ({})", s.name, s.spec);
                    let detail = format!("{}{}", s.skill.as_ref().map_or(String::new(), |k| format!("Skill: {k}\n\n")), s.prompt);
                    self.guard.confirm("schedule", "schedule", "Schedules", &subject, &detail).await?;
                    let saved = self.store.lock().unwrap().save_schedule(&s).map_err(db)?;
                    Ok(format!("Saved.\n{}", describe(&saved)))
                }
                action @ ("pause" | "resume") => {
                    let s = prepare(Schedule { enabled: action == "resume", ..find()? }, now())?;
                    let saved = self.store.lock().unwrap().save_schedule(&s).map_err(db)?;
                    Ok(describe(&saved))
                }
                "run_now" => {
                    let s = find()?;
                    let name = s.name.clone();
                    tokio::spawn(run_task(self.store.clone(), self.runner.clone(), s, self.skills_dir.clone(), self.disabled_skills.clone()));
                    Ok(format!("Started \"{name}\" in its own chat."))
                }
                "delete" => {
                    let s = find()?;
                    self.store.lock().unwrap().delete_schedule(s.id).map_err(db)?;
                    Ok(format!("Deleted \"{}\".", s.name))
                }
                other => Err(format!("unknown action `{other}`")),
            }
        }
        .boxed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::subagents::TurnEnd;

    fn at(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(y, mo, d).unwrap().and_hms_opt(h, mi, 0).unwrap()
    }

    fn next(spec: &str, from: NaiveDateTime) -> NaiveDateTime {
        parse(spec).unwrap().next_after(from).unwrap()
    }

    #[test]
    fn parses_cron_expressions() {
        // 2026-12-01 is a Tuesday.
        let tue = at(2026, 12, 1, 10, 30);
        assert_eq!(next("*/15 * * * *", tue), at(2026, 12, 1, 10, 45));
        assert_eq!(next("0 9 * * 1-5", tue), at(2026, 12, 2, 9, 0));
        assert_eq!(next("0 9 * * MON", tue), at(2026, 12, 7, 9, 0));
        assert_eq!(next("0 0 1 jan *", tue), at(2027, 1, 1, 0, 0));
        assert_eq!(next("30 10 * * *", tue), at(2026, 12, 2, 10, 30), "strictly after");
        assert_eq!(next("0 12 * * 7", tue), at(2026, 12, 6, 12, 0), "7 is Sunday");
        // Day of month and weekday both set: either matches.
        assert_eq!(next("0 0 15 * 3", tue), at(2026, 12, 2, 0, 0));
        assert_eq!(next("0 0 29 2 *", tue), at(2028, 2, 29, 0, 0), "leap day");
        assert!(parse("0 0 30 2 *").unwrap().next_after(tue).is_none(), "never");
        for bad in ["* * * *", "60 * * * *", "* 24 * * *", "*/0 * * * *", "5-1 * * * *", "x * * * *"] {
            assert!(parse(bad).is_err(), "accepted {bad:?}");
        }
    }

    #[test]
    fn parses_phrases() {
        let cases = [
            ("every minute", "* * * * *"),
            ("Every 15 minutes", "*/15 * * * *"),
            ("hourly", "0 * * * *"),
            ("every 2 hours", "0 */2 * * *"),
            ("daily", "0 0 * * *"),
            ("every day at 8am", "0 8 * * *"),
            ("daily at 18:30", "30 18 * * *"),
            ("every weekday at 8am", "0 8 * * 1-5"),
            ("every weekend at 10:15 am", "15 10 * * 0,6"),
            ("every monday at 9:15am", "15 9 * * 1"),
            ("every mon, wed and fri at noon", "0 12 * * 1,3,5"),
            ("every sundays at midnight", "0 0 * * 0"),
            ("every day at 12am", "0 0 * * *"),
            ("every day at 12pm", "0 12 * * *"),
            ("weekly", "0 0 * * 0"),
            ("monthly", "0 0 1 * *"),
            ("every month on the 15th at 9pm", "0 21 15 * *"),
        ];
        for (phrase, cron) in cases {
            assert_eq!(phrase_to_cron(phrase).as_deref(), Ok(cron), "{phrase}");
        }
        for bad in ["sometimes", "every 0 minutes", "every 90 minutes", "every day at 25:00", "every day at 13pm", "every 5 minutes at 8am", "every funday"] {
            assert!(parse(bad).is_err(), "accepted {bad:?}");
        }
        let tue = at(2026, 12, 1, 10, 30);
        assert_eq!(next("every weekday at 8am", tue), at(2026, 12, 2, 8, 0));
    }

    struct Done(Arc<Mutex<Vec<i64>>>);
    impl Runner for Done {
        fn run_turn(&self, id: i64, _: BoxFuture<'static, ()>) -> BoxFuture<'static, TurnEnd> {
            self.0.lock().unwrap().push(id);
            async { TurnEnd::default() }.boxed()
        }
    }

    #[tokio::test]
    async fn missed_runs_catch_up_once() {
        let store = Arc::new(Mutex::new(Store::open_in_memory().unwrap()));
        let now_ms = now();
        let day = 86_400_000;
        let task = prepare(Schedule { name: "News".into(), prompt: "Summarise".into(), spec: "every minute".into(), enabled: true, ..Default::default() }, now_ms).unwrap();
        let mut task = store.lock().unwrap().save_schedule(&task).unwrap();
        // The app was closed for three days: thousands of slots missed.
        task.next_run = Some(now_ms - 3 * day);
        store.lock().unwrap().save_schedule(&task).unwrap();
        let paused = prepare(Schedule { name: "Off".into(), prompt: "x".into(), spec: "hourly".into(), ..Default::default() }, now_ms).unwrap();
        store.lock().unwrap().save_schedule(&paused).unwrap();

        let due = take_due(&store, now_ms);
        assert_eq!(due.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["News"], "once, paused skipped");
        assert!(take_due(&store, now_ms).is_empty(), "not again for the same slot");
        let next = store.lock().unwrap().schedule(task.id).unwrap().unwrap().next_run.unwrap();
        assert!(next > now_ms && next <= now_ms + 60_000, "next slot from now, not from the missed ones");

        let runs = Arc::new(Mutex::new(vec![]));
        let id = run_task(store.clone(), Arc::new(Done(runs.clone())), due[0].clone(), PathBuf::from("/nonexistent"), vec![]).await.unwrap();
        assert_eq!(*runs.lock().unwrap(), [id]);
        let db = store.lock().unwrap();
        let c = db.conversation(id).unwrap().unwrap();
        assert_eq!(c.kind, "scheduled");
        assert_eq!(db.messages(id).unwrap()[0].content, "Summarise");
        let s = db.schedule(task.id).unwrap().unwrap();
        assert_eq!((s.last_status.as_deref(), s.last_conversation_id), (Some("done"), Some(id)));
    }
}
