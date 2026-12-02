# Builds and runs the guided setup (crates/archer-setup) on Windows. Safe to re-run.
$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..")
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
  Write-Host "Rust is needed to build the setup tool. Install it from https://rustup.rs, then run scripts\setup.ps1 again."
  exit 1
}
cargo run --release -q -p archer-setup -- @args
