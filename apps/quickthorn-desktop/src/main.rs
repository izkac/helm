//! Binary entry for `quickthorn-desktop`.
//!
//! Deliberately thin: everything testable lives in the library, because a
//! `main` cannot be driven from a test.

// Release builds on Windows detach from the console; debug builds keep it so
// `eprintln!` diagnostics (the WebKitGTK notice, startup failures) stay
// visible while developing.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() {
    if let Some(code) = quickthorn_platform::shell_menu::run_worker_if_requested() {
        std::process::exit(code);
    }
    if let Some(code) = quickthorn_core::run_pdf_worker_if_requested() {
        std::process::exit(code);
    }
    if let Err(problem) = quickthorn_core::previous_name::take_over() {
        eprintln!("quickthorn-desktop: {problem}");
        #[cfg(windows)]
        quickthorn_platform::previous_name::show_problem(&problem);
        std::process::exit(1);
    }
    // One optional positional: the directory to open. Not `clap` — a shell
    // that grows a command-line surface is a CLI, and Quickthorn already has one.
    let root = std::env::args_os().nth(1).map(std::path::PathBuf::from);

    if let Err(err) = quickthorn_desktop::run(root) {
        eprintln!("quickthorn-desktop: {err}");
        std::process::exit(1);
    }
}
