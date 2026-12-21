//! `subagent-app`: the Subagent Gateway dashboard in its own desktop window.
//!
//! A small native shell (tao + wry, the window and WebView2 layers Tauri is
//! built on) around the dashboard the gateway already serves. The gateway stays
//! headless; this window only loads its local URL. One window per gateway:
//! launching again focuses it and moves it to the requested page.
//!
//! ```text
//! subagent-app                       open (or focus) the dashboard
//! subagent-app reviews               ... on the review queue
//! subagent-app settings/providers    ... on Settings > Providers
//! ```
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg_attr(not(windows), allow(dead_code))]
mod icon;
#[cfg_attr(not(windows), allow(dead_code))]
mod launch;
#[cfg(windows)]
mod shell;

#[cfg(windows)]
fn main() {
    shell::run();
}

#[cfg(not(windows))]
fn main() {
    eprintln!("subagent-app is Windows-only for now; run `subagent dashboard` to open the dashboard in a browser.");
    std::process::exit(2);
}
