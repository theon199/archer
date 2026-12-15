//! Read-only, per-turn memory selection. Keep scope and validity checks in
//! *every* candidate query, before ranking, limits and graph expansion.
use std::collections::{HashMap, HashSet};

use rusqlite::{params, types::ValueRef};
use serde::Serialize;

use crate::store::{Memory, Result, Store};

const MODEL: &str = "bge-small-en-v1.5";
const DIM: usize = 384;
const LIMIT: usize = 8;
// A byte-level tokenizer cannot produce more ordinary tokens than UTF-8
// bytes. Reserve space for framing and account for the "- " and newline.
// Never cut through a statement (e.g. losing a negation or condition).
const MAX_BYTES: usize = 1_040;
const ELIGIBLE: &str = "m.status='active' AND (m.scope IS NULL OR m.scope=?1)
                         AND (?2 OR m.superseded_by IS NULL)";

#[derive(Clone, Debug, Serialize)]
pub struct RecallHit {
    pub memory: Memory,
    pub reason: String,
    pub score: f32,
}

fn line(memory: &Memory) -> String {
    let prefix = if memory.superseded_by.is_some() {
        "[Historical, superseded] "
    } else {
        ""
    };
    let fact = memory
        .content
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    format!("{prefix}{fact}")
}

pub fn prompt_lines(hits: &[RecallHit]) -> Vec<String> {
    let mut remaining = MAX_BYTES;
    hits.iter()
        .filter_map(|hit| {
            let text = line(&hit.memory);
            remaining = remaining.checked_sub(text.len() + 3)?;
            Some(text)
        })
        .take(LIMIT)
        .collect()
}

fn words(s: &str) -> impl Iterator<Item = String> + '_ {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
}

fn query_words(query: &str) -> Vec<String> {
    // Generate quoted terms rather than passing user input to FTS syntax.
    const STOP: &str = "a about am an and any are as at be can could did do does for from get had has have help here how i if in is it its know me my of on or our please remember should so tell that the their then there these they this to use was we were what when where which who why will with would you your";
    let mut seen = HashSet::new();
    words(query)
        .filter(|w| {
            w.len() <= 80 && !STOP.split_whitespace().any(|x| x == w) && seen.insert(w.clone())
        })
        .take(24)
        .collect()
}

// Profile questions have little or no keyword overlap with their answers.
// Only use this fallback for a complete, explicit request for an overview.
pub(crate) fn overview(query: &str) -> Option<bool> {
    if query.len() > 120 {
        return None;
    }
    let words = words(query).collect::<Vec<_>>().join(" ");
    match words.as_str() {
        "what do you know about me"
        | "what do you remember about me"
        | "what have you learned about me"
        | "what do you recall about me"
        | "what do you remember"
        | "tell me about myself"
        | "what have you saved about me"
        | "my profile" => Some(false),
        "what do i like"
        | "what do i prefer"
        | "what are my preferences"
        | "my preferences"
        | "my likes" => Some(true),
        _ => None,
    }
}

#[derive(Default)]
struct Signals {
    overview: bool,
    lexical: f32,
    similarity: f32,
}

