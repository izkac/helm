//! Binary entry for `quickthorn-cli`.

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() {
    if let Some(code) = quickthorn_platform::shell_menu::run_worker_if_requested() {
        std::process::exit(code);
    }
    quickthorn_platform::shell::prevent_stdio_inheritance();
    if let Some(code) = quickthorn_core::run_pdf_worker_if_requested() {
        std::process::exit(code);
    }
    if let Err(problem) = quickthorn_core::previous_name::take_over() {
        eprintln!("{problem}");
        std::process::exit(1);
    }
    match quickthorn_cli::run_main() {
        Ok(0) => {}
        Ok(code) => std::process::exit(code),
        Err(quickthorn_cli::CliError::Json(payload)) => {
            eprintln!("{payload}");
            std::process::exit(1);
        }
        Err(quickthorn_cli::CliError::JsonApi { payload, exit_code }) => {
            eprintln!("{payload}");
            std::process::exit(exit_code);
        }
        Err(err) => {
            eprintln!(
                "{}",
                quickthorn_platform::native_names::display_path_text(&err.to_string())
            );
            std::process::exit(err.exit_code());
        }
    }
}
