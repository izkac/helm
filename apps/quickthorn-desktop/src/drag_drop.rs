// Native gestures own immutable file references; core owns every mutation.
use crate::{bridge, ShellState};
use quickthorn_api::{FileSource, PaneSide, Query};
use quickthorn_platform::clipboard::{Files, Result};
use serde::Serialize;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex,
};
use tauri::{Emitter, Manager, State, WebviewWindow};

#[cfg(target_os = "linux")]
#[path = "drag_drop/linux.rs"]
mod native;
#[cfg(not(target_os = "linux"))]
#[path = "drag_drop/portable.rs"]
mod native;

static NEXT: AtomicU64 = AtomicU64::new(1);
#[cfg(test)]
#[path = "drag_drop/ownership_tests.rs"]
mod ownership_tests;
fn next_id() -> u64 {
    NEXT.fetch_add(1, Ordering::Relaxed)
}
struct Source {
    id: u64,
    paths: Vec<String>,
    pane: PaneSide,
    capture: u64,
    native: bool,
}
#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Prepared,
    Active,
    DropPending,
}
struct OwnedSource {
    source: Arc<Source>,
    phase: Phase,
}
#[derive(Default)]
struct DragStore {
    owned: Option<OwnedSource>,
}
impl DragStore {
    fn prepare(
        &mut self,
        paths: Vec<String>,
        pane: PaneSide,
        capture: u64,
        native: bool,
    ) -> Result<u64> {
        if self.owned.is_some() {
            return Err(
                "A drag capture is already pending; release the pointer and try again".into(),
            );
        }
        let paths = if native {
            Files::new(paths, false)?.paths
        } else {
            paths
        };
        let id = next_id();
        self.owned = Some(OwnedSource {
            source: Arc::new(Source {
                id,
                paths,
                pane,
                capture,
                native,
            }),
            phase: Phase::Prepared,
        });
        Ok(id)
    }
    fn take(&mut self, id: u64) -> Result<Arc<Source>> {
        let owned = self
            .owned
            .as_mut()
            .filter(|owned| owned.source.id == id)
            .ok_or("The drag capture expired; drag again")?;
        if owned.phase != Phase::Prepared || !owned.source.native {
            return Err("The drag capture expired; drag again".into());
        }
        owned.phase = Phase::Active;
        Ok(owned.source.clone())
    }
    fn cancel(&mut self, id: u64) -> Option<u64> {
        if self
            .owned
            .as_ref()
            .is_some_and(|owned| owned.source.id == id)
        {
            return self.owned.take().map(|owned| owned.source.capture);
        }
        None
    }
    fn mark_drop(&mut self, source: &Arc<Source>) -> bool {
        let Some(owned) = self
            .owned
            .as_mut()
            .filter(|owned| owned.phase == Phase::Active && Arc::ptr_eq(&owned.source, source))
        else {
            return false;
        };
        owned.phase = Phase::DropPending;
        true
    }
    fn end(&mut self, id: u64) -> Option<u64> {
        if self
            .owned
            .as_ref()
            .is_some_and(|owned| owned.source.id == id && owned.phase == Phase::DropPending)
        {
            return None;
        }
        self.cancel(id)
    }
    fn timeout(&mut self, id: u64, capture: u64) -> Option<u64> {
        if self.owned.as_ref().is_some_and(|owned| {
            owned.source.id == id
                && owned.source.capture == capture
                && owned.phase == Phase::DropPending
        }) {
            return self.cancel(id);
        }
        None
    }
    fn claim(&mut self, id: u64) -> Result<u64> {
        let valid = self.owned.as_ref().is_some_and(|owned| {
            owned.source.id == id
                && (owned.phase == Phase::DropPending
                    || (owned.phase == Phase::Prepared && !owned.source.native))
        });
        if !valid {
            return Err("The recorded drag expired; drag the files again".into());
        }
        // Removing the owner is the authority handoff. Neither native end nor
        // a late cancel/timeout can release the request's SAME capture id.
        self.cancel(id)
            .ok_or_else(|| "The recorded drag expired".into())
    }
}
#[derive(Default)]
pub struct DragState(Mutex<DragStore>);
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Event {
    id: u64,
    kind: &'static str,
    x: f64,
    y: f64,
    within_quickthorn: bool,
    source_pane: Option<PaneSide>,
    shift: bool,
    ctrl: bool,
    recorded: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    paths: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}
