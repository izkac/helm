//! R9 spike backend.
//!
//! Serves windowed rows shaped like `quickthorn_api::Row` over the Tauri IPC bridge,
//! so the spike measures **both** open risks at once:
//!
//! - **R9** — can WebKitGTK composite a virtualized 100k-row list at 60 fps?
//! - **R2** — does a windowed query stay under the 5 ms IPC roundtrip budget?
//!
//! Rows are synthetic on purpose. The question is rendering and transport
//! cost, not listing cost, and `quickthorn-core` already has its own 100k benchmark
//! (`quickthorn-cli bench`). Pulling core in here would add a variable and prove
//! nothing extra.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use serde::Serialize;

/// Same field set and types as `quickthorn_api::Row`, so payload size per row —
/// which is what the IPC budget actually cares about — is representative.
#[derive(Serialize, Clone)]
struct Row {
    name: String,
    size: u64,
    is_dir: bool,
    is_symlink: bool,
    is_hidden: bool,
    selected: bool,
    mtime: Option<i64>,
}

const TOTAL: u64 = 100_000;

/// The whole fixture, built once at startup. Generating per request would
/// measure string formatting rather than transport.
struct Fixture(Vec<Row>);

#[tauri::command]
fn total() -> u64 {
    TOTAL
}

/// Bounded window, mirroring `Query::ListWindow { offset, len }`. `len` is
/// clamped: an unbounded listing over IPC is the thing ADR-0002 exists to
/// prevent, and a spike that quietly allowed it would measure a shape the
/// product will never ship.
#[tauri::command]
fn list_window(state: tauri::State<'_, Fixture>, offset: u64, len: u32) -> Vec<Row> {
    let len = len.min(1_000) as usize;
    let start = offset.min(TOTAL) as usize;
    let end = (start + len).min(TOTAL as usize);
    state.0[start..end].to_vec()
}

/// True when `R9_AUTORUN=1`. Lets `run.sh` get a number with nobody at the
/// keyboard, which is what makes results comparable across machines — a human
/// deciding when to press Run is one more variable.
#[tauri::command]
fn autorun() -> bool {
    std::env::var("R9_AUTORUN").is_ok_and(|v| v == "1")
}

/// Frontend hands the finished measurement back so it reaches stdout, where a
/// script can scrape it, rather than only the webview console.
#[tauri::command]
fn report(app: tauri::AppHandle, json: String, exit: bool) {
    println!("R9_RESULT {json}");
    if exit {
        app.exit(0);
    }
}

fn main() {
    let rows: Vec<Row> = (0..TOTAL)
        .map(|i| Row {
            // Mixed widths and a directory every 32nd entry, so layout work
            // is not uniformly trivial the way `item_00001` would be.
            name: if i % 32 == 0 {
                format!("directory_{i:06}")
            } else {
                format!("stress_{i:06}_{}.dat", "x".repeat((i % 17) as usize))
            },
            size: (i * 7919) % 4_294_967_296,
            is_dir: i % 32 == 0,
            is_symlink: i % 101 == 0,
            is_hidden: i % 13 == 0,
            selected: i % 7 == 0,
            mtime: Some(1_700_000_000 + (i as i64 % 86_400)),
        })
        .collect();

    tauri::Builder::default()
        .manage(Fixture(rows))
        .invoke_handler(tauri::generate_handler![total, list_window, autorun, report])
        .run(tauri::generate_context!())
        .expect("tauri app failed to start");
}
