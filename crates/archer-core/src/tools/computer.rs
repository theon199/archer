//! Desktop control: screenshots, mouse, keyboard and apps through native APIs
//! (enigo for input, the OS's own tools for capture and app lists). The group
//! is off by default; every action shows an approval card unless the owner
//! chose "Allow for this chat", and typing into a password field is refused.

use std::collections::HashSet;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};

use enigo::Key;
use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use serde::Serialize;
use serde_json::{Value, json};

use super::safety::Guard;
use super::{Tool, ToolResult, arg};
use crate::llm::ToolSpec;

pub const PANE_ACCESSIBILITY: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility";
pub const PANE_SCREEN_RECORDING: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture";
const MAX_TEXT: usize = 2_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Permissions {
    /// `None` where the OS has no such permission (not macOS).
    pub accessibility: Option<bool>,
    pub screen_recording: Option<bool>,
}

#[cfg(target_os = "macos")]
mod mac {
    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        pub fn AXIsProcessTrusted() -> bool;
    }
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        pub fn CGPreflightScreenCaptureAccess() -> bool;
    }
}

/// Whether Archer may control input and capture the screen. Checks only, never prompts.
pub fn permissions() -> Permissions {
    #[cfg(target_os = "macos")]
    // SAFETY: both are argument-free status queries.
    unsafe {
        Permissions { accessibility: Some(mac::AXIsProcessTrusted()), screen_recording: Some(mac::CGPreflightScreenCaptureAccess()) }
    }
    #[cfg(not(target_os = "macos"))]
    Permissions { accessibility: None, screen_recording: None }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

/// The OS side of desktop control, swapped for a fake in tests.
pub trait Driver: Send + Sync {
    fn permissions(&self) -> Permissions;
    fn click(&self, x: i32, y: i32, button: MouseButton, double: bool) -> Result<(), String>;
    fn drag(&self, from: (i32, i32), to: (i32, i32)) -> Result<(), String>;
    /// Positive `dy` scrolls down, positive `dx` right.
    fn scroll(&self, at: Option<(i32, i32)>, dx: i32, dy: i32) -> Result<(), String>;
    fn type_text(&self, text: &str) -> Result<(), String>;
    /// Presses `keys` together (modifiers first) and releases them.
    fn keys(&self, keys: &[Key]) -> Result<(), String>;
    /// Whether the focused element is a password field; `Err` when this OS can't tell.
    fn focused_is_password(&self) -> Result<bool, String>;
    fn list_apps(&self) -> Result<Vec<String>, String>;
    fn focus_app(&self, name: &str) -> Result<(), String>;
    /// Name of the app in front, for the approval card; empty when unknown.
    fn frontmost_app(&self) -> String;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Screenshot,
    Click,
    Drag,
    Scroll,
    Type,
    Key,
    ListApps,
    FocusApp,
}

pub const KINDS: [Kind; 8] = [Kind::Screenshot, Kind::Click, Kind::Drag, Kind::Scroll, Kind::Type, Kind::Key, Kind::ListApps, Kind::FocusApp];

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Screenshot => "computer_screenshot",
            Kind::Click => "computer_click",
            Kind::Drag => "computer_drag",
            Kind::Scroll => "computer_scroll",
            Kind::Type => "computer_type",
            Kind::Key => "computer_key",
            Kind::ListApps => "computer_list_apps",
            Kind::FocusApp => "computer_focus_app",
        }
    }
}

pub struct ComputerTool {
    pub kind: Kind,
    pub guard: Arc<Guard>,
    pub captures_dir: PathBuf,
    /// Chats where the owner chose "Allow for this chat"; actions there skip the card but are still journaled.
    pub allowed_chats: Arc<Mutex<HashSet<i64>>>,
    pub conversation_id: Option<i64>,
    pub driver: Arc<dyn Driver>,
}

