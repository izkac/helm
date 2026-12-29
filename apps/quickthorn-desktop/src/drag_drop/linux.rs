//! GTK values and callbacks stay on the main thread. No filesystem probes.
use super::{next_id, Event, Result, Source};
use gtk::{gdk, prelude::*};
use quickthorn_platform::clipboard::{decode_uris, encode_uris, Files, MAX_BYTES};
use std::{cell::RefCell, rc::Rc, sync::Arc};
use tauri::WebviewWindow;

const URI: &str = "text/uri-list";
const INFO: u32 = 0x48454c4d;
struct Outgoing {
    source: Arc<Source>,
    uris: String,
    context: gdk::DragContext,
    widget: gtk::Widget,
}
struct Incoming {
    id: u64,
    context: gdk::DragContext,
    event: Event,
    time: u32,
    dropped: bool,
}
#[derive(Default)]
struct Native {
    outgoing: Option<Outgoing>,
    incoming: Option<Incoming>,
}
thread_local! { static NATIVE: Rc<RefCell<Native>> = Rc::default(); }

fn configure_uri_target(targets: &gtk::TargetList) {
    // TargetList.add does not replace an earlier entry with the same atom.
    targets.remove(&gdk::Atom::intern(URI));
    targets.add(&gdk::Atom::intern(URI), 0, INFO);
}

fn motion(
    widget: &impl IsA<gtk::Widget>,
    context: &gdk::DragContext,
    x: i32,
    y: i32,
    time: u32,
) -> Option<Event> {
    if !context.list_targets().contains(&gdk::Atom::intern(URI)) {
        return None;
    }
    NATIVE.with(|state| {
        let mut state = state.borrow_mut();
        // GTK creates a destination context even for a same-application drag.
        // Bind it to this active source through GTK's source widget and window.
        let own = state.outgoing.as_ref().filter(|out| {
            context.drag_get_source_widget().as_ref() == Some(&out.widget)
                && context.source_window() == out.context.source_window()
        });
        let source = own.map(|out| (out.source.id, out.source.pane));
        if state
            .incoming
            .as_ref()
            .is_none_or(|input| input.context != *context)
        {
            if state.incoming.as_ref().is_some_and(|input| input.dropped) {
                return None;
            }
            let id = source.map_or_else(next_id, |s| s.0);
            state.incoming = Some(Incoming {
                id,
                context: context.clone(),
                event: Event::new(id, "over"),
                time,
                dropped: false,
            });
        }
        let input = state.incoming.as_mut()?;
        if input.dropped {
            return None;
        }
        let modifiers = widget
            .window()
            .map(|window| window.device_position(&context.device()).3)
            .unwrap_or_else(gdk::ModifierType::empty);
        input.event.x = f64::from(x);
        input.event.y = f64::from(y);
        input.event.within_quickthorn = source.is_some();
        input.event.recorded = source.is_some();
        input.event.source_pane = source.map(|s| s.1);
        input.event.shift = modifiers.contains(gdk::ModifierType::SHIFT_MASK);
        input.event.ctrl = modifiers.contains(gdk::ModifierType::CONTROL_MASK);
        input.time = time;
        Some(input.event.clone())
    })
}

