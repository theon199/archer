//! "Hey Archer": runs the bundled openWakeWord listener while the owner has
//! the wake word on, and tells the window when it hears it.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;

use archer_core::config::Settings;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

const SCRIPT: &str = include_str!("wakeword.py");

#[derive(Default)]
pub struct WakeState {
    child: Mutex<Option<Child>>,
    status: std::sync::Arc<Mutex<Status>>,
}

#[derive(Default, Clone, Serialize)]
pub struct Status {
    listening: bool,
    error: Option<String>,
}

/// Stops any listener, then starts one when the wake word is on and its model exists.
pub fn apply(app: &AppHandle, settings: &Settings) {
    let state = app.state::<WakeState>();
    stop(app);
    *state.status.lock().unwrap() = Status::default();
    if !settings.wake_word {
        return;
    }
    let set_error = |e: String| {
        state.status.lock().unwrap().error = Some(e);
    };
    if settings.wake_word_model.is_empty() || !std::path::Path::new(&settings.wake_word_model).is_file() {
        return set_error("No openWakeWord model file is set. Set it up in Settings > Voice or run make setup.".into());
    }
    let script = match app.path().app_data_dir() {
        Ok(dir) => dir.join("wakeword.py"),
        Err(e) => return set_error(e.to_string()),
    };
    if let Err(e) = std::fs::write(&script, SCRIPT) {
        return set_error(format!("could not write the listener script: {e}"));
    }
    let python = if cfg!(windows) { "python" } else { "python3" };
    let spawned = Command::new(python)
        .arg(&script)
        .args(["--model", &settings.wake_word_model, "--threshold", &settings.wake_word_threshold.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match spawned {
        Ok(c) => c,
        Err(e) => return set_error(format!("could not run {python} ({e}). Install Python 3, then run: python3 -m pip install openwakeword sounddevice")),
    };
    let (out, err) = (child.stdout.take(), child.stderr.take());
    *state.child.lock().unwrap() = Some(child);
    if let Some(err) = err {
        let status = state.status.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(err).lines().map_while(Result::ok).filter(|l| !l.trim().is_empty()) {
                status.lock().unwrap().error = Some(line);
            }
        });
    }
    if let Some(out) = out {
        let (app, status) = (app.clone(), state.status.clone());
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if line == "ready" {
                    status.lock().unwrap().listening = true;
                    let _ = app.emit("wake-listening", true);
                } else if let Some(score) = line.strip_prefix("wake ") {
                    let _ = app.emit("wake-word", score.trim().parse::<f32>().unwrap_or(1.0));
                }
            }
            status.lock().unwrap().listening = false;
            let _ = app.emit("wake-listening", false);
        });
    }
}

pub fn stop(app: &AppHandle) {
    if let Some(mut c) = app.state::<WakeState>().child.lock().unwrap().take() {
        let _ = c.kill();
        let _ = c.wait();
    }
}

#[tauri::command]
pub fn wake_status(app: AppHandle) -> Status {
    app.state::<WakeState>().status.lock().unwrap().clone()
}
