//! Archer agent runtime. Kept free of UI and Tauri dependencies so a CLI or
//! server can drive the same core later.

pub mod llm;

/// Version of the runtime, surfaced in the desktop UI to prove the wiring.
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[cfg(test)]
mod tests {
    #[test]
    fn version_is_set() {
        assert!(!super::version().is_empty());
    }
}
