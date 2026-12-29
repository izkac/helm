use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{
    Capabilities, ListOptions, ListingStream, Metadata, ReadHandle, ReadSource, VPath, VfsError,
    VfsProvider,
};

use super::search::{
    SearchAnchor, SearchController, SearchCriteria, SearchDirection, SearchPhase, SearchRequest,
};
use super::{ResolvedMode, ViewerMode, ViewerOpenOptions, ViewerSession};

const WAIT: Duration = Duration::from_secs(5);

fn lock_or_recover<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("test path")
}

fn request(
    needle: &str,
    match_case: bool,
    direction: SearchDirection,
    anchor: SearchAnchor,
    wrap: bool,
) -> SearchRequest {
    SearchRequest {
        criteria: SearchCriteria {
            needle: needle.to_owned(),
            match_case,
            regex: false,
        },
        direction,
        anchor,
        wrap,
        content_start: 0,
    }
}

fn wait_settled(controller: &SearchController) -> super::search::SearchState {
    let deadline = Instant::now() + WAIT;
    loop {
        let state = controller.snapshot();
        if state.phase != SearchPhase::Searching {
            return state;
        }
        assert!(Instant::now() < deadline, "search worker did not settle");
        thread::yield_now();
        thread::sleep(Duration::from_millis(1));
    }
}

fn wait_session_settled(session: &ViewerSession) -> super::SearchState {
    let deadline = Instant::now() + WAIT;
    loop {
        let state = session.search_state().expect("session search state");
        if state.phase != SearchPhase::Searching {
            return state;
        }
        assert!(Instant::now() < deadline, "session search did not settle");
        thread::yield_now();
        thread::sleep(Duration::from_millis(1));
    }
}

fn start(
    provider: Arc<dyn VfsProvider + Send + Sync>,
    body_len: usize,
    chunk_size: usize,
    request: SearchRequest,
) -> SearchController {
    SearchController::spawn(
        provider,
        vp("/file.txt"),
        body_len as u64,
        chunk_size,
        7,
        request,
    )
    .expect("worker starts")
}

#[test]
fn viewer_search_worker_finds_boundary_match_with_ascii_case_folding_and_bounded_reads() {
    let body = b"first\nxxNeEdLezz\nlast\n".to_vec();
    let expected_start = body
        .windows(b"NeEdLe".len())
        .position(|window| window == b"NeEdLe")
        .expect("fixture contains needle");
    let expected_line = body[..expected_start]
        .iter()
        .filter(|&&byte| byte == b'\n')
        .count() as u64;
    let expected_column = expected_start
        - body[..expected_start]
            .iter()
            .rposition(|&byte| byte == b'\n')
            .map_or(0, |newline| newline + 1);
    let max_read = Arc::new(AtomicUsize::new(0));
    let provider = Arc::new(SpyProvider::new(body.clone(), Arc::clone(&max_read)));
    let chunk_size = 5;

    let state = wait_settled(&start(
        provider,
        body.len(),
        chunk_size,
        request(
            "needle",
            false,
            SearchDirection::Forward,
            SearchAnchor::Byte(0),
            false,
        ),
    ));

    assert_eq!(state.phase, SearchPhase::Found);
    let found = state.active_match.expect("one active match");
    assert_eq!(found.byte_start, expected_start as u64);
    assert_eq!(found.byte_end, (expected_start + b"NeEdLe".len()) as u64);
    assert_eq!(found.line, expected_line);
    assert_eq!(found.byte_column, expected_column as u64);
    assert!(
        state.bytes_scanned < body.len() as u64,
        "forward stops at first eligible match"
    );
    assert!(max_read.load(Ordering::SeqCst) <= chunk_size);

    let exact = wait_settled(&start(
        Arc::new(SpyProvider::new(
            body.clone(),
            Arc::new(AtomicUsize::new(0)),
        )),
        body.len(),
        chunk_size,
        request(
            "needle",
            true,
            SearchDirection::Forward,
            SearchAnchor::Byte(0),
            false,
        ),
    ));
    assert_eq!(exact.phase, SearchPhase::NotFound);
    assert!(exact.active_match.is_none());
}

