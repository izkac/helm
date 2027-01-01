//! The Properties route is decided in core, from the chosen set alone.
//!
//! Runtime caller: `Query::PropertiesRoute` — the desktop shell asks before it
//! opens anything, and `quickthorn-cli` asks headlessly. Asking must never open a
//! dialog, so every test here also asserts the fake platform recorded nothing.
//!
//! The desktop shape (`probe_support: false`) must make **no native call at
//! all**, because the shell answers this query holding its one workspace lock:
//! [`PanickingSupport`] is what turns a regression there into a red test rather
//! than a five-second freeze nobody notices until a user reports it.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
use quickthorn_api::{Command, FileSource, PaneSide, PropertiesRouteKind, Query, QueryResult};
use quickthorn_core::{build_registry, default_keymap, handle_command, handle_query, Workspace};
use quickthorn_platform::file_properties::{
    ActivationToken, FakeSystemProperties, PropertiesError, PropertiesRequest, Support,
    SystemProperties, MAX_ITEMS,
};
use quickthorn_vfs::{MountTable, VPath};
use serde_json::json;
use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

/// The OS path a file export hands out for `path`: the same plain path, not
/// canonicalized, so an 8.3 short name survives. Exports drop `LocalProvider`'s
/// `\\?\` prefix wherever the plain form reaches the same file.
fn provider_os_path(path: &std::path::Path) -> std::path::PathBuf {
    path.to_path_buf()
}

/// A route whose availability answer is a blocking native call in production.
///
/// Panicking is the point: the decision path the desktop takes must never
/// reach it, and a test that merely counted calls would let a regression pass
/// as "one extra probe".
#[derive(Debug)]
struct PanickingSupport;
impl SystemProperties for PanickingSupport {
    fn support(&self) -> Support {
        panic!(
            "the lock-held decision path must make no native availability call; \
             the desktop learns an absent route from the handoff instead"
        );
    }
    fn show(
        &self,
        _request: &PropertiesRequest,
        _activation: Option<&ActivationToken>,
    ) -> Result<(), PropertiesError> {
        panic!("the decision opens nothing");
    }
}

struct Harness {
    ws: Workspace,
    platform: Arc<FakeSystemProperties>,
}

impl Harness {
    /// A pane over `root` with an available system route.
    fn local(root: &Path) -> Self {
        Self::with(
            open(MountTable::platform_local(), root),
            FakeSystemProperties::available(),
        )
    }

    fn with(mut ws: Workspace, platform: FakeSystemProperties) -> Self {
        let platform = Arc::new(platform);
        ws.set_system_properties(Arc::clone(&platform) as Arc<dyn SystemProperties>);
        Self { ws, platform }
    }

    fn window(&mut self) -> quickthorn_api::WindowResult {
        let tab = self.ws.column(PaneSide::Left).active().id();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let result = handle_query(
                Some(&mut self.ws),
                &build_registry().unwrap(),
                &default_keymap().unwrap(),
                Query::ListWindow {
                    tab,
                    offset: 0,
                    len: 512,
                },
            )
            .unwrap();
            if let QueryResult::Window(window) = result {
                if window.complete {
                    return window;
                }
            }
            assert!(Instant::now() < deadline, "listing did not complete");
            std::thread::yield_now();
        }
    }

    fn exec(&mut self, id: &str) {
        handle_command(
            &mut self.ws,
            &build_registry().unwrap(),
            Command::Execute {
                binding_chord: None,
                id: id.into(),
                args: json!(null),
            },
        )
        .unwrap();
    }

    /// The pane's rendered identity, addressed exactly like the desktop's
    /// `PrepareFileTool` capture.
    fn source(&mut self) -> FileSource {
        let window = self.window();
        FileSource {
            source_id: window.source_id,
            pane: PaneSide::Left,
            tab: self.ws.column(PaneSide::Left).active().id(),
            generation: window.generation,
            fallback_index: None,
        }
    }

    /// Ask about the shown listing, again if the pane was refreshed in between.
    fn ask(&mut self, query: impl Fn(FileSource) -> Query) -> QueryResult {
        loop {
            let query = query(self.source());
            match handle_query(
                Some(&mut self.ws),
                &build_registry().unwrap(),
                &default_keymap().unwrap(),
                query,
            ) {
                Err(error)
                    if matches!(
                        error.kind,
                        quickthorn_api::ApiErrorKind::CursorGenerationMismatch { .. }
                    ) => {}
                answer => return answer.unwrap(),
            }
        }
    }

    /// The route the desktop asks for: decision only, no native call.
    fn route(&mut self) -> quickthorn_api::PropertiesRoute {
        self.route_with(false)
    }

    /// The route `quickthorn-cli` asks for: decision plus the availability probe.
    fn probed_route(&mut self) -> quickthorn_api::PropertiesRoute {
        self.route_with(true)
    }

    fn route_with(&mut self, probe_support: bool) -> quickthorn_api::PropertiesRoute {
        match self.ask(|source| Query::PropertiesRoute {
            source,
            probe_support,
        }) {
            QueryResult::PropertiesRoute(route) => route,
            other => panic!("expected a properties route, got {other:?}"),
        }
    }

    /// The same capture the route decided from, for asserting the fixture's
    /// own shape rather than trusting it.
    fn export(&mut self) -> quickthorn_api::FileExport {
        match self.ask(|source| Query::ExportFiles {
            source_id: source.source_id,
            pane: source.pane,
            tab: source.tab,
            generation: source.generation,
            fallback_index: None,
            require_native: false,
        }) {
            QueryResult::FileExport(export) => export,
            other => panic!("expected an export, got {other:?}"),
        }
    }
}

