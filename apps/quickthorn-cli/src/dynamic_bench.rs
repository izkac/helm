//! Measurement-only CLI caller of the real dynamic resolver and cached picker.
//! Native directory IO is counted, not replaced. Input seams have observable
//! calls and positive controls; warm cached queries must never consult them.
use super::{wait_for_session_complete, CliError, ListingSession};
use quickthorn_api::{
    DynamicResolutionOutcome, DynamicResolutionStatus, DynamicResolveArgs, DynamicResolveSource,
    FavoriteRecord, FavoriteTarget, FolderSearchArgs, FolderSearchWindow, NativeVariablePolicy,
    PaneSide, Query, QueryResult,
};
use quickthorn_core::{FavoriteSnapshot, FavoriteStore, NativeKnownFolder, Workspace};
use quickthorn_vfs::{
    Capabilities, ListOptions, ListingStream, LocalProvider, Metadata, MountTable, ProviderKind,
    VPath, VfsError, VfsProvider,
};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    path::Path,
    sync::{
        atomic::{AtomicU64, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant, UNIX_EPOCH},
};

fn check(ok: bool, reason: &str) -> Result<(), CliError> {
    if ok {
        Ok(())
    } else {
        Err(CliError::Msg(reason.into()))
    }
}
fn message(error: impl std::fmt::Display) -> CliError {
    CliError::Msg(error.to_string())
}
fn ms(elapsed: Duration) -> f64 {
    elapsed.as_secs_f64() * 1000.0
}

struct Counted {
    native: LocalProvider,
    lists: AtomicU64,
    metadata: AtomicU64,
    entries: Arc<AtomicU64>,
    native_ns: Arc<AtomicU64>,
    first_list_ns: AtomicU64,
    origin: Mutex<Instant>,
}
impl Counted {
    fn new(root: &Path) -> Self {
        Self {
            native: LocalProvider::new(root.to_path_buf()),
            lists: AtomicU64::new(0),
            metadata: AtomicU64::new(0),
            entries: Arc::new(AtomicU64::new(0)),
            native_ns: Arc::new(AtomicU64::new(0)),
            first_list_ns: AtomicU64::new(u64::MAX),
            origin: Mutex::new(Instant::now()),
        }
    }
    fn reset(&self, origin: Instant) {
        self.lists.store(0, Ordering::Relaxed);
        self.metadata.store(0, Ordering::Relaxed);
        self.entries.store(0, Ordering::Relaxed);
        self.native_ns.store(0, Ordering::Relaxed);
        self.first_list_ns.store(u64::MAX, Ordering::Relaxed);
        *self.origin.lock().unwrap_or_else(|p| p.into_inner()) = origin;
    }
    fn work(&self, inputs: &Inputs, before: [usize; 3]) -> Value {
        let after = inputs.calls();
        json!({"list":self.lists.load(Ordering::Relaxed), "metadata":self.metadata.load(Ordering::Relaxed),
            "entries":self.entries.load(Ordering::Relaxed), "env":after[0]-before[0],
            "known":after[1]-before[1], "calendar":after[2]-before[2]})
    }
}
impl VfsProvider for Counted {
    // Only listing/metadata are used; fixture watchers/mutations are deliberately
    // unavailable. The underlying native provider and its listing workers are real.
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            list: true,
            metadata: true,
            ..Default::default()
        }
    }
    fn kind(&self) -> ProviderKind {
        ProviderKind::Local
    }
    fn metadata(&self, path: &VPath) -> Result<Metadata, VfsError> {
        self.metadata.fetch_add(1, Ordering::Relaxed);
        self.native.metadata(path)
    }
    fn list(&self, path: &VPath, options: ListOptions) -> Result<ListingStream, VfsError> {
        self.lists.fetch_add(1, Ordering::Relaxed);
        let since = self
            .origin
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .elapsed()
            .as_nanos() as u64;
        let _ = self.first_list_ns.compare_exchange(
            u64::MAX,
            since,
            Ordering::Relaxed,
            Ordering::Relaxed,
        );
        let start = Instant::now();
        let mut stream = self.native.list(path, options)?;
        self.native_ns
            .fetch_add(start.elapsed().as_nanos() as u64, Ordering::Relaxed);
        let entries = self.entries.clone();
        let native_ns = self.native_ns.clone();
        Ok(ListingStream::from_iter(std::iter::from_fn(move || {
            let start = Instant::now();
            let item = stream.next();
            native_ns.fetch_add(start.elapsed().as_nanos() as u64, Ordering::Relaxed);
            if item.is_some() {
                entries.fetch_add(1, Ordering::Relaxed);
            }
            item
        })))
    }
}