#[test]
fn viewer_search_worker_reaches_overlaps_and_wraps_in_both_directions() {
    let body = b"ababa".to_vec();
    let provider = || {
        Arc::new(SpyProvider::new(
            body.clone(),
            Arc::new(AtomicUsize::new(0)),
        )) as Arc<dyn VfsProvider + Send + Sync>
    };

    let next = wait_settled(&start(
        provider(),
        body.len(),
        2,
        request(
            "aba",
            true,
            SearchDirection::Forward,
            SearchAnchor::Byte(1),
            true,
        ),
    ));
    assert_eq!(next.active_match.expect("overlapping next").byte_start, 2);
    assert!(!next.wrapped);

    let next_wrap = wait_settled(&start(
        provider(),
        body.len(),
        2,
        request(
            "aba",
            true,
            SearchDirection::Forward,
            SearchAnchor::Byte(3),
            true,
        ),
    ));
    assert_eq!(next_wrap.active_match.expect("wrapped first").byte_start, 0);
    assert!(next_wrap.wrapped);

    let previous = wait_settled(&start(
        provider(),
        body.len(),
        2,
        request(
            "aba",
            true,
            SearchDirection::Backward,
            SearchAnchor::Byte(2),
            true,
        ),
    ));
    assert_eq!(previous.active_match.expect("predecessor").byte_start, 0);
    assert!(!previous.wrapped);

    let previous_wrap = wait_settled(&start(
        provider(),
        body.len(),
        2,
        request(
            "aba",
            true,
            SearchDirection::Backward,
            SearchAnchor::Byte(0),
            true,
        ),
    ));
    assert_eq!(
        previous_wrap.active_match.expect("wrapped last").byte_start,
        2
    );
    assert!(previous_wrap.wrapped);
}

#[test]
fn viewer_search_previous_waits_for_boundary_overlap() {
    let body = b"aaaaaa".to_vec();
    let state = wait_settled(&start(
        Arc::new(SpyProvider::new(
            body.clone(),
            Arc::new(AtomicUsize::new(0)),
        )),
        body.len(),
        3,
        request(
            "aaa",
            true,
            SearchDirection::Backward,
            SearchAnchor::Byte(3),
            false,
        ),
    ));

    assert_eq!(state.phase, SearchPhase::Found);
    assert_eq!(
        state.active_match.expect("nearest predecessor").byte_start,
        2
    );
}

#[test]
fn viewer_search_worker_reports_no_match_and_provider_failure() {
    let body = b"one\ntwo\nthree\n".to_vec();
    let no_match = wait_settled(&start(
        Arc::new(SpyProvider::new(
            body.clone(),
            Arc::new(AtomicUsize::new(0)),
        )),
        body.len(),
        4,
        request(
            "absent",
            false,
            SearchDirection::Forward,
            SearchAnchor::Line(0),
            true,
        ),
    ));
    assert_eq!(no_match.phase, SearchPhase::NotFound);
    assert_eq!(no_match.bytes_scanned, body.len() as u64);
    assert!(no_match.active_match.is_none());
    assert!(no_match.failure.is_none());

    let failure = wait_settled(&start(
        Arc::new(SpyProvider::failing(body.clone(), 1)),
        body.len(),
        4,
        request(
            "three",
            false,
            SearchDirection::Forward,
            SearchAnchor::Line(0),
            false,
        ),
    ));
    assert_eq!(failure.phase, SearchPhase::Failed);
    assert_eq!(failure.bytes_scanned, 4);
    assert!(matches!(
        failure.failure,
        Some(crate::CoreError::Vfs(VfsError::Io { .. }))
    ));
    assert!(failure.active_match.is_none());
}

