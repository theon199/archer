//! `make setup`: a guided walkthrough for Archer's optional features.

use std::io::Write;

use archer_core::config::Settings;
use archer_setup::{Keychain, Setup, default_config_dir};

fn main() {
    let mut args = std::env::args().skip(1);
    let mut dir = default_config_dir();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--config-dir" => dir = args.next().map(Into::into).unwrap_or(dir),
            "-h" | "--help" => {
                println!("archer-setup [--config-dir <folder>]\nWalks through Archer's optional features and saves your choices.");
                return;
            }
            other => {
                eprintln!("unknown argument {other}; try --help");
                std::process::exit(2);
            }
        }
    }
    let settings = match Settings::load(&dir) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("Could not read {}: {e}. Fix or move the file, then run setup again.", dir.join("settings.json").display());
            std::process::exit(1);
        }
    };
    println!("Settings file: {}", dir.join("settings.json").display());
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
    let stdin = std::io::stdin();
    let mut secrets = Keychain;
    let mut setup = Setup::new(stdin.lock(), std::io::stdout(), &mut secrets, settings, Some(rt));
    setup.run();
    let result = setup.settings.clone().normalized().and_then(|s| s.save(&dir).map_err(|e| e.to_string()));
    print!("{}", setup.summary_table());
    match result {
        Ok(()) => println!("\nSaved. If Archer is running, restart it to pick up the changes."),
        Err(e) => println!("\nNothing was saved: {e}"),
    }
    let _ = std::io::stdout().flush();
}