/// Parses `cmd+shift+t`, `enter`, `ctrl+c` into keys, modifiers first.
pub fn parse_keys(combo: &str) -> Result<Vec<Key>, String> {
    let mut out = Vec::new();
    for raw in combo.split('+').map(|k| k.trim().to_lowercase()) {
        let key = match raw.as_str() {
            "cmd" | "command" | "meta" | "super" | "win" => Key::Meta,
            "ctrl" | "control" => Key::Control,
            "shift" => Key::Shift,
            "alt" | "option" | "opt" => Key::Alt,
            "enter" | "return" => Key::Return,
            "tab" => Key::Tab,
            "esc" | "escape" => Key::Escape,
            "backspace" => Key::Backspace,
            "delete" | "del" => Key::Delete,
            "space" => Key::Space,
            "up" => Key::UpArrow,
            "down" => Key::DownArrow,
            "left" => Key::LeftArrow,
            "right" => Key::RightArrow,
            "home" => Key::Home,
            "end" => Key::End,
            "pageup" => Key::PageUp,
            "pagedown" => Key::PageDown,
            "f1" => Key::F1,
            "f2" => Key::F2,
            "f3" => Key::F3,
            "f4" => Key::F4,
            "f5" => Key::F5,
            "f6" => Key::F6,
            "f7" => Key::F7,
            "f8" => Key::F8,
            "f9" => Key::F9,
            "f10" => Key::F10,
            "f11" => Key::F11,
            "f12" => Key::F12,
            k if k.chars().count() == 1 && k.chars().all(|c| c.is_ascii_graphic()) => Key::Unicode(k.chars().next().unwrap()),
            "" => return Err(format!("empty key in `{combo}`")),
            k => return Err(format!("unknown key `{k}`; use names like cmd, ctrl, shift, alt, enter, tab, esc, up, f5 or a single character")),
        };
        out.push(key);
    }
    if out.is_empty() {
        return Err("give `keys`, e.g. cmd+c".into());
    }
    Ok(out)
}

/// A paste shortcut types clipboard text, so it gets the same password check as typing.
fn is_paste(keys: &[Key]) -> bool {
    keys.contains(&Key::Unicode('v')) && (keys.contains(&Key::Meta) || keys.contains(&Key::Control))
}

fn int(args: &Value, key: &str) -> Result<i32, String> {
    args.get(key).and_then(Value::as_i64).map(|v| v as i32).ok_or_else(|| format!("missing integer argument `{key}`"))
}

impl ComputerTool {
    fn need(&self, accessibility: bool, screen: bool) -> Result<(), String> {
        let p = self.driver.permissions();
        if accessibility && p.accessibility == Some(false) {
            return Err(format!(
                "Archer does not have Accessibility permission, so it cannot control the mouse or keyboard. Ask the owner to allow \
                 Archer in System Settings > Privacy & Security > Accessibility ({PANE_ACCESSIBILITY}), then restart Archer."
            ));
        }
        if screen && p.screen_recording == Some(false) {
            return Err(format!(
                "Archer does not have Screen Recording permission. Ask the owner to allow Archer in System Settings > Privacy & \
                 Security > Screen Recording ({PANE_SCREEN_RECORDING}), then restart Archer."
            ));
        }
        Ok(())
    }

    /// The approval card, skipped (but journaled) in chats the owner allowed.
    /// `always_ask` forces the card, for actions Archer cannot fully check.
    async fn approve(&self, subject: &str, detail: &str, always_ask: bool) -> Result<(), String> {
        let name = self.kind.name();
        let allowed = self.conversation_id.is_some_and(|id| self.allowed_chats.lock().unwrap().contains(&id));
        if allowed && !always_ask {
            self.guard.record(name, subject, "allowed for this chat");
            return Ok(());
        }
        let app = self.driver.frontmost_app();
        let answer = self.guard.confirm_answer(name, "computer", &app, subject, detail).await?;
        if let (true, Some(id)) = (answer == "always", self.conversation_id) {
            self.allowed_chats.lock().unwrap().insert(id);
        }
        Ok(())
    }

