//! E2E-only foreign X11 drag source for Quickthorn's native drop specs
//! (`pane-mouse-actions` 3.3, operator-approved 2026-09-11).
//!
//! Never shipped: a Cargo example is not built by `cargo build -p quickthorn-desktop`,
//! is not a Tauri binary and is not bundled. Build it with
//! `cargo build -p quickthorn-desktop --release --example e2e_drag_source --target-dir target-e2e`.
//!
//! `e2e_drag_source [--geometry X,Y,WIDTH,HEIGHT] /absolute/file ...`
//!
//! Maps one visible window whose whole body is a GTK drag source offering
//! `text/uri-list` (percent-encoded `file://` URIs) with COPY and MOVE allowed,
//! so the destination, not this program, picks the effect. It never touches the
//! files and writes only JSON lines to stdout: `pid`, `ready` (root geometry once
//! mapped), `begin`, `data-get`, `data-delete` (a destination asking the source
//! to delete its files), `failed` and `end` (the action the destination selected).

use std::process::ExitCode;

#[cfg(target_os = "linux")]
fn main() -> ExitCode {
    match linux::run(std::env::args().skip(1)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("e2e_drag_source: {error}");
            ExitCode::from(2)
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn main() -> ExitCode {
    eprintln!("e2e_drag_source: Linux/X11 only");
    ExitCode::from(2)
}

#[cfg(target_os = "linux")]
mod linux {
    use gtk::{gdk, prelude::*};
    use serde_json::{json, Value};
    use std::path::PathBuf;

    /// The X11 window title `e2e/helpers/nativePointer.py` finds this window by.
    const TITLE: &str = "quickthorn-e2e-drag-source";
    const URI: &str = "text/uri-list";

    struct Args {
        geometry: [i32; 4],
        paths: Vec<PathBuf>,
    }

    fn emit(line: Value) {
        println!("{line}");
    }

    fn parse(mut args: impl Iterator<Item = String>) -> Result<Args, String> {
        let mut geometry = [0, 0, 240, 120];
        let mut paths = Vec::new();
        while let Some(arg) = args.next() {
            if arg == "--geometry" {
                let value = args.next().ok_or("--geometry needs X,Y,WIDTH,HEIGHT")?;
                let parts = value
                    .split(',')
                    .map(str::parse::<i32>)
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|error| format!("--geometry {value}: {error}"))?;
                geometry = parts
                    .try_into()
                    .map_err(|_| format!("--geometry {value}: expected X,Y,WIDTH,HEIGHT"))?;
            } else {
                let path = PathBuf::from(&arg);
                if !path.is_absolute() {
                    return Err(format!("not an absolute path: {arg}"));
                }
                paths.push(path);
            }
        }
        if paths.is_empty() {
            return Err(
                "usage: e2e_drag_source [--geometry X,Y,WIDTH,HEIGHT] /absolute/file ...".into(),
            );
        }
        Ok(Args { geometry, paths })
    }

    /// RFC 2483 `text/uri-list`: one percent-encoded `file://` URI per CRLF line.
    fn uri_list(paths: &[PathBuf]) -> Result<String, String> {
        let mut list = String::new();
        for path in paths {
            let uri = glib::filename_to_uri(path, None)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            list.push_str(&uri);
            list.push_str("\r\n");
        }
        Ok(list)
    }

    fn action_name(action: gdk::DragAction) -> String {
        if action == gdk::DragAction::COPY {
            "copy".into()
        } else if action == gdk::DragAction::MOVE {
            "move".into()
        } else if action.is_empty() {
            "none".into()
        } else {
            format!("{action:?}")
        }
    }

    pub fn run(args: impl Iterator<Item = String>) -> Result<(), String> {
        let Args {
            geometry: [x, y, width, height],
            paths,
        } = parse(args)?;
        let uris = uri_list(&paths)?;
        emit(json!({"event": "pid", "pid": std::process::id()}));
        gtk::init().map_err(|error| error.to_string())?;

        let window = gtk::Window::new(gtk::WindowType::Toplevel);
        window.set_title(TITLE);
        window.set_default_size(width, height);
        window.move_(x, y);
        let body = gtk::EventBox::new();
        body.add(&gtk::Label::new(Some(&format!(
            "Drag {} file(s) into Quickthorn",
            paths.len()
        ))));
        window.add(&body);

        body.drag_source_set(
            gdk::ModifierType::BUTTON1_MASK,
            &[gtk::TargetEntry::new(URI, gtk::TargetFlags::empty(), 0)],
            gdk::DragAction::COPY | gdk::DragAction::MOVE,
        );
        let files = paths.len();
        body.connect_drag_begin(|_, _| emit(json!({"event": "begin"})));
        body.connect_drag_data_get(move |_, _, selection, _, _| {
            let target = selection.target();
            selection.set(&target, 8, uris.as_bytes());
            emit(json!({"event": "data-get", "target": target.name().as_str(), "files": files}));
        });
        body.connect_drag_data_delete(|_, _| emit(json!({"event": "data-delete"})));
        body.connect_drag_failed(|_, _, result| {
            emit(json!({"event": "failed", "result": format!("{result:?}")}));
            glib::Propagation::Proceed
        });
        body.connect_drag_end(|_, context| {
            emit(json!({"event": "end", "action": action_name(context.selected_action())}));
        });

        window.connect_map_event(|window, _| {
            let window = window.clone();
            // Report after the window manager has placed the frame.
            glib::timeout_add_local_once(std::time::Duration::from_millis(300), move || {
                if let Some(surface) = window.window() {
                    let (_, root_x, root_y) = surface.origin();
                    emit(json!({
                        "event": "ready",
                        "x": root_x,
                        "y": root_y,
                        "width": surface.width(),
                        "height": surface.height(),
                    }));
                }
            });
            glib::Propagation::Proceed
        });
        window.connect_delete_event(|_, _| {
            gtk::main_quit();
            glib::Propagation::Proceed
        });
        window.show_all();
        gtk::main();
        Ok(())
    }
}
