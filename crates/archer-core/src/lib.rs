//! Archer agent runtime. Kept free of UI and Tauri dependencies so a CLI or
//! server can drive the same core later.

pub mod agent;
pub mod checkpoint;
pub mod config;
pub mod context;
pub mod dream;
pub mod export;
pub mod hooks;
pub mod llm;
pub mod mcp;
pub mod prompt;
pub mod schedule;
pub mod skills;
pub mod store;
pub mod subagents;
pub mod tools;

pub mod embedding;
pub mod learning;
pub mod recall;
pub mod memory_runtime;
pub mod consolidation;
pub mod retention;
