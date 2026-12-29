//! Task 6.3: real shared import commands, durable store, and counted target I/O.
//! Timings are observations, never acceptance gates. No production code is changed.
use std::collections::{BTreeMap, HashSet};
use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use quickthorn_api::{
    Command, FavoritePlace, FavoritesImportPlace, FavoritesImportPreviewWindow,
    FavoritesImportState, FavoritesImportStatus, Query, QueryResult,
};
use quickthorn_core::{
    build_registry, default_keymap, favorite_local_target, handle_command, handle_query,
    ConnectionStore, FavoriteStore, Keymap, PaneSide, Registry, Workspace,
};
use quickthorn_testkit::{FakeVfs, OpKind};
use quickthorn_vfs::{MountTable, ProviderKind, VPath};
use serde_json::{json, Value};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn require(condition: bool, message: &str) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err(message.into())
    }
}

fn now_ms() -> Result<u128> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis())
}

fn provider_counts(vfs: &FakeVfs) -> BTreeMap<String, u64> {
    [
        OpKind::List,
        OpKind::Metadata,
        OpKind::MetadataNoFollow,
        OpKind::Read,
        OpKind::ReadBoundedNoFollow,
        OpKind::Write,
        OpKind::WriteChunk,
        OpKind::Mkdir,
        OpKind::Delete,
        OpKind::StashUndoBackup,
        OpKind::DiscardUndoBackup,
        OpKind::RestoreBackupAfterStash,
        OpKind::RestoreBackupAfterPublish,
        OpKind::Rename,
        OpKind::NoReplacePublish,
    ]
    .into_iter()
    .map(|op| (op.to_string(), vfs.call_count(op)))
    .collect()
}

fn attempts(ws: &Workspace) -> Value {
    let attempts = ws.connection_attempts();
    json!({
        "generation": attempts.generation(), "pending": attempts.pending_count(),
        "retained": attempts.retained_count(), "evicted": attempts.evicted_terminal_count(),
    })
}

fn command(
    ws: &mut Workspace,
    registry: &Registry<Workspace>,
    cmd: Command,
) -> Result<QueryResult> {
    let response = handle_command(ws, registry, cmd)
        .map_err(|error| format!("Shared command failed: {error:?}"))?
        .ok_or("Missing command receipt")?;
    // Include typed response serialization, but no terminal/transport I/O.
    std::hint::black_box(serde_json::to_vec(&response)?);
    Ok(response)
}

fn page(
    ws: &mut Workspace,
    registry: &Registry<Workspace>,
    keymap: &Keymap,
    preview: &str,
    offset: usize,
) -> Result<FavoritesImportPreviewWindow> {
    let response = handle_query(
        Some(ws),
        registry,
        keymap,
        Query::FavoritesImportPreview {
            preview: preview.into(),
            offset: offset as u64,
            len: 200,
            status: None,
        },
    )
    .map_err(|error| format!("Shared query failed: {error:?}"))?;
    std::hint::black_box(serde_json::to_vec(&response)?);
    match response {
        QueryResult::FavoritesImportPreview(window) => Ok(*window),
        _ => Err("Wrong preview query response".into()),
    }
}