#[test]
fn viewer_regex_worker_cancellation_prevents_landing_after_an_inflight_read() {
    let body = b"needle after cancellation".to_vec();
    let gate = Arc::new(ReadGate::default());
    let provider = Arc::new(SpyProvider::gated(body.clone(), Arc::clone(&gate)));
    let mut regex = request(
        "n[e]+dle",
        true,
        SearchDirection::Forward,
        SearchAnchor::Byte(0),
        false,
    );
    regex.criteria.regex = true;
    let controller = start(provider, body.len(), body.len(), regex);

    gate.wait_until_entered();
    controller.cancel();
    gate.release();

    gate.wait_until_closed();
    let state = controller.snapshot();
    assert_ne!(state.phase, SearchPhase::Found);
    assert!(state.active_match.is_none());
}

#[test]
fn viewer_regex_refusal_reads_nothing_and_preserves_navigation() {
    let provider = Arc::new(SpyProvider::new(
        b"one\nsecond ERR-042\n".to_vec(),
        Arc::new(AtomicUsize::new(0)),
    ));
    let mut session = ViewerSession::open(
        provider.clone(),
        vp("/file.txt"),
        ViewerOpenOptions {
            mode: ViewerMode::Text,
            ..ViewerOpenOptions::default()
        },
    )
    .expect("open viewer");
    let navigation = session.goto_line(2).expect("land on line two");
    let opened = provider.read_opens.load(Ordering::SeqCst);
    for needle in ["[".to_owned(), "x".repeat(4097), "\\w{99999}".to_owned()] {
        assert!(matches!(
            session.start_search(
                SearchCriteria {
                    needle,
                    match_case: false,
                    regex: true
                },
                None
            ),
            Err(crate::CoreError::InvalidViewerRegex { .. })
        ));
        assert_eq!(provider.read_opens.load(Ordering::SeqCst), opened);
        assert_eq!(session.navigation_state(), Some(navigation));
    }
}

#[test]
fn viewer_session_search_replacement_and_mode_switch_cancel_obsolete_generations() {
    let body = b"old needle\nnew needle\n".to_vec();
    let gate = Arc::new(ReadGate::default());
    let provider = Arc::new(SpyProvider::gated_on_open(
        body.clone(),
        Arc::clone(&gate),
        2,
    ));
    let mut session = ViewerSession::open(
        provider,
        vp("/file.txt"),
        ViewerOpenOptions {
            mode: ViewerMode::Text,
            chunk_size: 3,
            preview_max: 1024,
        },
    )
    .expect("open");

    session
        .start_search(
            SearchCriteria {
                needle: "old".to_owned(),
                match_case: true,
                regex: false,
            },
            Some(0),
        )
        .expect("old starts");
    gate.wait_until_entered();
    let old_generation = session.search_state().expect("old state").generation;
    session
        .start_search(
            SearchCriteria {
                needle: "new".to_owned(),
                match_case: true,
                regex: false,
            },
            Some(0),
        )
        .expect("replacement starts");
    let replacement = wait_session_settled(&session);
    assert!(replacement.generation > old_generation);
    assert_eq!(replacement.criteria.needle, "new");
    assert_eq!(replacement.active_match.expect("new match").line, 1);
    gate.release();
    thread::sleep(Duration::from_millis(5));
    let after_stale_worker = session.search_state().expect("replacement remains current");
    assert_eq!(after_stale_worker.generation, replacement.generation);
    assert_eq!(after_stale_worker.criteria.needle, "new");

    session.set_mode(ViewerMode::Hex).expect("switch mode");
    assert_eq!(session.mode(), ResolvedMode::Hex);
    assert!(
        session.search_state().is_none(),
        "mode switch clears search"
    );
}