impl Store {
    pub fn recall(
        &self,
        query: &str,
        scope: Option<&str>,
        vector: Option<&[f32]>,
        historical: bool,
    ) -> Result<Vec<RecallHit>> {
        let terms = query_words(query);
        let mut candidates = HashMap::<i64, Signals>::new();
        if let Some(preferences_only) = overview(query) {
            let mut stmt = self.db.prepare_cached(&format!(
                "SELECT m.id FROM memories m WHERE {ELIGIBLE} AND m.superseded_by IS NULL
                 AND (m.category='Preferences' OR (?3=0 AND m.category IN ('About Me','Goals')))
                 ORDER BY m.pinned DESC, m.confirmed_at DESC, m.id DESC LIMIT 32"
            ))?;
            for id in stmt.query_map(params![scope, historical, preferences_only], |r| r.get(0))? {
                candidates.entry(id?).or_default().overview = true;
            }
        }
        if !terms.is_empty() {
            let expr = terms
                .iter()
                .map(|t| format!("\"{t}\""))
                .collect::<Vec<_>>()
                .join(" OR ");
            let mut stmt = self.db.prepare_cached(&format!(
                "SELECT m.id FROM memory_fts JOIN memories m ON m.id=memory_fts.rowid
                 WHERE {ELIGIBLE} AND memory_fts MATCH ?3 ORDER BY rank LIMIT 64"
            ))?;
            let ids = stmt.query_map(params![scope, historical, expr], |r| r.get(0))?;
            for (rank, id) in ids.enumerate() {
                candidates.entry(id?).or_default().lexical = 1.0 / (1.0 + rank as f32 / 10.0);
            }
        }
        if let Some(q) = vector.filter(|v| v.len() == DIM && v.iter().all(|x| x.is_finite())) {
            // The vectors persisted by the encoder are normalized little-endian f32.
            // Scan only in-scope vectors, avoiding an extra allocation per row.
            let mut stmt = self.db.prepare_cached(&format!(
                "SELECT m.id, e.vector FROM memory_embeddings e JOIN memories m ON e.memory_id=m.id
                 WHERE {ELIGIBLE} AND e.model=?3"
            ))?;
            let mut rows = stmt.query(params![scope, historical, MODEL])?;
            let mut nearest = Vec::<(i64, f32)>::new();
            while let Some(row) = rows.next()? {
                let ValueRef::Blob(blob) = row.get_ref(1)? else {
                    continue;
                };
                if blob.len() != 4 * DIM {
                    continue;
                }
                let cosine = blob
                    .chunks_exact(4)
                    .zip(q)
                    .map(|(b, x)| f32::from_le_bytes(b.try_into().unwrap()) * x)
                    .sum::<f32>();
                // BGE similarities occupy a narrow band. Ignore weak matches
                // as well as invalid vectors instead of always returning k hits.
                if (0.58..=1.001).contains(&cosine) {
                    nearest.push((row.get(0)?, cosine));
                }
            }
            nearest.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then(b.0.cmp(&a.0)));
            for (id, cosine) in nearest.into_iter().take(40) {
                candidates.entry(id).or_default().similarity = ((cosine - 0.50) / 0.50).min(1.0);
            }
        }
        let mut pins = self.db.prepare_cached(&format!(
            "SELECT m.id FROM memories m WHERE {ELIGIBLE} AND m.pinned=1 AND m.superseded_by IS NULL
             ORDER BY m.confirmed_at DESC, m.id DESC LIMIT 8"
        ))?;
        for id in pins.query_map(params![scope, historical], |r| r.get(0))? {
            candidates.entry(id?).or_default();
        }

        let ids: Vec<_> = candidates.keys().copied().collect();
        let mut hits = Vec::new();
        for item in self.library_items(Some(&ids))? {
            let signals = &candidates[&item.memory.id];
            if let Some(hit) = score(item.memory, signals, &terms, item.strength) {
                hits.push(hit);
            }
        }
        sort_hits(&mut hits);
        // Expand just the two strongest direct matches. Do not let a broad
        // entity (e.g. a company name) flood the prompt with unrelated notes.
        let mut related = self.db.prepare_cached(&format!(
            "SELECT m.id, min(a.entity) FROM memory_entities a
             JOIN memory_entities b ON b.entity=a.entity
             JOIN memories m ON m.id=b.memory_id
             WHERE {ELIGIBLE} AND a.memory_id=?3 AND b.memory_id<>?3
               AND a.entity NOT IN ('owner','user','me','i','self','you')
             GROUP BY m.id ORDER BY m.confirmed_at DESC,m.id DESC LIMIT 8"
        ))?;
        let mut expansion = Vec::new();
        for seed in hits
            .iter()
            .filter(|h| !h.memory.entities.is_empty() && h.reason != "Pinned")
            .take(2)
        {
            let links = related.query_map(params![scope, historical, seed.memory.id], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })?;
            let relation = links.collect::<Result<HashMap<_, _>>>()?;
            let ids: Vec<_> = relation
                .keys()
                .filter(|id| !candidates.contains_key(*id))
                .copied()
                .collect();
            if let Some(best) = self
                .library_items(Some(&ids))?
                .into_iter()
                .max_by_key(|item| (item.strength, item.memory.id))
            {
                expansion.push(RecallHit {
                    reason: format!("Related through {}", relation[&best.memory.id]),
                    memory: best.memory,
                    score: seed.score * (0.3 + 0.002 * f32::from(best.strength)),
                });
            }
        }
        hits.extend(expansion);
        sort_hits(&mut hits);
        let mut remaining = MAX_BYTES;
        let mut seen = HashSet::new();
        hits.retain(|hit| {
            let text = line(&hit.memory);
            let Some(rest) = remaining.checked_sub(text.len() + 3) else {
                return false;
            };
            if !seen.insert(text.to_lowercase()) {
                return false;
            }
            remaining = rest;
            true
        });
        hits.truncate(LIMIT);
        Ok(hits)
    }
}

fn sort_hits(hits: &mut [RecallHit]) {
    hits.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then(b.memory.id.cmp(&a.memory.id))
    });
}