fn open(mounts: MountTable, root: &Path) -> Workspace {
    let path = VPath::from_os_path(root).unwrap();
    Workspace::new(mounts, path.clone(), path).unwrap()
}

/// The name of the mounted directory, chosen to sort AFTER the local file so
/// the all-or-nothing scan reaches an entry that does have an OS path first.
const VIRTUAL_DIR: &str = "zz-archive";
/// The local file, named to sort first.
const LOCAL_FILE: &str = "a-local.txt";

/// A pane holding one real local file and one entry a mount makes virtual.
fn mixed(root: &Path) -> Harness {
    std::fs::write(root.join(LOCAL_FILE), b"local").unwrap();
    std::fs::create_dir(root.join(VIRTUAL_DIR)).unwrap();
    let mut mounts = MountTable::platform_local();
    let mut mount_point = VPath::from_os_path(root).unwrap();
    mount_point.push(quickthorn_vfs::VfsName::from(VIRTUAL_DIR));
    mounts.mount(
        mount_point,
        Arc::new(quickthorn_testkit::FakeVfs::builder().dir("/").build()),
    );
    Harness::with(open(mounts, root), FakeSystemProperties::available())
}

#[test]
fn properties_takes_the_system_route_when_every_entry_has_an_os_path() {
    let root = tempfile::tempdir().unwrap();
    let names = ["exact ü & name.txt", "second 'quoted'.txt"];
    for name in names {
        std::fs::write(root.path().join(name), b"x").unwrap();
    }
    let mut h = Harness::local(root.path());
    h.window();
    h.exec("select.all");

    let route = h.route();

    assert_eq!(route.route, PropertiesRouteKind::System);
    assert_eq!(route.reason, None);
    let mut expected: Vec<String> = names
        .iter()
        .map(|name| {
            provider_os_path(&root.path().join(name))
                .to_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    expected.sort();
    let mut got = route.paths.clone();
    got.sort();
    assert_eq!(got, expected);
    // Asking is not opening.
    assert!(h.platform.requested().is_empty());
}

#[test]
fn a_mixed_set_falls_back_whole_and_hands_over_nothing() {
    let root = tempfile::tempdir().unwrap();
    let mut h = mixed(root.path());
    h.window();
    h.exec("select.all");

    // The fixture is genuinely mixed, and the entry that DOES have an OS path
    // is examined first — a regression that dropped `os_path` for ordinary
    // local files would change this assertion, not hide behind the virtual one.
    let entries: Vec<(String, Option<String>)> = h
        .export()
        .entries
        .into_iter()
        .map(|entry| (entry.name, entry.os_path))
        .collect();
    assert_eq!(
        entries,
        vec![
            (
                LOCAL_FILE.to_owned(),
                Some(
                    provider_os_path(&root.path().join(LOCAL_FILE))
                        .to_str()
                        .unwrap()
                        .to_owned()
                )
            ),
            (VIRTUAL_DIR.to_owned(), None),
        ]
    );

    let route = h.route();

    assert_eq!(route.route, PropertiesRouteKind::Fallback);
    let reason = route.reason.expect("a fallback states why");
    assert!(
        reason.starts_with("System dialog unavailable for these files"),
        "{reason:?}"
    );
    assert!(reason.contains(VIRTUAL_DIR), "{reason:?}");
    // Not one dialog for the local file and another for the rest: nothing at
    // all crosses to the platform, and the local file — which could have taken
    // the system route on its own — is not dropped to make it apply.
    assert!(route.paths.is_empty(), "{:?}", route.paths);
    assert!(h.platform.requested().is_empty());
}

/// The desktop's shape of the question, answered under the shell's one
/// workspace lock: no native call may happen there, whatever the answer.
#[test]
fn the_desktop_decision_path_makes_no_native_availability_call() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("local.txt"), b"x").unwrap();
    let mut ws = open(MountTable::platform_local(), root.path());
    ws.set_system_properties(Arc::new(PanickingSupport));
    let mut h = Harness {
        ws,
        platform: Arc::new(FakeSystemProperties::available()),
    };
    h.window();
    h.exec("select.all");

    let route = h.route();

    assert_eq!(route.route, PropertiesRouteKind::System);
    assert_eq!(
        route.paths,
        vec![provider_os_path(&root.path().join("local.txt"))
            .to_str()
            .unwrap()
            .to_owned()]
    );
}

