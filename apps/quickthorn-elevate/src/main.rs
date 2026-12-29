#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() -> std::process::ExitCode {
    quickthorn_platform::elevation::helper_main()
}