#[derive(Default)]
struct Inputs {
    env: AtomicUsize,
    known: AtomicUsize,
    calendar: AtomicUsize,
    native_calendar: quickthorn_core::SystemLocalCalendar,
}
impl Inputs {
    fn calls(&self) -> [usize; 3] {
        [
            self.env.load(Ordering::Relaxed),
            self.known.load(Ordering::Relaxed),
            self.calendar.load(Ordering::Relaxed),
        ]
    }
}
impl quickthorn_core::EnvLookup for Inputs {
    fn var_os(&self, name: &str) -> Option<std::ffi::OsString> {
        self.env.fetch_add(1, Ordering::Relaxed);
        quickthorn_core::EnvLookup::var_os(&quickthorn_core::SystemEnvLookup, name)
    }
}
impl quickthorn_core::KnownFolders for Inputs {
    fn resolve(
        &self,
        folder: NativeKnownFolder,
    ) -> Result<std::path::PathBuf, quickthorn_core::KnownFolderError> {
        self.known.fetch_add(1, Ordering::Relaxed);
        quickthorn_core::KnownFolders::resolve(&quickthorn_core::OsKnownFolders, folder)
    }
}
impl quickthorn_core::LocalCalendar for Inputs {
    fn snapshot(&self) -> Result<quickthorn_core::LocalDate, quickthorn_core::LocalDateError> {
        self.calendar.fetch_add(1, Ordering::Relaxed);
        quickthorn_core::LocalCalendar::snapshot(&self.native_calendar)
    }
}
fn query(
    ws: &mut Workspace,
    registry: &quickthorn_core::Registry<Workspace>,
    keymap: &quickthorn_core::Keymap,
    q: Query,
) -> Result<QueryResult, CliError> {
    quickthorn_core::handle_query(Some(ws), registry, keymap, q)
        .map_err(|e| message(format!("{e:?}")))
}
fn resolve(
    ws: &mut Workspace,
    registry: &quickthorn_core::Registry<Workspace>,
    keymap: &quickthorn_core::Keymap,
    source: DynamicResolveSource,
    intent: &str,
    generation: u64,
) -> Result<quickthorn_api::DynamicTargetResolution, CliError> {
    let args = DynamicResolveArgs {
        source,
        context: ws.capture_folder_context(None),
        intent: intent.into(),
        generation,
        allow_filesystem: true,
        native_variables: NativeVariablePolicy::Literal,
        current_folder: None,
    };
    let mut result = query(
        ws,
        registry,
        keymap,
        Query::ResolveFavoriteTarget { query: args },
    )?;
    let waiting = Instant::now();
    loop {
        let QueryResult::FavoriteTargetResolution(resolution) = result else {
            return Err(message("unexpected resolution result"));
        };
        if resolution.status != DynamicResolutionStatus::Pending {
            return Ok(resolution);
        }
        check(
            waiting.elapsed() < super::SESSION_COMPLETE_TIMEOUT,
            "benchmark resolution did not complete within the harness backstop",
        )?;
        if waiting.elapsed() < Duration::from_millis(2) {
            std::thread::yield_now();
        } else {
            std::thread::sleep(Duration::from_millis(1));
        }
        result = query(
            ws,
            registry,
            keymap,
            Query::FavoriteTargetResolution {
                intent: intent.into(),
                generation,
            },
        )?;
    }
}
fn folders(
    ws: &mut Workspace,
    registry: &quickthorn_core::Registry<Workspace>,
    keymap: &quickthorn_core::Keymap,
    text: &str,
) -> Result<FolderSearchWindow, CliError> {
    match query(
        ws,
        registry,
        keymap,
        Query::FolderSearch {
            query: FolderSearchArgs {
                text: text.into(),
                ..Default::default()
            },
        },
    )? {
        QueryResult::FolderSearch(window) => Ok(window),
        _ => Err(message("unexpected FolderSearch result")),
    }
}
fn summary(samples: &[Value], field: &str, budget: f64) -> Value {
    let mut values: Vec<f64> = samples.iter().filter_map(|s| s[field].as_f64()).collect();
    values.sort_by(f64::total_cmp);
    json!({"min_ms":values[0], "median_ms":values[(values.len()-1)/2], "target_ms":budget,
        "over_target_samples":values.iter().filter(|v| **v >= budget).count(), "measurement_only":true})
}