/// The same set, asked the way `quickthorn-cli` asks it: the probe runs, and an
/// absent route is reported rather than promised.
#[test]
fn an_unavailable_system_route_falls_back_with_the_platform_s_own_reason() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("local.txt"), b"x").unwrap();
    let mut h = Harness::with(
        open(MountTable::platform_local(), root.path()),
        FakeSystemProperties::unavailable("no file manager on this seat"),
    );
    h.window();
    h.exec("select.all");

    let route = h.probed_route();

    assert_eq!(route.route, PropertiesRouteKind::Fallback);
    let reason = route.reason.expect("a fallback states why");
    assert!(
        reason.starts_with("System dialog unavailable for these files"),
        "{reason:?}"
    );
    assert!(
        reason.contains("no file manager on this seat"),
        "{reason:?}"
    );
    assert!(route.paths.is_empty());
    assert!(h.platform.requested().is_empty());

    // Unprobed, the same absent route answers `System`: the desktop asks that
    // way deliberately and learns the truth from the handoff, off its lock.
    assert_eq!(h.route().route, PropertiesRouteKind::System);
    assert!(h.platform.requested().is_empty());
}

#[test]
fn more_items_than_the_platform_bound_fall_back_instead_of_opening_windows() {
    let root = tempfile::tempdir().unwrap();
    for index in 0..=MAX_ITEMS {
        std::fs::write(root.path().join(format!("file{index}.txt")), b"x").unwrap();
    }
    let mut h = Harness::local(root.path());
    let window = h.window();
    assert_eq!(window.total, (MAX_ITEMS + 1) as u64);
    assert_eq!(
        window.rows.len() as u64,
        window.total + u64::from(window.has_parent_entry)
    );
    h.exec("select.all");

    let route = h.route();

    assert_eq!(route.route, PropertiesRouteKind::Fallback);
    let reason = route.reason.expect("a fallback states why");
    assert!(reason.contains(&MAX_ITEMS.to_string()), "{reason:?}");
    assert!(route.paths.is_empty());
    assert!(h.platform.requested().is_empty());
}

#[test]
fn the_cursor_alone_still_routes_when_nothing_is_selected() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("only.txt"), b"x").unwrap();
    let mut h = Harness::local(root.path());
    h.window();
    h.exec("cursor.first");
    h.exec("cursor.down");

    let route = h.route();

    assert_eq!(route.route, PropertiesRouteKind::System);
    assert_eq!(
        route.paths,
        vec![provider_os_path(&root.path().join("only.txt"))
            .to_str()
            .unwrap()
            .to_owned()]
    );
    assert!(h.platform.requested().is_empty());
}
