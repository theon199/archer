//! Archer agent runtime. Kept free of UI and Tauri dependencies so a CLI or
//! server can drive the same core later.

pub mod chat;
pub mod config;
pub mod llm;
pub mod store;