fn sample(
    root: &Path,
    index: usize,
    registry: &Registry<Workspace>,
    keymap: &Keymap,
) -> Result<Value> {
    let fixture = root.join(format!("sample{index:02}"));
    std::fs::create_dir(&fixture)?;
    let source = fixture.join("wincmd.ini");
    let store = FavoriteStore::at(fixture.join("favorites.toml"));
    let connections = fixture.join("connections.toml");
    // The expected row count, order, labels and targets come from this generator.
    // These folders are never created, listed, queried for metadata, or opened.
    let expected: Vec<_> = (1..=10_000)
        .map(|number| {
            let label = format!("Measured folder {number:05}");
            let target = fixture
                .join("uncreated-targets")
                .join(format!("{number:05}"));
            (label, target)
        })
        .collect();
    let mut text = String::from("[DirMenu]\n");
    for (index, (label, target)) in expected.iter().enumerate() {
        let number = index + 1;
        text.push_str(&format!(
            "menu{number}={label}\ncmd{number}=cd {}\n",
            target.display()
        ));
    }
    std::fs::write(&source, &text)?;
    let source_hash = blake3::hash(text.as_bytes()).to_hex().to_string();
    let vfs = Arc::new(FakeVfs::builder().build().with_kind(ProviderKind::Local));
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let mut ws = Workspace::new(mounts, VPath::root(), VPath::root())?;
    // Exclude and settle workspace startup listings before taking the baseline.
    let deadline = Instant::now() + Duration::from_secs(120);
    for side in [PaneSide::Left, PaneSide::Right] {
        while !ws.column(side).active().file()?.session().is_complete() {
            require(
                Instant::now() < deadline,
                "Startup enumeration did not settle",
            )?;
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    ws.attach_hotlist_store(store.clone())?;
    ws.set_connection_store(ConnectionStore::at(&connections));
    let baseline = provider_counts(&vfs);
    let attempt_baseline = attempts(&ws);
    require(
        attempt_baseline == json!({"generation":0,"pending":0,"retained":0,"evicted":0}),
        "Unexpected initial connection attempt",
    )?;
    let before = store.load()?;
    require(
        before.entries().is_empty() && before.groups().is_empty(),
        "Store must start empty",
    )?;
    require(!store.path().exists(), "Unexpected initial durable store")?;
    let preview_command = Command::Execute {
        binding_chord: None,
        id: "hotlist.import.preview".into(),
        args: json!({"source":"total_commander","path":source}),
    };

    let measured_at = now_ms()?;
    let start = Instant::now();
    let QueryResult::FavoritesImportStarted(started) = command(&mut ws, registry, preview_command)?
    else {
        return Err("Wrong preview command receipt".into());
    };
    let mut polls = 0;
    let ready = loop {
        polls += 1;
        let window = page(&mut ws, registry, keymap, &started.preview, 0)?;
        if window.state != FavoritesImportState::Pending {
            break window;
        }
        require(
            start.elapsed() < Duration::from_secs(120),
            "Preview worker did not settle",
        )?;
        std::thread::sleep(Duration::from_millis(1));
    };
    let preview_ms = start.elapsed().as_secs_f64() * 1000.0;
    let after_preview = provider_counts(&vfs);
    let attempts_after_preview = attempts(&ws);
    require(
        ready.state == FavoritesImportState::Ready,
        &format!("Preview failed: {:?}", ready.error),
    )?;
    require(
        ready.total == expected.len() as u64 && !ready.limits_exceeded,
        "Wrong preview total or limit status",
    )?;
    require(
        ready.counts.get(&FavoritesImportStatus::New) == Some(&(expected.len() as u64)),
        "Every generated row must be new",
    )?;
    require(
        ready.digest.as_deref() == Some(source_hash.as_str()),
        "Wrong source digest",
    )?;
    require(
        ready.store_revision.as_deref() == Some(before.revision().as_str()),
        "Preview revision differs",
    )?;
    require(
        !store.path().exists() && !connections.exists(),
        "Preview wrote a store",
    )?;
    require(
        after_preview == baseline && attempts_after_preview == attempt_baseline,
        "Preview performed target I/O or admitted a connection attempt",
    )?;

    let paging = Instant::now();
    let mut seen = 0;
    let mut candidate_ids = HashSet::new();
    while seen < expected.len() {
        let window = page(&mut ws, registry, keymap, &started.preview, seen)?;
        require(!window.candidates.is_empty(), "Missing preview rows")?;
        for row in window.candidates {
            let (label, native) = expected.get(seen).ok_or("Too many preview rows")?;
            let target = favorite_local_target(&VPath::from_os_path(native)?);
            require(
                row.id == format!("menu{}", seen + 1) && candidate_ids.insert(row.id),
                "Wrong/duplicate source candidate identity",
            )?;
            require(
                row.label == *label
                    && row.status == FavoritesImportStatus::New
                    && row.selectable
                    && row.selected,
                "Generated row lost its label or selection",
            )?;
            require(
                row.place
                    == Some(FavoritesImportPlace::Folder {
                        target: target.clone().into(),
                    }),
                "Wrong preview folder target",
            )?;
            seen += 1;
        }
    }
    let page_all_ms = paging.elapsed().as_secs_f64() * 1000.0;
    let apply_command = Command::Execute {
        binding_chord: None,
        id: "hotlist.import.apply".into(),
        args: json!({"preview":started.preview,"expected_revision":before.revision(),"select_all":true}),
    };
    let start = Instant::now();
    let QueryResult::FavoritesImportApplied(applied) = command(&mut ws, registry, apply_command)?
    else {
        return Err("Wrong apply command receipt".into());
    };
    let apply_ms = start.elapsed().as_secs_f64() * 1000.0;
    let after_apply = provider_counts(&vfs);
    let attempts_after_apply = attempts(&ws);
    require(
        after_apply == baseline && attempts_after_apply == attempt_baseline,
        "Apply performed target I/O or admitted a connection attempt",
    )?;

    // Untimed verification reopens and validates the actual published file.
    let durable = FavoriteStore::at(store.path()).load()?;
    require(
        durable.entries().len() == expected.len() && durable.groups().is_empty(),
        "Wrong durable append size",
    )?;
    require(
        applied.favorite_ids.len() == expected.len() && applied.group_ids.is_empty(),
        "Wrong receipt size",
    )?;
    require(
        applied.revision == durable.revision() && applied.undo_token.is_some(),
        "Missing committed revision/Undo",
    )?;
    let mut ids = HashSet::new();
    for ((row, (label, native)), id) in durable
        .entries()
        .iter()
        .zip(&expected)
        .zip(&applied.favorite_ids)
    {
        let target = favorite_local_target(&VPath::from_os_path(native)?);
        require(
            row.name == *label && row.place == FavoritePlace::Folder(target.into()),
            "Durable row content/order differs from fixture",
        )?;
        require(
            row.id == *id && !id.is_empty() && ids.insert(id),
            "Receipt and durable IDs/order differ",
        )?;
    }
    let live = ws.hotlist_window(0, 200, None)?;
    require(
        live.total == expected.len() as u64 && live.revision == applied.revision,
        "Live publication did not receive the committed collection",
    )?;
    let bytes = std::fs::read(store.path())?;
    Ok(json!({
        "index":index, "sampleKind":if index == 0 { "first import in this process" } else { "repeated import in same process, fresh workspace/source/store" },
        "measuredAtUnixMs":measured_at, "previewMs":preview_ms, "applyMs":apply_ms,
        "pageAllVerificationMs":page_all_ms, "previewGoalMs":500, "applyGoalMs":1000,
        "previewGoalMet":preview_ms <= 500.0, "applyGoalMet":apply_ms <= 1000.0,
        "pollQueriesIncludingReady":polls, "inputRows":expected.len(), "sourceBytes":text.len(),
        "sourceBlake3":source_hash, "previewTotal":ready.total, "previewCounts":ready.counts,
        "allPreviewRowsSelectedNewAndInSourceOrder":true,
        "durableRows":durable.entries().len(), "durableBytes":bytes.len(),
        "durableBlake3":blake3::hash(&bytes).to_hex().to_string(),
        "durableContentsAndReceiptIdsVerifiedInFixtureOrder":true,
        "receipt": { "preview":applied.preview, "revision":applied.revision,
            "favoriteIdsCount":applied.favorite_ids.len(), "favoriteIdsBlake3":blake3::hash(&serde_json::to_vec(&applied.favorite_ids)?).to_hex().to_string(),
            "firstId":applied.favorite_ids.first(), "lastId":applied.favorite_ids.last(),
            "groupIds":applied.group_ids, "undoAvailable":applied.undo_token.is_some() },
        "liveTotal":live.total, "providerBefore":baseline, "providerAfterPreview":after_preview,
        "providerAfterApply":after_apply, "connectionAttemptsBefore":attempt_baseline,
        "connectionAttemptsAfterPreview":attempts_after_preview, "connectionAttemptsAfterApply":attempts_after_apply,
        "checks":"all require() outcome checks passed; timing-goal booleans never determine exit status"
    }))
}

fn main() -> Result<()> {
    require(
        cfg!(windows),
        "Run the task 6.3 measurement natively on Windows",
    )?;
    require(!cfg!(debug_assertions), "Use the native release profile")?;
    let out_arg = std::env::args_os()
        .nth(1)
        .ok_or("Pass a new output directory")?;
    let out = Path::new(&out_arg);
    require(!out.exists(), "Refuse to overwrite earlier evidence")?;
    std::fs::create_dir_all(out)?;
    let mut journal = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(out.join("raw.jsonl"))?;
    let root = tempfile::tempdir()?;
    let registry = build_registry()?;
    let keymap = default_keymap()?;
    let started = now_ms()?;
    for index in 0..7 {
        let row = sample(root.path(), index, &registry, &keymap)?;
        writeln!(journal, "{row}")?;
        journal.flush()?;
        println!(
            "sample {index}: preview={}ms apply={}ms rows={} zero-target-io=verified",
            row["previewMs"], row["applyMs"], row["durableRows"]
        );
    }
    let result = json!({
        "startedAtUnixMs":started, "finishedAtUnixMs":now_ms()?, "samples":7,
        "profile":"native Windows Cargo release (debug_assertions=false)",
        "timer":"std::time::Instant; request JSON Value constructed before timer; shared Command dispatch through serialized response",
        "previewBoundary":"hotlist.import.preview dispatch, worker scheduling/read/parse/classify/store-size validation, 1ms polling sleeps and Queries through serialization of first Ready window (200 rows); excludes subsequent full paging verification",
        "applyBoundary":"hotlist.import.apply dispatch, prepare/perform/finish: selection, locked store reload, complete append/validation/TOML serialization, temporary write and sync_all, rename, live publication and Undo, receipt JSON serialization",
        "excluded":"Cargo compilation; OS process startup; registry/keymap/workspace construction and settled pane listings; fixture/source creation; request construction; terminal/file transport; untimed durable reload/content checks and evidence writes",
        "targetIoMethod":"all 15 FakeVfs operation counters unchanged after settled startup; connection-attempt generation/pending/retained/evicted remain zero; all inputs are local folder targets; no OS-wide socket/syscall tracing",
        "cache":"No cache flush or cold-cache claim. Sources created immediately before each sample; OS/device caches uncontrolled and likely warm. Each sample uses fresh workspace/source/store; first sample identified separately; later samples share one process.",
        "durabilityScope":"Existing production file.sync_all plus rename included. No additional parent-directory sync or power-loss durability experiment.",
        "goalsAreNonGates":true, "productionBehaviorChanged":false
    });
    std::fs::write(
        out.join("method.json"),
        serde_json::to_string_pretty(&result)? + "\n",
    )?;
    Ok(())
}