    /// Refuses when the focused field is a password field. `Ok(true)` means
    /// this OS can't tell, so the caller must show the card regardless.
    fn password_check(&self) -> Result<bool, String> {
        match self.driver.focused_is_password() {
            Ok(true) => {
                self.guard.record(self.kind.name(), "focused field", "refused: password field");
                Err("refused: the focused field is a password field. Archer never types into password fields; the owner must enter it.".into())
            }
            Ok(false) => Ok(false),
            Err(_) => Ok(true),
        }
    }

    async fn run(&self, args: Value) -> ToolResult {
        match self.kind {
            Kind::Screenshot => {
                self.need(false, true)?;
                self.approve("Capture the whole screen", "", false).await?;
                let path = super::vision::capture(&self.captures_dir, false).await?;
                Ok(format!("Saved the screen to {}. Use vision_analyze on this path to see it; coordinates are screen points.", path.display()))
            }
            Kind::Click => {
                self.need(true, false)?;
                let (x, y) = (int(&args, "x")?, int(&args, "y")?);
                let button = match args.get("button").and_then(Value::as_str).unwrap_or("left") {
                    "left" => MouseButton::Left,
                    "right" => MouseButton::Right,
                    "middle" => MouseButton::Middle,
                    b => return Err(format!("unknown button `{b}`")),
                };
                let double = args.get("double").and_then(Value::as_bool).unwrap_or(false);
                let what = if double { "Double-click" } else { "Click" };
                self.approve(&format!("{what} ({button:?}) at {x}, {y}"), "", false).await?;
                self.driver.click(x, y, button, double)?;
                Ok(format!("{what}ed at {x}, {y}."))
            }
            Kind::Drag => {
                self.need(true, false)?;
                let (from, to) = ((int(&args, "from_x")?, int(&args, "from_y")?), (int(&args, "to_x")?, int(&args, "to_y")?));
                self.approve(&format!("Drag from {}, {} to {}, {}", from.0, from.1, to.0, to.1), "", false).await?;
                self.driver.drag(from, to)?;
                Ok("Dragged.".into())
            }
            Kind::Scroll => {
                self.need(true, false)?;
                let amount = args.get("amount").and_then(Value::as_i64).unwrap_or(3).clamp(1, 50) as i32;
                let direction = args.get("direction").and_then(Value::as_str).unwrap_or("down");
                let (dx, dy) = match direction {
                    "down" => (0, amount),
                    "up" => (0, -amount),
                    "right" => (amount, 0),
                    "left" => (-amount, 0),
                    d => return Err(format!("unknown direction `{d}`")),
                };
                let at = match (args.get("x").and_then(Value::as_i64), args.get("y").and_then(Value::as_i64)) {
                    (Some(x), Some(y)) => Some((x as i32, y as i32)),
                    _ => None,
                };
                self.approve(&format!("Scroll {direction} {amount}"), "", false).await?;
                self.driver.scroll(at, dx, dy)?;
                Ok(format!("Scrolled {direction} {amount}."))
            }
            Kind::Type => {
                self.need(true, false)?;
                let text = arg(&args, "text")?;
                if text.chars().count() > MAX_TEXT {
                    return Err(format!("text is longer than {MAX_TEXT} characters; type it in parts"));
                }
                let unsure = self.password_check()?;
                let app = self.driver.frontmost_app();
                let mut subject = format!("Type {} characters{}", text.chars().count(), if app.is_empty() { String::new() } else { format!(" into {app}") });
                if unsure {
                    subject.push_str(" (Archer cannot check for password fields here)");
                }
                self.approve(&subject, text, unsure).await?;
                // Focus can move while the card waits.
                self.password_check()?;
                self.driver.type_text(text)?;
                Ok(format!("Typed {} characters.", text.chars().count()))
            }
            Kind::Key => {
                self.need(true, false)?;
                let combo = arg(&args, "keys")?;
                let keys = parse_keys(combo)?;
                let unsure = if is_paste(&keys) { self.password_check()? } else { false };
                self.approve(&format!("Press {combo}"), "", unsure).await?;
                if is_paste(&keys) {
                    self.password_check()?;
                }
                self.driver.keys(&keys)?;
                Ok(format!("Pressed {combo}."))
            }
            Kind::ListApps => {
                self.approve("List open apps", "", false).await?;
                let apps = self.driver.list_apps()?;
                Ok(if apps.is_empty() { "No apps with windows found.".into() } else { apps.join("\n") })
            }
            Kind::FocusApp => {
                self.need(true, false)?;
                let name = arg(&args, "name")?.trim();
                if name.is_empty() {
                    return Err("give the app `name`".into());
                }
                self.approve(&format!("Bring {name} to the front"), "", false).await?;
                self.driver.focus_app(name)?;
                Ok(format!("Focused {name}."))
            }
        }
    }
}

