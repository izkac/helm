//! Windows/macOS native source gestures and validated Wry destination events.
use super::{next_id, Event, Result, Source};
use std::sync::{Arc, Mutex, OnceLock};
use tauri::WebviewWindow;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod macos;
#[cfg(target_os = "windows")]
#[path = "windows.rs"]
mod windows;

#[derive(Default)]
struct Native {
    source: Option<Arc<Source>>,
    incoming: Option<u64>,
}
impl Native {
    fn clear_source(&mut self, id: u64) {
        if self.source.as_ref().is_some_and(|source| source.id == id) {
            self.source = None;
        }
        if self.incoming == Some(id) {
            self.incoming = None;
        }
    }
}
static NATIVE: OnceLock<Mutex<Native>> = OnceLock::new();
fn state() -> &'static Mutex<Native> {
    NATIVE.get_or_init(Mutex::default)
}
fn clear_source(id: u64) {
    if let Ok(mut state) = state().lock() {
        state.clear_source(id);
    }
}
pub(super) fn install(window: WebviewWindow) -> Result<()> {
    let events = window.clone();
    let receive = Arc::new(
        move |kind: &str,
              x: f64,
              y: f64,
              incoming: Option<Result<Vec<String>>>,
              shift: bool,
              ctrl: bool,
              own: bool| {
            let Ok(mut state) = state().lock() else {
                return;
            };
            let source = state.source.as_ref().filter(|_| own).cloned();
            let source_id = source.as_ref().map(|s| s.id);
            let id = *state
                .incoming
                .get_or_insert_with(|| source_id.unwrap_or_else(next_id));
            let mut out = Event::new(
                id,
                match kind {
                    "drop" => "drop",
                    "leave" => "leave",
                    _ => "over",
                },
            );
            #[cfg(target_os = "windows")]
            let scale = events.scale_factor().unwrap_or(1.0);
            #[cfg(target_os = "macos")]
            let scale = 1.0;
            out.x = x / scale;
            out.y = y / scale;
            if let Some(source) = &source {
                out.within_quickthorn = true;
                out.source_pane = Some(source.pane);
                out.recorded = true;
            }
            (out.shift, out.ctrl) = (shift, ctrl);
            if let Some(incoming) = incoming {
                match incoming {
                    Ok(paths) => {
                        if kind == "drop" {
                            out.paths = Some(paths);
                        }
                    }
                    Err(error) => {
                        out.kind = "error";
                        out.error = Some(error);
                    }
                }
            }
            if kind == "drop" || kind == "leave" {
                state.incoming = None;
            }
            drop(state);
            if kind == "drop" && out.kind == "drop" {
                if let Some(source) = source {
                    out.record_drop(super::mark_drop(&events, &source));
                }
            }
            out.emit(&events);
        },
    );
    #[cfg(target_os = "windows")]
    {
        windows::install(window, receive)
    }
    #[cfg(target_os = "macos")]
    {
        macos::install(window, receive)
    }
}
pub(super) fn start(window: WebviewWindow, source: Arc<Source>, _x: f64, _y: f64) -> Result<()> {
    {
        let mut state = state()
            .lock()
            .map_err(|_| "Native drag state is unavailable")?;
        if state.source.is_some() {
            return Err("A native drag is already active".into());
        }
        state.source = Some(source.clone());
    }
    let events = window.clone();
    let id = source.id;
    let scheduled = window
        .run_on_main_thread(move || {
            #[cfg(target_os = "windows")]
            {
                let result = windows::start(&source.paths);
                end(events, source.id, result.err());
            }
            #[cfg(target_os = "macos")]
            {
                let id = source.id;
                let finished = events.clone();
                if let Err(error) = macos::start(&events, &source.paths, move || {
                    end(finished.clone(), id, None)
                }) {
                    end(events, id, Some(error));
                }
            }
        })
        .map_err(|e| e.to_string());
    if scheduled.is_err() {
        clear_source(id);
    }
    scheduled
}
fn end(window: WebviewWindow, id: u64, error: Option<String>) {
    let events = window.clone();
    // Queue cleanup after Wry's drop events from the native modal loop.
    let scheduled = window.run_on_main_thread(move || {
        clear_source(id);
        let mut event = Event::new(id, if error.is_some() { "error" } else { "end" });
        event.error = error;
        event.emit(&events);
    });
    if scheduled.is_err() {
        clear_source(id);
        let mut event = Event::new(id, "error");
        event.error = Some("The native drag cleanup could not be scheduled; drag again".into());
        event.emit(&window);
    }
}
pub(super) fn finish(_window: WebviewWindow, _id: u64, _accepted: bool) -> Result<()> {
    Ok(())
}
pub(super) async fn finish_ack(window: WebviewWindow, id: u64, accepted: bool) -> Result<()> {
    // OLE/Cocoa already returned a Copy-only result from their native drop
    // callback. No later request outcome can ask the source to delete.
    finish(window, id, accepted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_native_schedule_clears_only_its_source_and_allows_another_start() {
        let mut native = Native::default();
        native.source = Some(Arc::new(Source {
            id: 1,
            paths: vec![],
            pane: quickthorn_api::PaneSide::Left,
            capture: 41,
            native: true,
        }));
        native.incoming = Some(1);
        native.clear_source(1);
        assert!(
            native.source.is_none(),
            "failed scheduling cannot leave native source Busy"
        );
        assert_eq!(
            native.incoming, None,
            "the ended source cannot lend its terminal id to the next gesture"
        );
        native.source = Some(Arc::new(Source {
            id: 2,
            paths: vec![],
            pane: quickthorn_api::PaneSide::Right,
            capture: 42,
            native: true,
        }));
        native.incoming = Some(2);
        native.clear_source(1);
        assert_eq!(native.source.as_ref().map(|source| source.id), Some(2));
        assert_eq!(native.incoming, Some(2));
        native.clear_source(2);
        assert!(native.source.is_none());
    }
}
