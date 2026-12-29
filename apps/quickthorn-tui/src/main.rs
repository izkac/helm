//! Quickthorn TUI — ratatui over the headless core.

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use std::io::{self, stdout, Stdout};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use crossterm::cursor::Show;
use crossterm::event::{self, DisableFocusChange, EnableFocusChange, Event, KeyEventKind};
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use crossterm::ExecutableCommand;
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;

use quickthorn_tui::{App, ShellError, ShellState};

mod attached_terminal;
use attached_terminal::AttachedTerminal;

type TuiTerminal = Terminal<CrosstermBackend<Stdout>>;

fn main() {
    if let Some(code) = quickthorn_core::run_pdf_worker_if_requested() {
        std::process::exit(code);
    }
    let first = std::env::args().nth(1);
    if first.as_deref() == Some("--version") {
        println!("quickthorn-tui {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    if let Err(problem) = quickthorn_core::previous_name::take_over() {
        eprintln!("quickthorn-tui: {problem}");
        std::process::exit(1);
    }
    let root = first.map(PathBuf::from).unwrap_or_else(|| {
        std::env::current_dir().unwrap_or_else(|err| {
            eprintln!("quickthorn-tui: no working directory: {err}");
            std::process::exit(1);
        })
    });

    match ShellState::open(&root) {
        Ok(state) => {
            if let Err(err) = run_tui(state) {
                eprintln!("quickthorn-tui: {err}");
                std::process::exit(1);
            }
        }
        Err(ShellError::Startup(message)) => {
            eprintln!("quickthorn-tui: {message}");
            std::process::exit(1);
        }
    }
}

fn run_tui(state: ShellState) -> io::Result<()> {
    enable_raw_mode()?;
    let result = (|| {
        stdout()
            .execute(EnterAlternateScreen)?
            .execute(EnableFocusChange)?;
        let mut terminal = setup_terminal()?;
        let attached = Arc::new(AttachedTerminal::default());
        state.with_workspace_mut(|workspace, _| workspace.set_terminal_launcher(attached.clone()));
        if let Ok(store) = state.with_workspace(|workspace, _, _| workspace.managed_store_handle())
        {
            store.start_storage_check();
        }
        let events = state.subscribe();
        run_loop(&mut terminal, App::new(state), events, &attached)
    })();

    let focus = stdout().execute(DisableFocusChange).map(|_| ());
    let raw = disable_raw_mode();
    let screen = stdout()
        .execute(LeaveAlternateScreen)
        .and_then(|output| output.execute(Show))
        .map(|_| ());
    result.and(focus).and(raw).and(screen)
}

fn setup_terminal() -> io::Result<TuiTerminal> {
    let backend = CrosstermBackend::new(stdout());
    let mut terminal = Terminal::new(backend)?;
    terminal.clear()?;
    Ok(terminal)
}

fn run_loop(
    terminal: &mut TuiTerminal,
    mut app: App,
    events: quickthorn_core::EventSubscription,
    attached: &AttachedTerminal,
) -> io::Result<()> {
    let mut active_ticks: u8 = 0;
    let mut dirty = true;
    let mut last_draw = std::time::Instant::now();
    loop {
        let drained: Vec<_> = events
            .drain()
            .into_iter()
            .filter_map(quickthorn_core::to_api_event)
            .collect();
        if !drained.is_empty() {
            active_ticks = 8;
        }
        if app.handle_events(drained) {
            dirty = true;
        }
        // Always draw when state changed; during active background work also
        // fall back to a 4 Hz cadence so timers/spinners stay fresh without
        // burning 60 Hz full-frame workspace queries when idle.
        if dirty || (app.has_live_activity() && last_draw.elapsed() >= Duration::from_millis(250)) {
            app.render_live(terminal)?;
            dirty = false;
            last_draw = std::time::Instant::now();
        }

        if app.should_quit {
            break;
        }

        // Poll at 60 Hz (16 ms) while core events are arriving so listings and
        // jobs update smoothly without the old 100 ms stall; relax to 50 ms
        // when idle.
        let poll_timeout = if active_ticks > 0 {
            active_ticks -= 1;
            Duration::from_millis(16)
        } else {
            Duration::from_millis(50)
        };
        if event::poll(poll_timeout)? {
            active_ticks = 8;
            // Drain queued input events in a bounded batch before redrawing so
            // held arrow/PageDown keys stay crisp without one full frame per event.
            let mut drained = 0usize;
            loop {
                match event::read()? {
                    Event::Key(key) if key.kind == KeyEventKind::Press => {
                        app.handle_key(key);
                        if let Some(status) = attached.take_status() {
                            terminal.clear()?;
                            app.report_attached_status(attached_terminal::describe_result(status));
                        }
                        dirty = true;
                    }
                    Event::Resize(width, height) => {
                        app.handle_resize(width, height);
                        dirty = true;
                    }
                    Event::FocusGained => {
                        app.handle_focus_gained();
                        dirty = true;
                    }
                    _ => {}
                }
                drained += 1;
                if app.should_quit || drained >= 64 || !event::poll(Duration::ZERO)? {
                    break;
                }
            }
        }
    }
    Ok(())
}