impl Tool for ComputerTool {
    fn spec(&self) -> ToolSpec {
        let (desc, params) = match self.kind {
            Kind::Screenshot => (
                "Capture the owner's whole screen and return the PNG path; look at it with vision_analyze. Coordinates in the other computer_ tools are screen points matching this picture.",
                json!({ "type": "object", "properties": {} }),
            ),
            Kind::Click => (
                "Click at screen point x, y (screen points, from computer_screenshot).",
                json!({ "type": "object", "properties": {
                    "x": { "type": "integer" }, "y": { "type": "integer" },
                    "button": { "type": "string", "enum": ["left", "right", "middle"] },
                    "double": { "type": "boolean" } }, "required": ["x", "y"] }),
            ),
            Kind::Drag => (
                "Drag with the left button from one screen point to another.",
                json!({ "type": "object", "properties": {
                    "from_x": { "type": "integer" }, "from_y": { "type": "integer" },
                    "to_x": { "type": "integer" }, "to_y": { "type": "integer" } },
                    "required": ["from_x", "from_y", "to_x", "to_y"] }),
            ),
            Kind::Scroll => (
                "Scroll, optionally after moving the pointer to screen point x, y. Amount is wheel steps (1 to 50).",
                json!({ "type": "object", "properties": {
                    "x": { "type": "integer" }, "y": { "type": "integer" },
                    "direction": { "type": "string", "enum": ["up", "down", "left", "right"] },
                    "amount": { "type": "integer" } }, "required": ["direction"] }),
            ),
            Kind::Type => (
                "Type text into the focused field (at most 2000 characters). Refused for password fields.",
                json!({ "type": "object", "properties": { "text": { "type": "string" } }, "required": ["text"] }),
            ),
            Kind::Key => (
                "Press a key or shortcut, e.g. enter, esc, cmd+c, ctrl+shift+t.",
                json!({ "type": "object", "properties": { "keys": { "type": "string" } }, "required": ["keys"] }),
            ),
            Kind::ListApps => ("List the apps that have windows open.", json!({ "type": "object", "properties": {} })),
            Kind::FocusApp => (
                "Bring an app to the front by name (from computer_list_apps).",
                json!({ "type": "object", "properties": { "name": { "type": "string" } }, "required": ["name"] }),
            ),
        };
        ToolSpec::function(self.kind.name(), desc, params)
    }

    fn call(&self, args: Value) -> BoxFuture<'_, ToolResult> {
        self.run(args).boxed()
    }
}

/// enigo for input, OS scripts for apps and the password check.
pub struct NativeDriver;

fn enigo() -> Result<enigo::Enigo, String> {
    enigo::Enigo::new(&enigo::Settings::default()).map_err(|e| format!("could not start input control: {e}"))
}

fn input_err(e: enigo::InputError) -> String {
    format!("input failed: {e}")
}