impl Event {
    fn record_drop(&mut self, marked: bool) {
        self.recorded = true;
        if !marked {
            self.kind = "error";
            self.paths = None;
            self.error = Some("The recorded drag expired; drag the files again".into());
        }
    }
    fn new(id: u64, kind: &'static str) -> Self {
        Self {
            id,
            kind,
            x: 0.0,
            y: 0.0,
            within_quickthorn: false,
            source_pane: None,
            shift: false,
            ctrl: false,
            recorded: false,
            paths: None,
            error: None,
        }
    }
    fn fits(&self) -> bool {
        struct Budget(usize);
        impl std::io::Write for Budget {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0 = self.0.saturating_add(bytes.len());
                if self.0 > quickthorn_platform::clipboard::MAX_BYTES {
                    return Err(std::io::Error::other("Native drag event is too large"));
                }
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        serde_json::to_writer(Budget(0), self).is_ok()
    }
    fn emit(self, window: &WebviewWindow) {
        if self.kind == "end" || self.kind == "error" {
            release_native(window, self.id, self.kind == "end");
        }
        if self.fits() {
            let id = self.id;
            if window.emit("quickthorn-native-drag", self).is_err() {
                release_native(window, id, false);
            }
        } else {
            release_native(window, self.id, false);
            let _ = native::finish(window.clone(), self.id, false);
            let mut error = Self::new(self.id, "error");
            error.error = Some("The encoded drop is too large; choose a smaller batch".into());
            let _ = window.emit("quickthorn-native-drag", error);
        }
    }
}
fn release(shell: &ShellState, capture: Option<u64>) {
    if let Some(capture) = capture {
        let _ = bridge::ask(shell, Query::ReleaseTransfer { capture });
    }
}
fn release_native(window: &WebviewWindow, id: u64, ended: bool) {
    let capture = window
        .state::<DragState>()
        .0
        .lock()
        .ok()
        .and_then(|mut state| {
            if ended {
                state.end(id)
            } else {
                state.cancel(id)
            }
        });
    release(&window.state::<ShellState>(), capture);
}
/// Called with the actual native source, before publishing a drop or ending
/// the OS source. Equal paths or an echoed frontend id grant no authority.
fn mark_drop(window: &WebviewWindow, source: &Arc<Source>) -> bool {
    let marked = window
        .state::<DragState>()
        .0
        .lock()
        .ok()
        .is_some_and(|mut state| state.mark_drop(source));
    if marked {
        let window = window.clone();
        let (id, capture) = (source.id, source.capture);
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(15)).await;
            let expired = window
                .state::<DragState>()
                .0
                .lock()
                .ok()
                .and_then(|mut state| state.timeout(id, capture));
            if expired.is_some() {
                release(&window.state::<ShellState>(), expired);
                let _ = native::finish(window.clone(), id, false);
                let mut event = Event::new(id, "error");
                event.error = Some("The recorded drop expired; drag the files again".into());
                event.emit(&window);
            }
        });
    }
    marked
}
pub fn setup(app: &tauri::App) -> Result<()> {
    if let Some(window) = app.get_webview_window("main") {
        native::install(window)?;
    }
    Ok(())
}
#[tauri::command]
pub async fn drag_prepare(
    source: FileSource,
    require_native: Option<bool>,
    shell: State<'_, ShellState>,
    state: State<'_, DragState>,
) -> Result<u64> {
    let native = require_native.unwrap_or(true);
    let (draft, export) =
        bridge::capture_drag(&shell, source.clone(), native).map_err(|e| e.reason)?;
    let paths = export
        .entries
        .into_iter()
        .filter_map(|entry| entry.os_path)
        .collect();
    let registered = match state.0.lock() {
        Ok(mut state) => state.prepare(paths, source.pane, draft.capture, native),
        Err(_) => Err("Drag state is unavailable".into()),
    };
    if registered.is_err() {
        release(&shell, Some(draft.capture));
    }
    registered
}
#[tauri::command]
pub async fn drag_start(
    window: WebviewWindow,
    state: State<'_, DragState>,
    id: u64,
    x: f64,
    y: f64,
) -> Result<()> {
    let source = state
        .0
        .lock()
        .map_err(|_| "Drag state is unavailable")?
        .take(id)?;
    let result = native::start(window.clone(), source, x, y);
    if result.is_err() {
        release_native(&window, id, false);
    }
    result
}
#[tauri::command]
pub async fn drag_cancel(
    state: State<'_, DragState>,
    shell: State<'_, ShellState>,
    id: u64,
) -> Result<()> {
    let capture = state
        .0
        .lock()
        .map_err(|_| "Drag state is unavailable")?
        .cancel(id);
    release(&shell, capture);
    Ok(())
}
#[tauri::command]
pub async fn drag_claim(state: State<'_, DragState>, id: u64) -> Result<u64> {
    state
        .0
        .lock()
        .map_err(|_| "Drag state is unavailable")?
        .claim(id)
}
#[tauri::command]
pub async fn drag_finish(window: WebviewWindow, id: u64, accepted: bool) -> Result<()> {
    release_native(&window, id, false);
    native::finish_ack(window, id, accepted).await
}

#[cfg(test)]
mod tests {
    use super::*;
    /// An absolute OS path on this platform (`/x` is not one on Windows).
    fn os(path: &str) -> String {
        if cfg!(windows) {
            format!("C:{path}")
        } else {
            path.to_owned()
        }
    }
    #[test]
    fn captured_drag_is_exact_and_stale_cancel_cannot_remove_next_source() {
        let mut state = DragStore::default();
        let paths = vec![os("/a &雪#%\n.txt")];
        let first = state
            .prepare(paths.clone(), quickthorn_api::PaneSide::Left, 100, true)
            .unwrap();
        assert!(state
            .prepare(
                vec![os("/other")],
                quickthorn_api::PaneSide::Right,
                101,
                true
            )
            .is_err());
        let captured = state.take(first).unwrap();
        assert_eq!(captured.paths, paths);
        assert_eq!(state.cancel(first), Some(100));
        let second = state
            .prepare(
                vec![os("/second")],
                quickthorn_api::PaneSide::Right,
                102,
                true,
            )
            .unwrap();
        state.cancel(first);
        assert_eq!(state.take(second).unwrap().paths, [os("/second")]);
        assert_eq!(captured.paths, paths);
    }
    #[test]
    fn incoming_event_refuses_escaped_json_beyond_the_handoff_budget() {
        let mut event = Event::new(4, "drop");
        event.paths = Some(vec![format!("/{}", "\u{1}".repeat(2 * 1024 * 1024))]);
        assert!(!event.fits());
        event.paths = Some(vec!["/a &雪#%\n.txt".into()]);
        assert!(event.fits());
    }
}