pub(super) fn install(window: WebviewWindow) -> Result<()> {
    let events = window.clone();
    window
        .with_webview(move |view| {
            let widget = view.inner();
            // Keep WebKit's targets for its internal DOM drag route.
            let targets = widget
                .drag_dest_get_target_list()
                .unwrap_or_else(|| gtk::TargetList::new(&[]));
            configure_uri_target(&targets);
            widget.drag_dest_set_target_list(Some(&targets));
            let events_motion = events.clone();
            widget.connect_drag_motion(move |widget, context, x, y, time| {
                let Some(event) = motion(widget, context, x, y, time) else {
                    return false;
                };
                context.drag_status(gdk::DragAction::COPY, time);
                event.emit(&events_motion);
                true
            });
            let events_drop = events.clone();
            widget.connect_drag_drop(move |widget, context, x, y, time| {
                let Some(mut event) = motion(widget, context, x, y, time) else {
                    return false;
                };
                event.kind = "drop";
                let own_paths = NATIVE.with(|state| {
                    let mut state = state.borrow_mut();
                    if let Some(input) = &mut state.incoming {
                        input.dropped = true;
                        input.event = event.clone();
                    }
                    state
                        .outgoing
                        .as_ref()
                        .filter(|out| event.within_quickthorn && out.source.id == event.id)
                        .map(|out| (out.source.paths.clone(), out.source.clone()))
                });
                if let Some((paths, source)) = own_paths {
                    event.paths = Some(paths);
                    event.record_drop(super::mark_drop(&events_drop, &source));
                    event.emit(&events_drop);
                } else {
                    widget.drag_get_data(context, &gdk::Atom::intern(URI), time);
                }
                // A silent external source may never reply. Keep one request, and
                // release its context without joining or accumulating callbacks.
                let id = event_id(context);
                let events_timeout = events_drop.clone();
                glib::timeout_add_local_once(std::time::Duration::from_secs(15), move || {
                    if let Some(id) = id {
                        if finish_local(id, false) {
                            let mut error = Event::new(id, "error");
                            error.error =
                                Some("The native drop did not finish; drag the files again".into());
                            error.emit(&events_timeout);
                        }
                    }
                });
                true
            });
            let events_received = events.clone();
            widget.connect_drag_data_received(move |widget, context, _, _, selection, info, _| {
                if info != INFO {
                    return;
                }
                widget.stop_signal_emission_by_name("drag-data-received");
                let event = NATIVE.with(|state| {
                    state
                        .borrow()
                        .incoming
                        .as_ref()
                        .filter(|input| input.dropped && input.context == *context)
                        .map(|input| input.event.clone())
                });
                let Some(mut event) = event else {
                    return;
                };
                let files = if selection.length() < 0 || selection.format() != 8 {
                    Err("The dropped file list has an unsupported encoding".into())
                } else if selection.length() as usize > MAX_BYTES {
                    Err("The dropped file list is too large; choose a smaller batch".into())
                } else {
                    decode_uris(&selection.data(), false)
                };
                match files {
                    Ok(files) => {
                        event.paths = Some(files.paths);
                        event.emit(&events_received);
                    }
                    Err(error) => {
                        finish_local(event.id, false);
                        event.kind = "error";
                        event.error = Some(error);
                        event.emit(&events_received);
                    }
                }
            });
            let events_leave = events.clone();
            widget.connect_drag_leave(move |_, context, _| {
                if let Some(id) = event_id(context) {
                    Event::new(id, "leave").emit(&events_leave);
                }
            });
            widget.connect_drag_data_get(move |_, context, selection, info, _| {
                if info != INFO {
                    return;
                }
                NATIVE.with(|state| {
                    if let Some(out) = state
                        .borrow()
                        .outgoing
                        .as_ref()
                        .filter(|out| out.context == *context)
                    {
                        selection.set(&gdk::Atom::intern(URI), 8, out.uris.as_bytes());
                    }
                });
            });
            let events_end = events.clone();
            widget.connect_drag_end(move |_, context| {
                end_source(context, &events_end);
            });
            widget.connect_drag_failed(move |_, context, _| {
                end_source(context, &events);
                glib::Propagation::Proceed
            });
        })
        .map_err(|e| e.to_string())
}
fn event_id(context: &gdk::DragContext) -> Option<u64> {
    NATIVE.with(|state| {
        state
            .borrow()
            .incoming
            .as_ref()
            .filter(|input| input.context == *context)
            .map(|input| input.id)
    })
}
fn end_source(context: &gdk::DragContext, window: &WebviewWindow) {
    let source = NATIVE.with(|state| {
        let mut state = state.borrow_mut();
        if state
            .outgoing
            .as_ref()
            .is_some_and(|out| out.context == *context)
        {
            state.outgoing.take()
        } else {
            None
        }
    });
    if let Some(source) = source {
        Event::new(source.source.id, "end").emit(window);
    }
}
pub(super) fn start(window: WebviewWindow, source: Arc<Source>, x: f64, y: f64) -> Result<()> {
    let uris = encode_uris(&Files::new(source.paths.clone(), false)?)?;
    let events = window.clone();
    window
        .with_webview(move |view| {
            let widget = view.inner();
            let result = (|| {
                if NATIVE.with(|state| state.borrow().outgoing.is_some()) {
                    return Err("A native drag is already active".into());
                }
                let pointer = widget
                    .display()
                    .default_seat()
                    .and_then(|seat| seat.pointer())
                    .ok_or("The drag pointer is unavailable")?;
                let modifiers = widget
                    .window()
                    .ok_or("The drag window is unavailable")?
                    .device_position(&pointer)
                    .3;
                if !modifiers.contains(gdk::ModifierType::BUTTON1_MASK) {
                    return Err(
                        "The pointer was released before the drag started; drag again".into(),
                    );
                }
                let targets = gtk::TargetList::new(&[gtk::TargetEntry::new(
                    URI,
                    gtk::TargetFlags::empty(),
                    INFO,
                )]);
                let context = widget
                    .drag_begin_with_coordinates(
                        &targets,
                        gdk::DragAction::COPY,
                        1,
                        None,
                        x as i32,
                        y as i32,
                    )
                    .ok_or("The system refused to start the drag")?;
                context.drag_set_icon_default();
                NATIVE.with(|state| {
                    state.borrow_mut().outgoing = Some(Outgoing {
                        source: source.clone(),
                        uris,
                        context,
                        widget: widget.clone().upcast(),
                    })
                });
                Ok::<_, String>(())
            })();
            if let Err(error) = result {
                let mut event = Event::new(source.id, "error");
                event.error = Some(error);
                event.emit(&events);
            }
        })
        .map_err(|e| e.to_string())
}
fn finish_local(id: u64, accepted: bool) -> bool {
    let input = NATIVE.with(|state| {
        let mut state = state.borrow_mut();
        if state.incoming.as_ref().is_some_and(|input| input.id == id) {
            state.incoming.take()
        } else {
            None
        }
    });
    if let Some(input) = input {
        input.context.drag_finish(accepted, false, input.time);
        true
    } else {
        false
    }
}
pub(super) fn finish(window: WebviewWindow, id: u64, accepted: bool) -> Result<()> {
    window
        .run_on_main_thread(move || {
            finish_local(id, accepted);
        })
        .map_err(|e| e.to_string())
}
pub(super) async fn finish_ack(window: WebviewWindow, id: u64, accepted: bool) -> Result<()> {
    let (send, receive) = tokio::sync::oneshot::channel();
    window
        .run_on_main_thread(move || {
            let completed = finish_local(id, accepted);
            let _ = send.send(completed);
        })
        .map_err(|e| e.to_string())?;
    if receive
        .await
        .map_err(|_| "The native drop acknowledgement was interrupted")?
    {
        Ok(())
    } else {
        Err("The native drop expired before it could be acknowledged; drag again".into())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "Explicit GTK test: requires DISPLAY and runs alone"]
    fn native_uri_target_replaces_webkit_info() {
        use super::*;
        gtk::init().unwrap();
        let targets =
            gtk::TargetList::new(&[gtk::TargetEntry::new(URI, gtk::TargetFlags::empty(), 2)]);
        configure_uri_target(&targets);
        assert_eq!(targets.find(&gdk::Atom::intern(URI)), Some(INFO));
    }
}