/// Runs a program and returns its trimmed stdout, or an error with stderr.
fn output(program: &str, args: &[&str], env: Option<(&str, &str)>) -> Result<String, String> {
    let mut c = Command::new(program);
    c.args(args);
    if let Some((k, v)) = env {
        c.env(k, v);
    }
    let out = c.output().map_err(|e| format!("could not run {program}: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(format!("{program} failed: {}", String::from_utf8_lossy(&out.stderr).trim()))
    }
}

const WMCTRL_HINT: &str = "Install wmctrl (for example sudo apt install wmctrl) to list and focus apps on Linux.";

impl Driver for NativeDriver {
    fn permissions(&self) -> Permissions {
        permissions()
    }

    fn click(&self, x: i32, y: i32, button: MouseButton, double: bool) -> Result<(), String> {
        use enigo::{Button, Coordinate, Direction, Mouse};
        let mut e = enigo()?;
        e.move_mouse(x, y, Coordinate::Abs).map_err(input_err)?;
        let b = match button {
            MouseButton::Left => Button::Left,
            MouseButton::Right => Button::Right,
            MouseButton::Middle => Button::Middle,
        };
        for _ in 0..if double { 2 } else { 1 } {
            e.button(b, Direction::Click).map_err(input_err)?;
        }
        Ok(())
    }

    fn drag(&self, from: (i32, i32), to: (i32, i32)) -> Result<(), String> {
        use enigo::{Button, Coordinate, Direction, Mouse};
        let mut e = enigo()?;
        e.move_mouse(from.0, from.1, Coordinate::Abs).map_err(input_err)?;
        e.button(Button::Left, Direction::Press).map_err(input_err)?;
        // A few steps in between so apps see a drag, not a jump.
        for i in 1..=10 {
            let p = |a: i32, b: i32| a + (b - a) * i / 10;
            e.move_mouse(p(from.0, to.0), p(from.1, to.1), Coordinate::Abs).map_err(input_err)?;
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        e.button(Button::Left, Direction::Release).map_err(input_err)
    }

    fn scroll(&self, at: Option<(i32, i32)>, dx: i32, dy: i32) -> Result<(), String> {
        use enigo::{Axis, Coordinate, Mouse};
        let mut e = enigo()?;
        if let Some((x, y)) = at {
            e.move_mouse(x, y, Coordinate::Abs).map_err(input_err)?;
        }
        if dy != 0 {
            e.scroll(dy, Axis::Vertical).map_err(input_err)?;
        }
        if dx != 0 {
            e.scroll(dx, Axis::Horizontal).map_err(input_err)?;
        }
        Ok(())
    }

    fn type_text(&self, text: &str) -> Result<(), String> {
        use enigo::Keyboard;
        enigo()?.text(text).map_err(input_err)
    }

    fn keys(&self, keys: &[Key]) -> Result<(), String> {
        use enigo::{Direction, Keyboard};
        let mut e = enigo()?;
        let (last, mods) = keys.split_last().ok_or("no keys")?;
        for k in mods {
            e.key(*k, Direction::Press).map_err(input_err)?;
        }
        let result = e.key(*last, Direction::Click).map_err(input_err);
        for k in mods.iter().rev() {
            let _ = e.key(*k, Direction::Release);
        }
        result
    }

    fn focused_is_password(&self) -> Result<bool, String> {
        match std::env::consts::OS {
            "macos" => {
                let script = "tell application \"System Events\" to tell (first process whose frontmost is true) to \
                              get value of attribute \"AXSubrole\" of (value of attribute \"AXFocusedUIElement\")";
                match output("osascript", &["-e", script], None) {
                    Ok(role) => Ok(role == "AXSecureTextField"),
                    // No focused element (or one without a subrole) is not a password field.
                    Err(e) if e.contains("-1728") || e.contains("-1719") || e.contains("missing value") => Ok(false),
                    Err(e) => Err(e),
                }
            }
            "windows" => {
                let script = "Add-Type -AssemblyName UIAutomationClient; \
                              [System.Windows.Automation.AutomationElement]::FocusedElement.Current.IsPassword";
                output("powershell", &["-NoProfile", "-Command", script], None).map(|s| s.eq_ignore_ascii_case("true"))
            }
            // ponytail: no portable focused-field query on Linux (AT-SPI would need a D-Bus client).
            // The caller treats this as "can't tell" and always shows the card for typing and pasting.
            _ => Err("cannot check for password fields on this system".into()),
        }
    }

    fn list_apps(&self) -> Result<Vec<String>, String> {
        let text = match std::env::consts::OS {
            "macos" => output("osascript", &["-e", "tell application \"System Events\" to get name of every process whose background only is false"], None)?
                .split(", ")
                .map(str::to_string)
                .collect::<Vec<_>>()
                .join("\n"),
            "windows" => output(
                "powershell",
                &["-NoProfile", "-Command", "Get-Process | Where-Object { $_.MainWindowTitle } | ForEach-Object { $_.ProcessName + ': ' + $_.MainWindowTitle }"],
                None,
            )?,
            _ => output("wmctrl", &["-l"], None).map_err(|e| format!("{e}. {WMCTRL_HINT}"))?,
        };
        Ok(text.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).collect())
    }

    fn focus_app(&self, name: &str) -> Result<(), String> {
        // The name is passed as an argument or environment value, never spliced into a script.
        match std::env::consts::OS {
            "macos" => output("osascript", &["-e", "on run argv", "-e", "tell application (item 1 of argv) to activate", "-e", "end run", name], None).map(drop),
            "windows" => {
                let ok = output("powershell", &["-NoProfile", "-Command", "(New-Object -ComObject WScript.Shell).AppActivate($env:ARCHER_APP)"], Some(("ARCHER_APP", name)))?;
                if ok.eq_ignore_ascii_case("true") { Ok(()) } else { Err(format!("no window found for {name}")) }
            }
            _ => output("wmctrl", &["-a", name], None).map(drop).map_err(|e| format!("{e}. {WMCTRL_HINT}")),
        }
    }

    fn frontmost_app(&self) -> String {
        if cfg!(target_os = "macos") {
            output("osascript", &["-e", "tell application \"System Events\" to get name of first process whose frontmost is true"], None).unwrap_or_default()
        } else {
            String::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::AgentEvent;
    use crate::tools::safety::Host;

    #[derive(Default)]
    struct Fake {
        calls: Mutex<Vec<String>>,
        password: Option<bool>,
        no_accessibility: bool,
    }

    impl Driver for Fake {
        fn permissions(&self) -> Permissions {
            Permissions { accessibility: Some(!self.no_accessibility), screen_recording: Some(true) }
        }
        fn click(&self, x: i32, y: i32, _: MouseButton, _: bool) -> Result<(), String> {
            self.calls.lock().unwrap().push(format!("click {x},{y}"));
            Ok(())
        }
        fn drag(&self, _: (i32, i32), _: (i32, i32)) -> Result<(), String> {
            Ok(())
        }
        fn scroll(&self, _: Option<(i32, i32)>, _: i32, _: i32) -> Result<(), String> {
            Ok(())
        }
        fn type_text(&self, text: &str) -> Result<(), String> {
            self.calls.lock().unwrap().push(format!("type {text}"));
            Ok(())
        }
        fn keys(&self, keys: &[Key]) -> Result<(), String> {
            self.calls.lock().unwrap().push(format!("keys {}", keys.len()));
            Ok(())
        }
        fn focused_is_password(&self) -> Result<bool, String> {
            self.password.ok_or_else(|| "can't tell".into())
        }
        fn list_apps(&self) -> Result<Vec<String>, String> {
            Ok(vec!["Notes".into()])
        }
        fn focus_app(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn frontmost_app(&self) -> String {
            "Notes".into()
        }
    }

    /// Answers every card with `answer` and counts the cards.
    struct Owner {
        answer: &'static str,
        asked: Mutex<u32>,
    }

    impl Host for Owner {
        fn ask(&self, _: &str, _: AgentEvent) -> BoxFuture<'static, Option<Value>> {
            *self.asked.lock().unwrap() += 1;
            let a = self.answer;
            async move { Some(Value::String(a.into())) }.boxed()
        }
        fn notify(&self, _: AgentEvent) {}
    }

    fn tool(kind: Kind, conv: i64, owner: &Arc<Owner>, fake: &Arc<Fake>, allowed: &Arc<Mutex<HashSet<i64>>>) -> ComputerTool {
        let guard = Arc::new(Guard { host: Some(owner.clone()), ..Guard::default() });
        ComputerTool {
            kind,
            guard,
            captures_dir: std::env::temp_dir(),
            allowed_chats: allowed.clone(),
            conversation_id: Some(conv),
            driver: fake.clone(),
        }
    }

    #[tokio::test]
    async fn once_asks_each_time_and_always_allows_only_that_chat() {
        let fake = Arc::new(Fake { password: Some(false), ..Fake::default() });
        let allowed = Arc::default();
        let once = Arc::new(Owner { answer: "once", asked: Mutex::new(0) });
        for _ in 0..2 {
            tool(Kind::Click, 1, &once, &fake, &allowed).call(json!({"x": 5, "y": 6})).await.unwrap();
        }
        assert_eq!(*once.asked.lock().unwrap(), 2);

        let always = Arc::new(Owner { answer: "always", asked: Mutex::new(0) });
        for _ in 0..3 {
            tool(Kind::Click, 1, &always, &fake, &allowed).call(json!({"x": 5, "y": 6})).await.unwrap();
        }
        assert_eq!(*always.asked.lock().unwrap(), 1, "allowed for the rest of the chat");
        tool(Kind::Click, 2, &always, &fake, &allowed).call(json!({"x": 5, "y": 6})).await.unwrap();
        assert_eq!(*always.asked.lock().unwrap(), 2, "another chat still asks");

        let deny = Arc::new(Owner { answer: "deny", asked: Mutex::new(0) });
        let before = fake.calls.lock().unwrap().len();
        assert!(tool(Kind::Click, 3, &deny, &fake, &allowed).call(json!({"x": 1, "y": 1})).await.is_err());
        assert_eq!(fake.calls.lock().unwrap().len(), before, "denied action never reaches the driver");
    }

    #[tokio::test]
    async fn password_fields_are_refused_and_unknown_always_asks() {
        let allowed: Arc<Mutex<HashSet<i64>>> = Arc::new(Mutex::new(HashSet::from([1])));
        let owner = Arc::new(Owner { answer: "once", asked: Mutex::new(0) });
        let secret = Arc::new(Fake { password: Some(true), ..Fake::default() });
        let err = tool(Kind::Type, 1, &owner, &secret, &allowed).call(json!({"text": "hunter2"})).await.unwrap_err();
        assert!(err.contains("password"), "{err}");
        let err = tool(Kind::Key, 1, &owner, &secret, &allowed).call(json!({"keys": "cmd+v"})).await.unwrap_err();
        assert!(err.contains("password"), "{err}");
        assert!(secret.calls.lock().unwrap().is_empty());
        assert_eq!(*owner.asked.lock().unwrap(), 0);

        let unknown = Arc::new(Fake::default());
        tool(Kind::Type, 1, &owner, &unknown, &allowed).call(json!({"text": "hi"})).await.unwrap();
        assert_eq!(*owner.asked.lock().unwrap(), 1, "can't tell: the card shows even in an allowed chat");
        assert_eq!(unknown.calls.lock().unwrap().as_slice(), ["type hi"]);
    }

    #[tokio::test]
    async fn missing_permission_explains_how_to_grant_it() {
        let fake = Arc::new(Fake { no_accessibility: true, ..Fake::default() });
        let owner = Arc::new(Owner { answer: "once", asked: Mutex::new(0) });
        let err = tool(Kind::Click, 1, &owner, &fake, &Arc::default()).call(json!({"x": 1, "y": 1})).await.unwrap_err();
        assert!(err.contains("Accessibility") && err.contains(PANE_ACCESSIBILITY), "{err}");
        assert_eq!(*owner.asked.lock().unwrap(), 0);
    }

    #[test]
    fn key_combos_parse() {
        assert_eq!(parse_keys("cmd+shift+t").unwrap(), [Key::Meta, Key::Shift, Key::Unicode('t')]);
        assert_eq!(parse_keys("Enter").unwrap(), [Key::Return]);
        assert!(parse_keys("ctrl+hyper").unwrap_err().contains("unknown key"));
        assert!(parse_keys("ctrl+").is_err());
        assert!(is_paste(&parse_keys("ctrl+v").unwrap()) && !is_paste(&parse_keys("v").unwrap()));
    }
}