pub(super) fn run(entries: usize, favorites: usize, iterations: usize) -> Result<(), CliError> {
    check(
        (2..=100_000).contains(&entries),
        "--dynamic-targets --entries must be between 2 and 100000",
    )?;
    check(
        (1..=quickthorn_core::MAX_FAVORITES).contains(&favorites),
        "--favorites must be between 1 and 10000",
    )?;
    check(iterations > 0, "--iterations must be at least 1")?;
    if cfg!(debug_assertions) {
        eprintln!("note: this is a debug build; the numbers below are not budget-meaningful");
    }
    let setup = Instant::now();
    let temp = tempfile::Builder::new()
        .prefix("quickthorn-dynamic-bench-")
        .tempdir()?;
    let root = temp.path().to_owned();
    let listing = root.join("listing");
    // Keep exactly --entries direct children: replace two stress files with
    // folders, rather than adding a 100001st entry past the resolver's bound.
    quickthorn_testkit::materialize_stress_tree(&listing, entries - 2)?;
    let mut candidates = Vec::new();
    for name in ["candidate-a", "candidate-z"] {
        let path = listing.join(name);
        std::fs::create_dir(&path)?;
        std::fs::write(path.join("witness.txt"), name.as_bytes())?;
        let mtime = std::fs::metadata(&path)?
            .modified()?
            .duration_since(UNIX_EPOCH)
            .map_err(message)?
            .as_secs() as i64;
        let target =
            quickthorn_core::favorite_local_target(&VPath::from_os_path(&path).map_err(message)?);
        candidates.push(json!({"name":name,"mtime":mtime,"target":target}));
    }
    let actual = std::fs::read_dir(&listing)?.try_fold(0usize, |n, entry| entry.map(|_| n + 1))?;
    check(
        actual == entries,
        "native fixture entry count differs from requested size",
    )?;
    let winner = candidates
        .iter()
        .max_by_key(|c| (c["mtime"].as_i64(), c["name"].as_str()))
        .ok_or_else(|| message("missing candidate"))?;
    let expected: FavoriteTarget =
        serde_json::from_value(winner["target"].clone()).map_err(message)?;
    let expected_name = winner["name"]
        .as_str()
        .ok_or_else(|| message("missing winner name"))?
        .to_owned();
    let store = FavoriteStore::at(root.join("hotlist.toml"));
    let records: Vec<_> = (0..favorites)
        .map(|i| {
            let base = match i % 4 {
                0 => "{home}",
                1 => "{env:QUICKTHORN_DYNAMIC_BENCH_ROOT}",
                2 => "{repo}",
                _ => "{downloads}",
            };
            let tail = if i % 4 == 2 {
                "{newest:*}"
            } else {
                "{yyyy}/{{3F2504E0-4F89-11D3-9A0C-0305E82C3301}}"
            };
            FavoriteRecord::folder(
                format!("00000000-0000-4000-8000-{i:012x}"),
                format!("Dynamic {i:06}"),
                FavoriteTarget::Template {
                    template: format!("{base}/slot-{i:06}/{tail}"),
                },
            )
        })
        .collect();
    let snapshot: FavoriteSnapshot =
        serde_json::from_value(json!({"version":4,"revision":0,"favorite":records}))
            .map_err(message)?;
    let original = store.load().map_err(message)?;
    store
        .restore(&original.revision(), &snapshot)
        .map_err(message)?;
    let loaded = store.load().map_err(message)?;
    let unique: HashSet<_> = loaded
        .entries()
        .iter()
        .filter_map(|r| match &r.place {
            quickthorn_api::FavoritePlace::Folder(place) => match &place.target {
                FavoriteTarget::Template { template } => Some(template.as_str()),
                _ => None,
            },
            _ => None,
        })
        .collect();
    check(
        loaded.entries() == records && unique.len() == favorites,
        "authoritative store did not load every distinct dynamic record",
    )?;
    let witness = records
        .last()
        .ok_or_else(|| message("missing search witness"))?;
    let search_text = format!("slot-{:06}", favorites - 1);
    let witness_template = match &witness.place {
        quickthorn_api::FavoritePlace::Folder(p) => match &p.target {
            FavoriteTarget::Template { template } => template.clone(),
            _ => return Err(message("not dynamic")),
        },
        _ => return Err(message("not folder")),
    };
    let provider = Arc::new(Counted::new(&root));
    let mut mounts = MountTable::new();
    let vroot = VPath::from_os_path(&root).map_err(message)?;
    mounts.mount(vroot.clone(), provider.clone());
    std::fs::create_dir(root.join("empty"))?;
    let empty = VPath::from_os_path(&root.join("empty")).map_err(message)?;
    let mut ws = Workspace::new(mounts, empty.clone(), empty)?;
    for pane in [PaneSide::Left, PaneSide::Right] {
        wait_for_session_complete(ws.column(pane).active().file()?.session())?;
    }
    ws.attach_hotlist_store(store.clone())?;
    let inputs = Arc::new(Inputs::default());
    ws.set_env_lookup(inputs.clone());
    ws.set_known_folders(inputs.clone());
    ws.set_local_calendar(inputs.clone());
    let registry = quickthorn_core::build_registry()?;
    let keymap = quickthorn_core::default_keymap().map_err(message)?;
    provider.reset(Instant::now());
    let input_before = inputs.calls();
    // Positive controls use the same Core resolver, proving the input counters
    // are wired before asserting their subsequent zero deltas on warm queries.
    for (i, template) in [
        "{home}/{yyyy}",
        "{env:QUICKTHORN_DYNAMIC_BENCH_UNDEFINED}/x",
    ]
    .into_iter()
    .enumerate()
    {
        resolve(
            &mut ws,
            &registry,
            &keymap,
            DynamicResolveSource::Draft {
                target: FavoriteTarget::Template {
                    template: template.into(),
                },
            },
            "bench-input-control",
            i as u64 + 1,
        )?;
    }
    let positive = provider.work(&inputs, input_before);
    for field in ["env", "known", "calendar"] {
        check(
            positive[field].as_u64().is_some_and(|n| n > 0),
            "input counter positive control failed",
        )?;
    }
    let native_text = listing
        .to_str()
        .ok_or_else(|| message("fixture path is not UTF-8"))?
        .replace(std::path::MAIN_SEPARATOR, "/");
    let source = DynamicResolveSource::Draft {
        target: FavoriteTarget::Template {
            template: format!("{native_text}/{{newest:*}}"),
        },
    };
    let relative = VPath::parse("/listing").map_err(message)?;
    let timed_provider: Arc<dyn VfsProvider + Send + Sync> = provider.clone();
    let setup_ms = ms(setup.elapsed());
    let warm = Instant::now();
    let session = ListingSession::open(timed_provider.clone(), relative.clone())?;
    wait_for_session_complete(&session)?;
    drop(session);
    resolve(
        &mut ws,
        &registry,
        &keymap,
        source.clone(),
        "bench-newest",
        1,
    )?;
    folders(&mut ws, &registry, &keymap, "")?;
    folders(&mut ws, &registry, &keymap, &search_text)?;
    let warmup_ms = ms(warm.elapsed());
    let before_state = ws.session_snapshot();
    let before_store = std::fs::read(store.path())?;
    let mut samples = Vec::new();
    let mut witnesses = Value::Null;
    for i in 0..iterations {
        let input_before = inputs.calls();
        let start = Instant::now();
        provider.reset(start);
        let session = ListingSession::open(timed_provider.clone(), relative.clone())?;
        wait_for_session_complete(&session)?;
        let enumerate_ms = ms(start.elapsed());
        let enumerate_work = provider.work(&inputs, input_before);
        check(
            enumerate_work["entries"] == actual,
            "enumeration did not consume the full fixture",
        )?;
        drop(session);
        let start = Instant::now();
        provider.reset(start);
        let resolution = resolve(
            &mut ws,
            &registry,
            &keymap,
            source.clone(),
            "bench-newest",
            i as u64 + 2,
        )?;
        let resolve_ms = ms(start.elapsed());
        let resolve_work = provider.work(&inputs, input_before);
        let DynamicResolutionOutcome::Resolved { destination } = resolution
            .outcome
            .as_ref()
            .ok_or_else(|| message("resolution lacks outcome"))?
        else {
            return Err(message(format!(
                "resolution refused: {:?}",
                resolution.outcome
            )));
        };
        check(
            destination.target == expected
                && resolution
                    .facts
                    .newest
                    .as_ref()
                    .is_some_and(|f| f.examined == actual as u64),
            "resolver did not return the independently derived full-scan winner",
        )?;
        check(
            resolve_work["list"] == 1
                && resolve_work["metadata"] == 0
                && resolve_work["entries"] == actual,
            "resolver provider work was not one complete native stream",
        )?;
        check(
            std::fs::read(listing.join(&expected_name).join("witness.txt"))?
                == expected_name.as_bytes(),
            "winner witness missing",
        )?;
        let native_stream_ms = provider.native_ns.load(Ordering::Relaxed) as f64 / 1_000_000.0;
        let dispatch_to_list_ms =
            provider.first_list_ns.load(Ordering::Relaxed) as f64 / 1_000_000.0;
        provider.reset(Instant::now());
        let input_before = inputs.calls();
        let start = Instant::now();
        let open = folders(&mut ws, &registry, &keymap, "")?;
        let open_ms = ms(start.elapsed());
        let start = Instant::now();
        let search = folders(&mut ws, &registry, &keymap, &search_text)?;
        let search_ms = ms(start.elapsed());
        let picker_work = provider.work(&inputs, input_before);
        check(
            !open.rows.is_empty() && open.rows.len() <= FolderSearchArgs::default().len as usize,
            "picker open did not return a bounded real page",
        )?;
        // Loose matches of the other slots follow; the witness is the one
        // direct match, so it ranks first.
        check(
            search.rows.first().is_some_and(|row| {
                row.favorite_id.as_deref() == Some(&witness.id)
                    && row
                        .dynamic
                        .as_ref()
                        .is_some_and(|d| d.template == witness_template)
            }),
            "picker search lost its typed template/GUID witness",
        )?;
        for field in ["list", "metadata", "entries", "env", "known", "calendar"] {
            check(
                picker_work[field] == 0,
                &format!("cached picker performed {field} work: {picker_work}"),
            )?;
        }
        if i == 0 {
            witnesses = json!({"open":open,"search":search});
        }
        samples.push(json!({"index":i,"enumerate_ms":enumerate_ms,"resolve_ms":resolve_ms,"open_ms":open_ms,"search_ms":search_ms,
            "native_stream_ms":native_stream_ms,"dispatch_to_list_ms":dispatch_to_list_ms,
            "enumerate_work":enumerate_work,"resolve_work":resolve_work,"picker_work":picker_work,"resolution":resolution}));
    }
    check(
        ws.session_snapshot() == before_state && std::fs::read(store.path())? == before_store,
        "preview/search changed workspace or durable favorites",
    )?;
    let report = json!({"backend_only":true,"profile":if cfg!(debug_assertions){"debug"}else{"release"},"setup_ms":setup_ms,"warmup_ms":warmup_ms,"warmup_passes_per_metric":1,
        "fixture":{"root":root,"entries":actual,"folders":candidates.len(),"files":actual-candidates.len(),"candidates":candidates,"expected_target":expected,
        "favorite_count":loaded.entries().len(),"distinct_templates":unique.len(),"witness_id":witness.id,"witness_template":witness_template},
        "input_positive_control":positive,"picker_witnesses":witnesses,"samples":samples,
        "summary":{"enumerate":summary(&samples,"enumerate_ms",150.0),"newest_resolve":summary(&samples,"resolve_ms",150.0),"picker_open":summary(&samples,"open_ms",100.0),"picker_search":summary(&samples,"search_ms",50.0)}});
    // Preserve all measured results on the caller's stdout before removing data.
    println!(
        "dynamic-bench: {}",
        serde_json::to_string(&report).map_err(message)?
    );
    std::io::Write::flush(&mut std::io::stdout())?;
    drop(ws);
    drop(timed_provider);
    drop(provider);
    // tempfile owns this unique absolute root. Never delete a caller-selected path.
    check(
        root.is_absolute()
            && root
                .file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("quickthorn-dynamic-bench-")),
        "unexpected owned fixture root",
    )?;
    temp.close()?;
    eprintln!(
        "dynamic-bench-cleanup: {}",
        json!({"root":root,"removed":!root.exists()})
    );
    Ok(())
}