fn score(memory: Memory, signals: &Signals, terms: &[String], strength: u8) -> Option<RecallHit> {
    let entity_match = memory
        .entities
        .iter()
        .chain([&memory.subject])
        .flat_map(|s| words(s))
        .any(|w| terms.contains(&w));
    let keywords: HashSet<String> = [
        &memory.content,
        &memory.subject,
        &memory.predicate,
        &memory.value,
    ]
    .into_iter()
    .chain(&memory.entities)
    .chain(&memory.tags)
    .flat_map(|s| words(s))
    .collect();
    let matched = terms.iter().filter(|w| keywords.contains(*w)).count();
    let coverage = matched as f32 / terms.len().max(1) as f32;
    let lexical = 0.5 * signals.lexical + 0.5 * coverage;
    let context = match (memory.scope.is_some(), entity_match) {
        (true, true) => 1.0,
        (false, true) => 0.75,
        (true, false) => 0.45,
        _ => 0.0,
    };
    let score = f32::from(u8::from(signals.overview))
        + 0.35 * signals.similarity
        + 0.20 * lexical
        + 0.20 * context
        + 0.25 * f32::from(strength) / 100.;
    let reason = if signals.overview {
        "Personal overview"
    } else if entity_match {
        "Matching subject or entity"
    } else if matched > 0 || signals.lexical > 0.0 {
        if memory.scope.is_some() {
            "Project keyword match"
        } else {
            "Keyword match"
        }
    } else if signals.similarity > 0.0 {
        "Similar meaning"
    } else if memory.pinned {
        "Pinned"
    } else {
        return None;
    };
    Some(RecallHit {
        memory,
        reason: reason.into(),
        score,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{MemoryDraft, MemoryStatus};
    use std::time::Instant;

    fn save(s: &Store, content: &str, scope: Option<&str>, entity: &str) -> Memory {
        s.save_fact(
            &MemoryDraft {
                content: content.into(),
                scope: scope.map(str::to_owned),
                entities: if entity.is_empty() {
                    vec![]
                } else {
                    vec![entity.into()]
                },
                ..Default::default()
            },
            MemoryStatus::Active,
        )
        .unwrap()
    }

    fn embedding(s: &Store, id: i64, axis: usize) -> Vec<f32> {
        let mut vec = vec![0.0_f32; DIM];
        vec[axis] = 1.;
        let encoded: Vec<u8> = vec.iter().flat_map(|v| v.to_le_bytes()).collect();
        s.db.execute(
            "INSERT INTO memory_embeddings VALUES (?1, ?2, ?3)",
            params![id, MODEL, encoded],
        )
        .unwrap();
        vec
    }

    #[test]
    fn overview_recalls_approved_personal_facts_without_vectors() {
        let s = Store::open_in_memory().unwrap();
        for (text, scope, status) in [
            ("i like owls", None, MemoryStatus::Active),
            ("i love tea", None, MemoryStatus::Pending),
            ("i love dogs", Some("/elsewhere"), MemoryStatus::Active),
        ] {
            s.save_fact(
                &MemoryDraft {
                    content: text.into(),
                    category: "Preferences".into(),
                    scope: scope.map(str::to_owned),
                    ..Default::default()
                },
                status,
            )
            .unwrap();
        }
        for q in [
            "what do you know about me",
            "What do you remember about me?",
            "What do I like?",
        ] {
            let hits = s.recall(q, None, None, false).unwrap();
            assert_eq!(prompt_lines(&hits), ["i like owls"]);
            assert_eq!(hits[0].reason, "Personal overview");
        }
        assert!(
            s.recall("What do you know about Mercury?", None, None, false)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn scope_and_approval_are_enforced_before_expansion_and_ranking() {
        let s = Store::open_in_memory().unwrap();
        let other = save(&s, "Mercury private", Some("/work/other"), "planet");
        let vector = embedding(&s, other.id, 0);
        s.db.execute("UPDATE memories SET pinned=1 WHERE id=?1", [other.id])
            .unwrap();
        let review = s
            .add_memory("Mercury proposal", MemoryStatus::Pending)
            .unwrap();
        embedding(&s, review.id, 0);
        let seed = save(&s, "Mercury global", None, "planet");
        let related = save(&s, "Nearest star", Some("/work"), "planet");
        let hits = s
            .recall("Mercury", Some("/work"), Some(&vector), false)
            .unwrap();
        assert_eq!(
            hits.iter().map(|h| h.memory.id).collect::<Vec<_>>(),
            [seed.id, related.id]
        );
        assert!(hits[1].reason.contains("planet"));
        let global = s.recall("Mercury", None, Some(&vector), true).unwrap();
        assert_eq!(global.len(), 1);
        assert_eq!(global[0].memory.id, seed.id);
    }

    #[test]
    fn corrections_and_deletion_do_not_leak_through_semantic_search() {
        let s = Store::open_in_memory().unwrap();
        let old = save(&s, "Spark serves Alpha", None, "");
        let new = save(&s, "Spark serves Beta", None, "");
        let vector = embedding(&s, old.id, 1);
        s.db.execute(
            "UPDATE memories SET superseded_by=?1 WHERE id=?2",
            params![new.id, old.id],
        )
        .unwrap();
        assert!(
            s.recall("Alpha", None, Some(&vector), false)
                .unwrap()
                .is_empty()
        );
        let history = s.recall("Alpha", None, None, true).unwrap();
        assert!(prompt_lines(&history)[0].contains("superseded"));
        s.delete_memory(new.id).unwrap();
        assert!(
            s.recall("Spark", None, Some(&vector), true)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn paraphrase_can_match_without_keywords_and_corrupt_vectors_fall_back() {
        let s = Store::open_in_memory().unwrap();
        let food = save(&s, "Allergic to peanuts", None, "");
        let vector = embedding(&s, food.id, 2);
        let unrelated = save(&s, "Drives a truck", None, "");
        embedding(&s, unrelated.id, 3);
        let hits = s
            .recall("Plan a safe lunch", None, Some(&vector), false)
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].reason, "Similar meaning");
        assert_eq!(hits[0].memory.id, food.id);
        s.db.execute("UPDATE memory_embeddings SET vector=x'ff'", [])
            .unwrap();
        assert_eq!(
            s.recall("peanuts", None, Some(&vector), false)
                .unwrap()
                .len(),
            1
        );
        assert!(
            s.recall("unrelated", None, Some(&[f32::NAN; DIM]), false)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn budgets_include_list_markers_and_multibyte_text() {
        let s = Store::open_in_memory().unwrap();
        for n in 0..15 {
            save(&s, &format!("Topic {n}\n{}", "週".repeat(80)), None, "");
            save(&s, &format!("Codeword {n}"), None, "");
        }
        let hits = s.recall("Topic \" OR * : -", None, None, false).unwrap();
        assert!(!hits.is_empty());
        let lines = prompt_lines(&hits);
        assert_eq!(lines.len(), hits.len());
        assert!(lines.iter().all(|l| !l.contains('\n')));
        assert!(lines.iter().map(|l| l.len() + 3).sum::<usize>() <= MAX_BYTES);
        assert_eq!(
            s.recall("Codeword", None, None, false).unwrap().len(),
            LIMIT
        );
    }

    #[test]
    fn keyword_recall_at_five_and_abstention() {
        let s = Store::open_in_memory().unwrap();
        let fixtures = [
            ("Spark serves Qwen on 8002", "What port does the Spark use?"),
            ("My laptop uses an M4 chip", "What chip is in my laptop?"),
            ("I prefer espresso", "How do I take my espresso?"),
            ("Priya owns the launch checklist", "Who owns launch tasks?"),
            (
                "I use pnpm in web projects",
                "Remind me which projects use pnpm",
            ),
            (
                "Beech is the codename for the migration",
                "What does Beech mean?",
            ),
            (
                "Thursday is a meeting-free day",
                "Schedule a meeting on Thursday",
            ),
            ("Avery is based in Paris", "Where does Avery live?"),
            ("I enjoy trail running", "Plan a trail run"),
            ("Deploy via staging before production", "How do we deploy?"),
            ("Router address ends in 42", "Where is the router?"),
            ("Shipping deadline is March 3", "When is shipping due?"),
        ];
        let ids: Vec<_> = fixtures
            .iter()
            .map(|(fact, _)| save(&s, fact, None, "").id)
            .collect();
        let successes = fixtures
            .iter()
            .zip(ids)
            .filter(|((_, q), id)| {
                s.recall(q, None, None, false)
                    .unwrap()
                    .iter()
                    .take(5)
                    .any(|h| h.memory.id == *id)
            })
            .count();
        eprintln!("Keyword Recall@5: {successes}/{}", fixtures.len());
        assert!(successes * 10 >= fixtures.len() * 9);
        for unrelated in [
            "Who invented photography?",
            "Will it snow tomorrow?",
            "Hello!",
            "",
        ] {
            assert!(s.recall(unrelated, None, None, false).unwrap().is_empty());
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "Requires the offline BGE resources packaged with the desktop application"]
    fn hybrid_recall_with_real_embeddings() {
        use crate::embedding::{configure, embed};
        configure(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../apps/desktop/src-tauri/embeddings"),
        );
        let s = Store::open_in_memory().unwrap();
        let fixtures = [
            (
                "The GPU server runs Qwen on port 8002.",
                "How do I connect to my AI server?",
            ),
            (
                "My laptop uses an Apple M4 chip.",
                "Which processor is in my computer?",
            ),
            (
                "I prefer espresso in the mornings.",
                "What coffee should I order?",
            ),
            (
                "Priya owns the launch checklist.",
                "Who manages the launch tasks?",
            ),
            (
                "I use pnpm for my JavaScript projects.",
                "What package manager do I use for JavaScript?",
            ),
            (
                "Beech is the codename for the migration.",
                "What did we call the migration?",
            ),
            (
                "I keep Thursday free of meetings.",
                "Can I schedule a meeting on Thursday?",
            ),
            ("Avery is based in Paris.", "Which city does Avery live in?"),
            ("I enjoy running on mountain trails.", "Suggest a trail run"),
            (
                "Deploy via staging before production.",
                "Where should I deploy a test build?",
            ),
            ("The router address ends in 42.", "What is my router IP?"),
            ("The shipping deadline is March 3.", "When is shipping due?"),
        ];
        let mut ids = vec![];
        for (fact, _) in fixtures {
            let m = save(&s, fact, None, "");
            let v = embed(fact, false).expect("BGE passage");
            let blob: Vec<u8> = v.into_iter().flat_map(f32::to_le_bytes).collect();
            s.db.execute(
                "INSERT INTO memory_embeddings VALUES (?1,?2,?3)",
                params![m.id, MODEL, blob],
            )
            .unwrap();
            ids.push(m.id);
        }
        let mut successes = 0;
        for ((_, q), id) in fixtures.into_iter().zip(ids) {
            let v = embed(q, true).expect("BGE query");
            let hits = s.recall(q, None, Some(&v), false).unwrap();
            if hits.iter().take(5).any(|h| h.memory.id == id) {
                successes += 1;
            } else {
                eprintln!("Miss: {q}");
            }
        }
        eprintln!("Hybrid Recall@5: {successes}/{}", fixtures.len());
        assert!(successes * 10 >= fixtures.len() * 9);
        for unrelated in [
            "Who invented photography?",
            "Will it snow tomorrow?",
            "Hello!",
        ] {
            let v = embed(unrelated, true).unwrap();
            let hits = s.recall(unrelated, None, Some(&v), false).unwrap();
            assert!(hits.is_empty(), "{unrelated} matched {hits:?}");
        }
    }

    #[test]
    #[ignore = "Run in release mode with --ignored --nocapture for the 10k benchmark"]
    fn warm_recall_over_ten_thousand_memories() {
        let s = Store::open_in_memory().unwrap();
        s.db.execute_batch(
            "BEGIN;
             WITH RECURSIVE seq(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM seq WHERE x<10000)
             INSERT INTO memories(id,content,status,created_at)
             SELECT x, 'Example record ' || x, 'active', 1 FROM seq;",
        )
        .unwrap();
        for id in 1..=10_000 {
            embedding(&s, id, id as usize % DIM);
        }
        s.db.execute_batch("COMMIT").unwrap();
        let mut v = vec![0.; DIM];
        v[1] = 1.;
        let mut elapsed = vec![];
        let mut total = vec![];
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../apps/desktop/src-tauri/embeddings");
        let with_encoder = cfg!(target_os = "macos") && dir.join("model_quantized.onnx").is_file();
        if with_encoder {
            crate::embedding::configure(dir);
        }
        for i in 0..45 {
            let query = format!("Example record {i}");
            let begin = Instant::now();
            let embedded = with_encoder.then(|| crate::embedding::embed(&query, true).unwrap());
            let start = Instant::now();
            let hits = s
                .recall(&query, None, Some(embedded.as_ref().unwrap_or(&v)), false)
                .unwrap();
            assert!(!hits.is_empty());
            if i >= 5 {
                elapsed.push(start.elapsed());
                total.push(begin.elapsed());
            }
        }
        elapsed.sort();
        total.sort();
        if with_encoder {
            eprintln!(
                "10k including BGE query encoding: p50 {:?}, p95 {:?}",
                total[19], total[37]
            );
        }
        eprintln!(
            "10k local SQLite + cosine recall, excluding query encoding: p50 {:?}, p95 {:?}",
            elapsed[19], elapsed[37]
        );
    }
}
