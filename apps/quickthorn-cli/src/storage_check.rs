//! Task Scheduler entry point. The Windows GUI subsystem never allocates a console.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [managed, flag, dir, protect, check] = args.as_slice() else {
        return ExitCode::from(2);
    };
    if managed != "managed"
        || flag != "--config-dir"
        || protect != "protect"
        || check != "check"
        || !std::path::Path::new(dir).is_absolute()
    {
        return ExitCode::from(2);
    }
    let store = quickthorn_core::managed::ManagedStore::at(dir);
    match store.protect(&quickthorn_api::StorageRequest {
        action: quickthorn_api::StorageAction::Check,
        ..Default::default()
    }) {
        Ok(_) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}
