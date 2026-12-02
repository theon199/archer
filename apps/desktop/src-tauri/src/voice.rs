//! Voice mode: transcribe what the owner said and speak replies, using the
//! speech setup from Settings. Both report a "set this up" note until configured.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::Serialize;
use tauri::AppHandle;

use archer_core::tools::voice;

use crate::chat::load_settings;

#[derive(Serialize)]
pub struct VoiceStatus {
    /// `None` when ready, else what to set up.
    stt: Option<String>,
    tts: Option<String>,
    hands_free: bool,
    speak_replies: bool,
}

#[tauri::command]
pub fn voice_status(app: AppHandle) -> Result<VoiceStatus, String> {
    let s = load_settings(&app)?;
    Ok(VoiceStatus { stt: voice::stt(&s).err(), tts: voice::tts(&s).err(), hands_free: s.hands_free, speak_replies: s.speak_replies })
}

/// `audio` is a base64 16 kHz mono WAV recorded in the window.
#[tauri::command]
pub async fn transcribe(app: AppHandle, audio: String) -> Result<String, String> {
    let stt = voice::stt(&load_settings(&app)?)?;
    let wav = STANDARD.decode(audio.trim()).map_err(|e| format!("audio is not base64: {e}"))?;
    if wav.len() > 25 * 1024 * 1024 {
        return Err("recording is too long".into());
    }
    stt.transcribe(&wav).await
}

/// Spoken audio for `text`, as a data: URL the window can play.
#[tauri::command]
pub async fn speak(app: AppHandle, text: String) -> Result<String, String> {
    let tts = voice::tts(&load_settings(&app)?)?;
    let (bytes, ext) = tts.synthesize(&text).await?;
    let mime = if ext == "mp3" { "audio/mpeg" } else { "audio/wav" };
    Ok(format!("data:{mime};base64,{}", STANDARD.encode(bytes)))
}