#[test]
fn viewer_session_search_refuses_bad_input_without_discarding_the_text_window() {
    let body = b"kept window\n".to_vec();
    let provider = Arc::new(SpyProvider::new(
        body.clone(),
        Arc::new(AtomicUsize::new(0)),
    ));
    let mut session = ViewerSession::open(
        provider,
        vp("/file.txt"),
        ViewerOpenOptions {
            mode: ViewerMode::Text,
            chunk_size: 4,
            preview_max: 1024,
        },
    )
    .expect("open");
    let before = session.query_text_window(0, 1).expect("initial window");

    let multiline = session
        .start_search(
            SearchCriteria {
                needle: "kept\nwindow".to_owned(),
                match_case: false,
                regex: false,
            },
            None,
        )
        .expect_err("multiline refused");
    assert!(matches!(
        multiline,
        crate::CoreError::InvalidViewerSearchNeedle { .. }
    ));
    assert!(session.search_state().is_none());
    assert_eq!(
        session.query_text_window(0, 1).expect("still usable"),
        before
    );

    session.set_mode(ViewerMode::Hex).expect("hex");
    let unsupported = session
        .start_search(
            SearchCriteria {
                needle: "kept".to_owned(),
                match_case: false,
                regex: false,
            },
            None,
        )
        .expect_err("hex search refused");
    assert!(matches!(
        unsupported,
        crate::CoreError::UnsupportedViewerSearchMode { .. }
    ));
    assert!(
        session
            .query_hex_window(0, 1)
            .expect("hex still usable")
            .rows
            .len()
            == 1
    );
}

#[test]
fn viewer_session_search_exposes_window_local_overlaps_and_goto_revision() {
    let body = b"zero\none\nbanana\nthree\nfour\n".to_vec();
    let provider = Arc::new(SpyProvider::new(
        body.clone(),
        Arc::new(AtomicUsize::new(0)),
    ));
    let mut session = ViewerSession::open(
        provider,
        vp("/file.txt"),
        ViewerOpenOptions {
            mode: ViewerMode::Text,
            chunk_size: 4,
            preview_max: 1024,
        },
    )
    .expect("open");
    session
        .start_search(
            SearchCriteria {
                needle: "ana".to_owned(),
                match_case: true,
                regex: false,
            },
            Some(0),
        )
        .expect("search starts");
    let found = wait_session_settled(&session);
    assert_eq!(found.active_match.as_ref().expect("active").line, 2);

    let outside = session.query_text_window(0, 2).expect("outside window");
    assert!(outside.match_spans.is_empty());
    let window = session.query_text_window(2, 1).expect("match window");
    assert_eq!(
        window.match_spans.len(),
        2,
        "both overlapping spans are local"
    );
    assert_eq!(window.match_spans[0].byte_start, 1);
    assert_eq!(window.match_spans[1].byte_start, 3);
    assert!(window.match_spans[0].active);
    assert!(!window.match_spans[1].active);
    assert!(window
        .match_spans
        .iter()
        .all(|span| span.line_index == window.lines[0].line_index));

    let search_navigation = session.navigation_state().expect("match navigation");
    assert_eq!(search_navigation.target_line, 2);
    session.search_next(false).expect("overlapping next starts");
    let next = wait_session_settled(&session);
    assert_eq!(
        next.active_match
            .as_ref()
            .expect("second overlap")
            .byte_column,
        3
    );
    assert!(!next.wrapped);
    session.search_next(true).expect("wrapped next starts");
    let wrapped_next = wait_session_settled(&session);
    assert_eq!(
        wrapped_next
            .active_match
            .as_ref()
            .expect("wrapped first")
            .byte_column,
        1
    );
    assert!(wrapped_next.wrapped);
    session
        .search_previous(true)
        .expect("wrapped previous starts");
    let wrapped_previous = wait_session_settled(&session);
    assert_eq!(
        wrapped_previous
            .active_match
            .as_ref()
            .expect("wrapped last")
            .byte_column,
        3
    );
    assert!(wrapped_previous.wrapped);
    let goto = session.goto_line(4).expect("one-based line exists");
    assert_eq!(goto.target_line, 3);
    assert!(goto.revision > search_navigation.revision);
    let refused = session.goto_line(99).expect_err("past EOF refused");
    assert!(matches!(
        refused,
        crate::CoreError::ViewerLineOutOfRange {
            requested: 99,
            total: 5
        }
    ));
    assert_eq!(session.navigation_state(), Some(goto));
}

struct SpyProvider {
    inner: Arc<FakeVfs>,
    max_read: Arc<AtomicUsize>,
    fail_after_reads: Option<usize>,
    gate: Option<Arc<ReadGate>>,
    gate_on_open: Option<usize>,
    read_opens: AtomicUsize,
}

