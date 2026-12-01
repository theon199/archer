//! Archer agent runtime. Kept free of UI and Tauri dependencies so a CLI or
//! server can drive the same core later.

pub mod agent;
pub mod checkpoint;
pub mod config;
pub mod context;
pub mod llm;
pub mod mcp;
pub mod store;
pub mod tools;