impl SpyProvider {
    fn new(body: Vec<u8>, max_read: Arc<AtomicUsize>) -> Self {
        Self {
            inner: Arc::new(
                FakeVfs::builder()
                    .dir("/")
                    .file_with_content("/file.txt", body)
                    .build(),
            ),
            max_read,
            fail_after_reads: None,
            gate: None,
            gate_on_open: None,
            read_opens: AtomicUsize::new(0),
        }
    }

    fn failing(body: Vec<u8>, fail_after_reads: usize) -> Self {
        Self {
            fail_after_reads: Some(fail_after_reads),
            ..Self::new(body, Arc::new(AtomicUsize::new(0)))
        }
    }

    fn gated(body: Vec<u8>, gate: Arc<ReadGate>) -> Self {
        Self {
            gate: Some(gate),
            gate_on_open: Some(1),
            ..Self::new(body, Arc::new(AtomicUsize::new(0)))
        }
    }

    fn gated_on_open(body: Vec<u8>, gate: Arc<ReadGate>, open: usize) -> Self {
        Self {
            gate: Some(gate),
            gate_on_open: Some(open),
            ..Self::new(body, Arc::new(AtomicUsize::new(0)))
        }
    }
}

impl VfsProvider for SpyProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.inner.capabilities()
        }
    }

    fn list(&self, path: &VPath, opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
        self.inner.list(path, opts)
    }

    fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<Metadata> {
        self.inner.metadata(path)
    }

    fn read(&self, path: &VPath) -> quickthorn_vfs::Result<ReadHandle> {
        let open = self.read_opens.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(ReadHandle::new(Box::new(SpySource {
            inner: self.inner.read(path)?,
            max_read: Arc::clone(&self.max_read),
            reads: 0,
            fail_after_reads: self.fail_after_reads,
            gate: (self.gate_on_open == Some(open))
                .then(|| self.gate.clone())
                .flatten(),
        })))
    }
}

struct SpySource {
    inner: ReadHandle,
    max_read: Arc<AtomicUsize>,
    reads: usize,
    fail_after_reads: Option<usize>,
    gate: Option<Arc<ReadGate>>,
}

impl ReadSource for SpySource {
    fn read_chunk(&mut self, buf: &mut [u8]) -> quickthorn_vfs::Result<usize> {
        self.max_read.fetch_max(buf.len(), Ordering::SeqCst);
        if self.fail_after_reads == Some(self.reads) {
            return Err(VfsError::Io {
                message: "injected viewer search read failure".to_owned(),
            });
        }
        if self.reads == 0 {
            if let Some(gate) = &self.gate {
                gate.enter_and_wait();
            }
        }
        self.reads += 1;
        self.inner.read(buf)
    }
}

impl Drop for SpySource {
    fn drop(&mut self) {
        if let Some(gate) = &self.gate {
            lock_or_recover(&gate.state).2 = true;
            gate.changed.notify_all();
        }
    }
}

#[derive(Default)]
struct ReadGate {
    state: Mutex<(bool, bool, bool)>,
    changed: Condvar,
}

impl ReadGate {
    fn enter_and_wait(&self) {
        let mut state = lock_or_recover(&self.state);
        state.0 = true;
        self.changed.notify_all();
        while !state.1 {
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn wait_until_entered(&self) {
        let deadline = Instant::now() + WAIT;
        let mut state = lock_or_recover(&self.state);
        while !state.0 {
            let now = Instant::now();
            assert!(now < deadline, "worker did not enter gated read");
            let wait = deadline.saturating_duration_since(now);
            let result = self.changed.wait_timeout(state, wait);
            let (next, _) = result.unwrap_or_else(PoisonError::into_inner);
            state = next;
        }
    }

    fn release(&self) {
        let mut state = lock_or_recover(&self.state);
        state.1 = true;
        self.changed.notify_all();
    }

    fn wait_until_closed(&self) {
        let (state, _) = self
            .changed
            .wait_timeout_while(lock_or_recover(&self.state), WAIT, |state| !state.2)
            .unwrap_or_else(PoisonError::into_inner);
        assert!(state.2, "worker did not close the read handle");
    }
}
