//! F6 investigation probe (kept, `#[ignore]`d): why the Windows large-file
//! copy-tree ratio (robocopy s / queue s) sits just below 0.95.
//!
//! Manual measurements, each printing markdown table rows (Windows only):
//!
//! - `large_file_methods` — per size group (the soak's two-file large subset,
//!   and N files of 4/16/64/256 MiB), robocopy (as the soak spawns it, and
//!   `/J`) against raw `CopyFileExW` to the final name (no progress routine,
//!   with one, `COPY_FILE_NO_BUFFERING`), `quickthorn_platform::native_copy` into a
//!   long `.quickthorn-staging.*` name / an 8.3 name + no-replace rename,
//!   `LocalProvider::fast_copy`, the engine (journal + mounted provider
//!   identity, production shape), and optionally the `quickthorn-cli copy` binary.
//!   Variant order rotates every repeat; medians, spread and the ratio
//!   robocopy/variant are printed.
//! - `gate_schedule` — the soak's QN,NQ,NQ,QN schedule on the soak subset,
//!   repeated, with Q = the in-process engine (or `quickthorn-cli copy` when
//!   `PROBE_QUICKTHORN_CLI` is set and `PROBE_GATE_Q=cli`), N = robocopy: the three
//!   gate ratios per repeat and their spread.
//! - `publish_cost` — one large file: `CopyFileExW` to final vs staging and
//!   each publish flavour (MoveFileExW now / after 1 s / 5 s, split open +
//!   rename-by-handle + close, hard link, cold-file rename, read+write loop
//!   renamed by handle before close). No dirty backlog: renames are ~1 ms.
//! - `publish_after_backlog` — the soak subset's two files back to back: the
//!   second file's metadata ops (rename, hard link, unlink, set mtime) stall
//!   ~100–220 ms once ~1 GiB is dirty; unrelated small files do not.
//! - `callback_rename` — renaming the destination handle inside the copy's
//!   last progress callback (moves, does not remove, the stall).
//! - `copy_tail` — per file: copy time, `CopyFileExW`'s post-data tail, the
//!   publish rename (by path), and a
//!   robocopy-style set-mtime.
//! - `rename_flavours` — MoveFileExW vs open DELETE + FileRenameInfo + close
//!   (split), FileRenameInfoEx POSIX, rename with the handle closed on a
//!   detached thread, and robocopy's shape (final + set mtime).
//!
//! Run (from the repo root, release):
//! `CARGO_PROFILE_RELEASE_DEBUG=line-tables-only cargo test --release -p quickthorn-ops --test large_file_probe -- --ignored --nocapture --test-threads=1`
//!
//! Knobs: `PROBE_ROOT` (default `S:\quickthorn-f6-probe`; removed before and after),
//! `PROBE_REPS` (default 5), `PROBE_GROUPS` (default `subset,4,16,64,256`),
//! `PROBE_GROUP_BYTES` (bytes per synthetic size group, default 512 MiB),
//! `PROBE_VARIANTS` (comma list to restrict), `PROBE_QUICKTHORN_CLI` (path to a
//! release `quickthorn-cli.exe`; adds `quickthorn_cli` / `quickthorn_cli_noop` variants),
//! `PROBE_SETTLE_MS` (sleep between rows, default 0), `PROBE_SYNC_DST` (set:
//! flush every destination file before it is deleted, outside the timing).
#![cfg(windows)]
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::print_stderr,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::too_many_lines
)]

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use quickthorn_ops::{ConflictPolicy, Engine, JobEvent, JobRequest, JobSpec, JobState, Journal};
use quickthorn_vfs::{
    FastCopyOptions, LocalProvider, MountTable, MountedProvider, StagingTag, VPath, VfsProvider,
};

const MIB: u64 = 1024 * 1024;
/// The soak smoke forest's two large files (seed 1_010_101, 384–640 MiB,
/// every 50_000th leaf), recomputed from `materialize_stress_forest`.
const SOAK_SUBSET: [u64; 2] = [525_083_125, 634_156_445];

type Provider = Arc<dyn VfsProvider + Send + Sync>;

// ---------------------------------------------------------------- FFI ---

const COPY_FILE_FAIL_IF_EXISTS: u32 = 0x0000_0001;
const COPY_FILE_NO_BUFFERING: u32 = 0x0000_1000;

type ProgressRoutine = unsafe extern "system" fn(
    i64,
    i64,
    i64,
    i64,
    u32,
    u32,
    *mut c_void,
    *mut c_void,
    *const c_void,
) -> u32;

#[link(name = "kernel32")]
extern "system" {
    fn CopyFileExW(
        existing: *const u16,
        new: *const u16,
        progress: Option<ProgressRoutine>,
        data: *const c_void,
        cancel: *mut i32,
        flags: u32,
    ) -> i32;
    fn GetDiskFreeSpaceExW(
        dir: *const u16,
        avail: *mut u64,
        total: *mut u64,
        free: *mut u64,
    ) -> i32;
}

fn wide(p: &Path) -> Vec<u16> {
    p.as_os_str().encode_wide().chain(Some(0)).collect()
}

unsafe extern "system" fn count_routine(
    _total: i64,
    _done: i64,
    _stream_size: i64,
    _stream_done: i64,
    _stream: u32,
    _reason: u32,
    _src: *mut c_void,
    _dst: *mut c_void,
    data: *const c_void,
) -> u32 {
    // SAFETY: `data` is the `AtomicU64` passed by `cfx`, alive for the call.
    let calls = unsafe { &*data.cast::<AtomicU64>() };
    calls.fetch_add(1, Ordering::Relaxed);
    0 // PROGRESS_CONTINUE
}

/// `CopyFileExW(src, dst, routine?, flags)`; returns progress-routine calls.
fn cfx(src: &Path, dst: &Path, flags: u32, with_routine: bool) -> u64 {
    let (s, d) = (wide(src), wide(dst));
    let calls = AtomicU64::new(0);
    // SAFETY: live NUL-terminated buffers; `calls` outlives the call.
    let ok = unsafe {
        CopyFileExW(
            s.as_ptr(),
            d.as_ptr(),
            if with_routine {
                Some(count_routine)
            } else {
                None
            },
            std::ptr::from_ref(&calls).cast::<c_void>(),
            std::ptr::null_mut(),
            flags,
        )
    };
    assert!(
        ok != 0,
        "CopyFileExW {} -> {}: {}",
        src.display(),
        dst.display(),
        std::io::Error::last_os_error()
    );
    calls.into_inner()
}

fn free_gb(root: &Path) -> f64 {
    let drive = PathBuf::from(format!("{}\\", &root.display().to_string()[..2]));
    let mut avail = 0u64;
    let (mut total, mut free) = (0u64, 0u64);
    // SAFETY: valid NUL-terminated path, valid out pointers.
    let ok =
        unsafe { GetDiskFreeSpaceExW(wide(&drive).as_ptr(), &mut avail, &mut total, &mut free) };
    assert!(ok != 0);
    avail as f64 / 1e9
}

// ------------------------------------------------------------ helpers ---

fn env_usize(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .map(|v| v.parse().expect("positive integer"))
        .unwrap_or(default)
}

fn probe_root() -> PathBuf {
    std::env::var("PROBE_ROOT")
        .map_or_else(|_| PathBuf::from("S:\\quickthorn-f6-probe"), PathBuf::from)
}

struct Cleanup(PathBuf);
impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn fresh_root() -> Cleanup {
    let root = probe_root();
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let gb = free_gb(&root);
    assert!(
        gb >= 15.0,
        "only {gb:.1} GB free on the probe volume; refusing"
    );
    Cleanup(root)
}

/// `materialize_stress_forest`'s content: a 64 KiB pattern repeated.
fn write_patterned_file(path: &Path, size: u64, seed: u64) {
    use std::io::Write;
    let mut f = std::fs::File::create(path).unwrap();
    let buf: Vec<u8> = (0..64 * 1024u64)
        .map(|i| seed.wrapping_add(i) as u8)
        .collect();
    let mut left = size;
    while left > 0 {
        let n = left.min(buf.len() as u64) as usize;
        f.write_all(&buf[..n]).unwrap();
        left -= n as u64;
    }
    // Push the fixture to disk now so its writeback does not land in a row.
    f.sync_all().unwrap();
}

/// One source tree `root/src/<name>` holding `sizes` files, two directory
/// levels deep like the soak subset. Returns relative file paths.
fn seed_group(root: &Path, name: &str, sizes: &[u64]) -> Vec<PathBuf> {
    let mut rels = Vec::new();
    for (i, &size) in sizes.iter().enumerate() {
        let rel = PathBuf::from(format!("d{}", i % 2))
            .join(format!("e{}", i % 2))
            .join(format!("stress_file_{i:06}.dat"));
        let path = root.join("src").join(name).join(&rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        write_patterned_file(&path, size, i as u64);
        rels.push(rel);
    }
    rels
}

fn mounted(inner: Provider) -> Provider {
    let mut table = MountTable::new();
    table.mount(VPath::parse("/").unwrap(), inner);
    Arc::new(MountedProvider::new(table))
}

fn stats(v: &[f64]) -> (f64, f64, f64, f64) {
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    let mean = s.iter().sum::<f64>() / s.len() as f64;
    let var = s.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (s.len().max(2) - 1) as f64;
    (s[s.len() / 2], s[0], s[s.len() - 1], var.sqrt() / mean)
}

// ------------------------------------------------------------ variants ---

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum V {
    Robocopy,
    RobocopyJ,
    RobocopyNoop,
    CfxFinal,
    CfxFinalCb,
    CfxNoBuf,
    StageRename,
    Stage83Rename,
    StageOnly,
    Provider,
    Engine,
    QuickthornCli,
    QuickthornCliNoop,
}

impl V {
    fn name(self) -> &'static str {
        match self {
            V::Robocopy => "robocopy",
            V::RobocopyJ => "robocopy_j",
            V::RobocopyNoop => "robocopy_noop",
            V::CfxFinal => "cfx_final",
            V::CfxFinalCb => "cfx_final_cb",
            V::CfxNoBuf => "cfx_nobuf",
            V::StageRename => "stage_rename",
            V::Stage83Rename => "stage83_rename",
            V::StageOnly => "stage_only",
            V::Provider => "provider",
            V::Engine => "engine",
            V::QuickthornCli => "quickthorn_cli",
            V::QuickthornCliNoop => "quickthorn_cli_noop",
        }
    }
}

struct Ctx<'a> {
    root: &'a Path,
    group: &'a str,
    rels: &'a [PathBuf],
    quickthorn_cli: Option<PathBuf>,
}

/// What one row measured besides wall time.
#[derive(Default, Clone, Copy)]
struct Extra {
    /// Progress-routine / `on_segment` calls, or engine events.
    calls: u64,
    /// Engine: submit → terminal (s). Provider: time inside `on_segment`.
    inner: f64,
}

fn robocopy(src: &Path, dst: &Path, j: bool) -> Duration {
    let mut cmd = std::process::Command::new("robocopy");
    cmd.arg(src)
        .arg(dst)
        .args(["/E", "/NFL", "/NDL", "/NJH", "/NJS", "/NP"]);
    if j {
        cmd.arg("/J");
    }
    let t = Instant::now();
    let status = cmd.status().unwrap();
    let e = t.elapsed();
    assert!(
        status.code().is_some_and(|c| (0..8).contains(&c)),
        "{status}"
    );
    e
}

fn quickthorn_cli(exe: &Path, src: &Path, dst_parent: &Path) -> Duration {
    let t = Instant::now();
    let out = std::process::Command::new(exe)
        .arg("copy")
        .arg(src)
        .arg(dst_parent)
        .output()
        .unwrap();
    let e = t.elapsed();
    assert!(out.status.success(), "{out:?}");
    e
}

/// Run one variant into the (fresh, existing) directory `root/dst`; the copy
/// lands at `root/dst/<group>/…`.
fn run(v: V, cx: &Ctx<'_>) -> (Duration, Extra) {
    let src_group = cx.root.join("src").join(cx.group);
    let dst_parent = cx.root.join("dst");
    let dst_group = dst_parent.join(cx.group);
    let vroot = PathBuf::from(format!("\\\\?\\{}", cx.root.display()));
    let mut extra = Extra::default();
    let per_file = |f: &mut dyn FnMut(&Path, &Path, &Path, usize)| {
        for (i, rel) in cx.rels.iter().enumerate() {
            let src = vroot.join("src").join(cx.group).join(rel);
            let dst = vroot.join("dst").join(cx.group).join(rel);
            let parent = dst.parent().unwrap().to_path_buf();
            std::fs::create_dir_all(&parent).unwrap();
            f(&src, &dst, &parent, i);
        }
    };
    let t = Instant::now();
    match v {
        V::Robocopy | V::RobocopyJ => {
            let e = robocopy(&src_group, &dst_group, v == V::RobocopyJ);
            return (e, extra);
        }
        V::RobocopyNoop => {
            let empty = cx.root.join("empty");
            std::fs::create_dir_all(&empty).unwrap();
            let e = robocopy(&empty, &dst_parent.join("empty"), false);
            return (e, extra);
        }
        V::QuickthornCli => {
            let e = quickthorn_cli(cx.quickthorn_cli.as_ref().unwrap(), &src_group, &dst_parent);
            return (e, extra);
        }
        V::QuickthornCliNoop => {
            let empty = cx.root.join("empty");
            std::fs::create_dir_all(&empty).unwrap();
            let e = quickthorn_cli(cx.quickthorn_cli.as_ref().unwrap(), &empty, &dst_parent);
            return (e, extra);
        }
        V::CfxFinal | V::CfxFinalCb | V::CfxNoBuf => {
            let (flags, cb) = match v {
                V::CfxFinal => (COPY_FILE_FAIL_IF_EXISTS, false),
                V::CfxFinalCb => (COPY_FILE_FAIL_IF_EXISTS, true),
                _ => (COPY_FILE_FAIL_IF_EXISTS | COPY_FILE_NO_BUFFERING, false),
            };
            per_file(&mut |s, d, _, _| extra.calls += cfx(s, d, flags, cb));
        }
        V::StageRename | V::Stage83Rename | V::StageOnly => {
            let mut renames = Duration::ZERO;
            let mut pending = Vec::new();
            per_file(&mut |s, d, parent, i| {
                let staging = if v == V::Stage83Rename {
                    parent.join(format!("s{i:07}.stg"))
                } else {
                    parent.join(format!(
                        ".quickthorn-staging.t-j1-i{i}.{}.{i}",
                        std::process::id()
                    ))
                };
                quickthorn_platform::native_copy::copy_file(s, &staging, &mut |_| {
                    extra.calls += 1;
                    true
                })
                .unwrap();
                if v == V::StageOnly {
                    pending.push((staging, d.to_path_buf()));
                } else {
                    let r = Instant::now();
                    quickthorn_platform::rename_no_replace(&staging, d).unwrap();
                    renames += r.elapsed();
                    if std::env::var_os("PROBE_TRACE").is_some() {
                        eprintln!(
                            "    trace {} file {i}: rename {:.1} ms",
                            v.name(),
                            ms(r.elapsed())
                        );
                    }
                }
            });
            extra.inner = renames.as_secs_f64();
            if v == V::StageOnly {
                // Copy-only timing: publish outside the timed window.
                let e = t.elapsed();
                for (staging, d) in pending {
                    quickthorn_platform::rename_no_replace(&staging, &d).unwrap();
                }
                return (e, extra);
            }
        }
        V::Provider => {
            let provider = LocalProvider::new(cx.root.to_path_buf());
            let mut in_cb = Duration::ZERO;
            for (i, rel) in cx.rels.iter().enumerate() {
                let rel_s = rel.display().to_string().replace('\\', "/");
                std::fs::create_dir_all(dst_group.join(rel).parent().unwrap()).unwrap();
                provider
                    .fast_copy(
                        &VPath::parse(&format!("/src/{}/{rel_s}", cx.group)).unwrap(),
                        &VPath::parse(&format!("/dst/{}/{rel_s}", cx.group)).unwrap(),
                        FastCopyOptions {
                            staging_tag: Some(StagingTag::new(format!("j1-i{i}")).unwrap()),
                            require_proof: false,
                            no_replace: true,
                            direct_new_file: false,
                            source_stays: false,
                        },
                        &mut |_| {
                            let c = Instant::now();
                            extra.calls += 1;
                            in_cb += c.elapsed();
                            true
                        },
                    )
                    .unwrap();
            }
            extra.inner = in_cb.as_secs_f64();
        }
        V::Engine => {
            let e = run_engine(cx.root, cx.group);
            extra = e.1;
            return (e.0, extra);
        }
    }
    (t.elapsed(), extra)
}

/// Production shape: journal in a fresh `%TEMP%` dir (the CLI's ephemeral
/// queue), mounted `LocalProvider` + identity, a channel sink drained by a
/// thread. Timed from `Journal::open` to the engine being dropped.
fn run_engine(root: &Path, group: &str) -> (Duration, Extra) {
    let qdir = tempfile::tempdir().unwrap();
    let t = Instant::now();
    let provider = mounted(Arc::new(LocalProvider::new(root.to_path_buf())));
    let (tx, rx) = std::sync::mpsc::channel::<JobEvent>();
    let drain = std::thread::spawn(move || {
        let mut n = 0u64;
        while rx.recv().is_ok() {
            n += 1;
        }
        n
    });
    let tx = Mutex::new(tx);
    let sink: Box<dyn Fn(JobEvent) + Send + Sync> = Box::new(move |e| {
        let _ = tx.lock().unwrap().send(e);
    });
    let journal = Journal::open(qdir.path().join("queue.jsonl")).unwrap();
    let id = provider.stable_undo_identity().expect("identity");
    let engine = Engine::open_with_provider_identity(
        provider,
        quickthorn_ops::ProviderIdentity::new(id),
        journal,
        sink,
    )
    .unwrap();
    let s = Instant::now();
    let job = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![VPath::parse(&format!("/src/{group}")).unwrap()],
                destination: VPath::parse("/dst").unwrap(),
            },
            ConflictPolicy::Fail,
        ))
        .unwrap();
    let state = engine.wait(job).unwrap();
    let inner = s.elapsed().as_secs_f64();
    assert_eq!(state, JobState::Completed, "{:?}", engine.job(job));
    drop(engine);
    let e = t.elapsed();
    let calls = drain.join().unwrap();
    (e, Extra { calls, inner })
}

fn reset_dst(root: &Path) {
    let dst = root.join("dst");
    if std::env::var_os("PROBE_SYNC_DST").is_some() && dst.exists() {
        sync_tree(&dst);
    }
    match std::fs::remove_dir_all(&dst) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => panic!("reset {}: {e}", dst.display()),
    }
    std::fs::create_dir_all(&dst).unwrap();
    let ms = env_usize("PROBE_SETTLE_MS", 0);
    if ms > 0 {
        std::thread::sleep(Duration::from_millis(ms as u64));
    }
}

fn sync_tree(dir: &Path) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let p = entry.unwrap().path();
        if p.is_dir() {
            sync_tree(&p);
        } else if let Ok(f) = std::fs::OpenOptions::new().write(true).open(&p) {
            let _ = f.sync_all();
        }
    }
}

fn check_copied(root: &Path, group: &str, rels: &[PathBuf]) {
    for rel in rels {
        let s = std::fs::metadata(root.join("src").join(group).join(rel))
            .unwrap()
            .len();
        let d = std::fs::metadata(root.join("dst").join(group).join(rel))
            .unwrap_or_else(|e| panic!("{group}/{}: {e}", rel.display()))
            .len();
        assert_eq!(s, d);
    }
}

fn groups() -> Vec<(String, Vec<u64>)> {
    let per = env_usize("PROBE_GROUP_BYTES", 512 * MIB as usize) as u64;
    std::env::var("PROBE_GROUPS")
        .unwrap_or_else(|_| "subset,4,16,64,256".to_owned())
        .split(',')
        .map(|g| {
            if g == "subset" {
                ("subset".to_owned(), SOAK_SUBSET.to_vec())
            } else {
                let mib: u64 = g.parse().unwrap();
                let n = (per / (mib * MIB)).max(1);
                (format!("{mib}MiB"), vec![mib * MIB; n as usize])
            }
        })
        .collect()
}

fn variants(quickthorn_cli: bool) -> Vec<V> {
    let mut all = vec![
        V::Robocopy,
        V::RobocopyJ,
        V::CfxFinal,
        V::CfxFinalCb,
        V::CfxNoBuf,
        V::StageRename,
        V::Stage83Rename,
        V::StageOnly,
        V::Provider,
        V::Engine,
        V::RobocopyNoop,
    ];
    if quickthorn_cli {
        all.push(V::QuickthornCli);
        all.push(V::QuickthornCliNoop);
    }
    if let Ok(only) = std::env::var("PROBE_VARIANTS") {
        let want: Vec<&str> = only.split(',').collect();
        all.retain(|v| want.contains(&v.name()) || *v == V::Robocopy);
    }
    all
}

#[test]
#[ignore = "manual measurement"]
fn large_file_methods() {
    let guard = fresh_root();
    let root = guard.0.clone();
    let reps = env_usize("PROBE_REPS", 5);
    let quickthorn_cli = std::env::var_os("PROBE_QUICKTHORN_CLI").map(PathBuf::from);
    let vs = variants(quickthorn_cli.is_some());
    eprintln!(
        "\n## large_file_methods (reps {reps}, rotating order, free {:.1} GB)\n",
        free_gb(&root)
    );
    for (group, sizes) in groups() {
        let total: u64 = sizes.iter().sum();
        let rels = seed_group(&root, &group, &sizes);
        let cx = Ctx {
            root: &root,
            group: &group,
            rels: &rels,
            quickthorn_cli: quickthorn_cli.clone(),
        };
        // Warm-up: one untimed pass of every variant (source into cache).
        let mut times: Vec<Vec<f64>> = vec![Vec::new(); vs.len()];
        let mut extras: Vec<Extra> = vec![Extra::default(); vs.len()];
        let mut inner: Vec<Vec<f64>> = vec![Vec::new(); vs.len()];
        for rep in 0..=reps {
            for k in 0..vs.len() {
                let idx = (k + rep) % vs.len();
                reset_dst(&root);
                let (e, x) = run(vs[idx], &cx);
                if !matches!(vs[idx], V::RobocopyNoop | V::QuickthornCliNoop) {
                    check_copied(&root, &group, &rels);
                }
                if rep > 0 {
                    times[idx].push(e.as_secs_f64());
                    inner[idx].push(x.inner);
                    extras[idx] = x;
                }
            }
        }
        reset_dst(&root);
        let robo = stats(&times[0]).0;
        eprintln!(
            "### {group}: {} file(s), {:.1} MiB\n\n| variant | median s | min | max | CV | MiB/s | robocopy/variant | calls | inner median s |\n|---|---|---|---|---|---|---|---|---|",
            sizes.len(),
            total as f64 / MIB as f64
        );
        for (i, v) in vs.iter().enumerate() {
            let (med, min, max, cv) = stats(&times[i]);
            eprintln!(
                "| {} | {med:.4} | {min:.4} | {max:.4} | {:.1}% | {:.0} | {:.3} | {} | {:.4} |",
                v.name(),
                cv * 100.0,
                total as f64 / MIB as f64 / med,
                robo / med,
                extras[i].calls,
                stats(&inner[i]).0
            );
        }
        eprintln!(
            "\nraw seconds per variant (rep order):\n{}\n",
            vs.iter()
                .zip(&times)
                .map(|(v, t)| format!(
                    "- {}: {}",
                    v.name(),
                    t.iter()
                        .map(|x| format!("{x:.3}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ))
                .collect::<Vec<_>>()
                .join("\n")
        );
        std::fs::remove_dir_all(root.join("src").join(&group)).unwrap();
    }
}

#[test]
#[ignore = "manual measurement"]
fn gate_schedule() {
    let guard = fresh_root();
    let root = guard.0.clone();
    let reps = env_usize("PROBE_REPS", 5);
    let quickthorn_cli = std::env::var_os("PROBE_QUICKTHORN_CLI").map(PathBuf::from);
    let q = if std::env::var("PROBE_GATE_Q").as_deref() == Ok("cli") {
        assert!(
            quickthorn_cli.is_some(),
            "PROBE_GATE_Q=cli needs PROBE_QUICKTHORN_CLI"
        );
        V::QuickthornCli
    } else {
        V::Engine
    };
    let rels = seed_group(&root, "subset", &SOAK_SUBSET);
    let cx = Ctx {
        root: &root,
        group: "subset",
        rels: &rels,
        quickthorn_cli,
    };
    // Untimed warm-up of both methods.
    for v in [q, V::Robocopy] {
        reset_dst(&root);
        let _ = run(v, &cx);
    }
    eprintln!(
        "\n## gate_schedule: Q = {}, N = robocopy, soak subset, {reps} repeats of QN,NQ,NQ,QN\n\n| rep | Q s (QN,NQ,NQ,QN) | N s (QN,NQ,NQ,QN) | primary | queue-first | native-first |\n|---|---|---|---|---|---|",
        q.name()
    );
    let (mut prim, mut qf, mut nf) = (Vec::new(), Vec::new(), Vec::new());
    let (mut q_first_q, mut q_second_q, mut n_first_n, mut n_second_n) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for rep in 0..reps {
        let mut rows = Vec::new();
        for queue_first in [true, false, false, true] {
            let order = if queue_first {
                [q, V::Robocopy]
            } else {
                [V::Robocopy, q]
            };
            let (mut qs, mut ns) = (0.0, 0.0);
            for v in order {
                reset_dst(&root);
                let s = run(v, &cx).0.as_secs_f64();
                check_copied(&root, "subset", &rels);
                if v == V::Robocopy {
                    ns = s;
                } else {
                    qs = s;
                }
            }
            if queue_first {
                q_first_q.push(qs);
                n_second_n.push(ns);
            } else {
                q_second_q.push(qs);
                n_first_n.push(ns);
            }
            rows.push((queue_first, qs, ns));
        }
        let ratio = |f: &dyn Fn(bool) -> bool| {
            let (n, q) = rows
                .iter()
                .filter(|r| f(r.0))
                .fold((0.0, 0.0), |(n, q), r| (n + r.2, q + r.1));
            n / q
        };
        let (p, a, b) = (ratio(&|_| true), ratio(&|x| x), ratio(&|x| !x));
        prim.push(p);
        qf.push(a);
        nf.push(b);
        eprintln!(
            "| {rep} | {} | {} | {p:.3} | {a:.3} | {b:.3} |",
            rows.iter()
                .map(|r| format!("{:.3}", r.1))
                .collect::<Vec<_>>()
                .join(", "),
            rows.iter()
                .map(|r| format!("{:.3}", r.2))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    reset_dst(&root);
    for (name, v) in [
        ("primary", &prim),
        ("queue-first", &qf),
        ("native-first", &nf),
    ] {
        let (med, min, max, cv) = stats(v);
        let mean = v.iter().sum::<f64>() / v.len() as f64;
        eprintln!(
            "- {name}: mean {mean:.3}, median {med:.3}, min {min:.3}, max {max:.3}, CV {:.1}%",
            cv * 100.0
        );
    }
    for (name, v) in [
        ("Q when first", &q_first_q),
        ("Q when second", &q_second_q),
        ("N when first", &n_first_n),
        ("N when second", &n_second_n),
    ] {
        let (med, min, max, cv) = stats(v);
        eprintln!(
            "- {name}: median {med:.3} s, min {min:.3}, max {max:.3}, CV {:.1}%",
            cv * 100.0
        );
    }
}

// ------------------------------------------------------ publish cost ---

mod win {
    use std::ffi::c_void;
    use std::fs::File;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::Path;

    const GENERIC_WRITE: u32 = 0x4000_0000;
    const DELETE: u32 = 0x0001_0000;
    const FILE_RENAME_INFO_CLASS: i32 = 3;

    #[link(name = "kernel32")]
    extern "system" {
        fn SetFileInformationByHandle(
            file: *mut c_void,
            class: i32,
            info: *const c_void,
            size: u32,
        ) -> i32;
        fn CreateHardLinkW(new: *const u16, existing: *const u16, sa: *const c_void) -> i32;
    }

    pub fn create_with_delete(path: &Path) -> io::Result<File> {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .access_mode(GENERIC_WRITE | DELETE)
            .open(path)
    }

    pub fn open_for_delete(path: &Path) -> io::Result<File> {
        std::fs::OpenOptions::new().access_mode(DELETE).open(path)
    }

    /// `FILE_RENAME_INFO { ReplaceIfExists: FALSE, .. }` on the open handle.
    pub fn rename_by_handle(file: &File, to: &Path) -> io::Result<()> {
        let name: Vec<u16> = to.as_os_str().encode_wide().collect();
        let bytes = 20 + (name.len() + 1) * 2;
        let mut buf = vec![0u64; bytes.div_ceil(8)];
        let base = buf.as_mut_ptr().cast::<u8>();
        // SAFETY: `buf` is 8-aligned and at least `bytes` long.
        unsafe {
            base.add(16)
                .cast::<u32>()
                .write(u32::try_from(name.len() * 2).unwrap());
            std::ptr::copy_nonoverlapping(name.as_ptr(), base.add(20).cast::<u16>(), name.len());
        }
        // SAFETY: valid handle, correctly laid out info block.
        let ok = unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FILE_RENAME_INFO_CLASS,
                base.cast::<c_void>(),
                u32::try_from(bytes).unwrap(),
            )
        };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    pub fn hard_link(existing: &Path, new: &Path) -> io::Result<()> {
        let e = super::wide(existing);
        let n = super::wide(new);
        // SAFETY: live NUL-terminated buffers.
        if unsafe { CreateHardLinkW(n.as_ptr(), e.as_ptr(), std::ptr::null()) } == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

/// Where the staged publish's time goes for one large file: `CopyFileExW`
/// into a staging name, then each publish flavour, immediately and after a
/// delay; plus a rename of a cold (long-closed, flushed) file of the same
/// size and a read + write loop renamed by handle before close.
#[test]
#[ignore = "manual measurement"]
fn publish_cost() {
    use std::io::{Read, Write};
    let guard = fresh_root();
    let root = guard.0.clone();
    let reps = env_usize("PROBE_REPS", 5);
    let sizes: Vec<u64> = std::env::var("PROBE_SIZES_MIB")
        .unwrap_or_else(|_| "64,256,600".to_owned())
        .split(',')
        .map(|s| s.parse::<u64>().unwrap() * MIB)
        .collect();
    let v = PathBuf::from(format!("\\\\?\\{}", root.display()));
    std::fs::create_dir_all(v.join("dst")).unwrap();
    eprintln!("\n## publish_cost (reps {reps}; ms)\n");
    eprintln!("| size MiB | step | median ms | min | max |\n|---|---|---|---|---|");
    for size in sizes {
        let src = v.join("src.dat");
        write_patterned_file(&src, size, 7);
        let cold = v.join("dst").join("cold.dat");
        write_patterned_file(&cold, size, 9);
        let mut rows: Vec<(&str, Vec<f64>)> = Vec::new();
        let mut push = |name: &'static str, x: f64| match rows.iter_mut().find(|r| r.0 == name) {
            Some(r) => r.1.push(x),
            None => rows.push((name, vec![x])),
        };
        let clean = || {
            for e in std::fs::read_dir(v.join("dst")).unwrap() {
                let p = e.unwrap().path();
                if p.file_name().unwrap() != "cold.dat" {
                    std::fs::remove_file(p).unwrap();
                }
            }
            std::thread::sleep(Duration::from_millis(3000));
        };
        let staging = v.join("dst").join(".quickthorn-staging.t-j1-i0.1.0");
        let fin = v.join("dst").join("stress_file_000007.dat");
        for _ in 0..reps {
            // Direct copy to the final name (robocopy's shape).
            clean();
            let t = Instant::now();
            cfx(&src, &fin, COPY_FILE_FAIL_IF_EXISTS, true);
            push("cfx to final", ms(t.elapsed()));

            // Staged + immediate MoveFileExW (the product's publish).
            clean();
            let t = Instant::now();
            cfx(&src, &staging, COPY_FILE_FAIL_IF_EXISTS, true);
            push("cfx to staging", ms(t.elapsed()));
            let t = Instant::now();
            quickthorn_platform::rename_no_replace(&staging, &fin).unwrap();
            push("rename immediately", ms(t.elapsed()));

            // Same, publish after 1 s / 5 s.
            for (label, wait) in [("rename after 1 s", 1000), ("rename after 5 s", 5000)] {
                clean();
                cfx(&src, &staging, COPY_FILE_FAIL_IF_EXISTS, true);
                std::thread::sleep(Duration::from_millis(wait));
                let t = Instant::now();
                quickthorn_platform::rename_no_replace(&staging, &fin).unwrap();
                push(label, ms(t.elapsed()));
            }

            // Split the rename: open for DELETE, then rename by handle.
            clean();
            cfx(&src, &staging, COPY_FILE_FAIL_IF_EXISTS, true);
            let t = Instant::now();
            let h = win::open_for_delete(&staging).unwrap();
            push("  split: open DELETE", ms(t.elapsed()));
            let t = Instant::now();
            win::rename_by_handle(&h, &fin).unwrap();
            push("  split: rename by handle", ms(t.elapsed()));
            let t = Instant::now();
            drop(h);
            push("  split: close", ms(t.elapsed()));

            // Publish by hard link + unlink staging (no-replace natively).
            clean();
            cfx(&src, &staging, COPY_FILE_FAIL_IF_EXISTS, true);
            let t = Instant::now();
            win::hard_link(&staging, &fin).unwrap();
            push("hardlink publish", ms(t.elapsed()));
            let t = Instant::now();
            std::fs::remove_file(&staging).unwrap();
            push("  unlink staging", ms(t.elapsed()));

            // A cold file of the same size: rename there and back.
            clean();
            let t = Instant::now();
            quickthorn_platform::rename_no_replace(&cold, &fin).unwrap();
            push("rename cold file", ms(t.elapsed()));
            std::fs::rename(&fin, &cold).unwrap();

            // Own read + write loop (1 MiB), renamed by handle before close.
            clean();
            let t = Instant::now();
            let mut input = std::fs::File::open(&src).unwrap();
            let out = win::create_with_delete(&staging).unwrap();
            let mut buf = vec![0u8; 1 << 20];
            let mut w = &out;
            loop {
                let n = input.read(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                w.write_all(&buf[..n]).unwrap();
            }
            push("rw loop to staging", ms(t.elapsed()));
            let r = Instant::now();
            win::rename_by_handle(&out, &fin).unwrap();
            push("  rw: rename by handle (open)", ms(r.elapsed()));
            let c = Instant::now();
            drop(out);
            push("  rw: close", ms(c.elapsed()));
            push("rw loop total", ms(t.elapsed()));
        }
        for (name, xs) in &rows {
            let (med, min, max, _) = stats(xs);
            eprintln!(
                "| {} | {name} | {med:.1} | {min:.1} | {max:.1} |",
                size / MIB
            );
        }
        clean();
        std::fs::remove_file(&src).unwrap();
        std::fs::remove_file(&cold).unwrap();
    }
}

/// Why the *second* large file's publish rename stalls: two back-to-back
/// copies (the soak subset's sizes), then one metadata operation on the
/// second, timed. Each case starts from a settled, empty destination.
#[test]
#[ignore = "manual measurement"]
fn publish_after_backlog() {
    let guard = fresh_root();
    let root = guard.0.clone();
    let reps = env_usize("PROBE_REPS", 5);
    let v = PathBuf::from(format!("\\\\?\\{}", root.display()));
    let dst = v.join("dst");
    std::fs::create_dir_all(&dst).unwrap();
    let a = v.join("a.dat");
    let b = v.join("b.dat");
    let c = v.join("c.dat");
    write_patterned_file(&a, SOAK_SUBSET[0], 1);
    write_patterned_file(&b, SOAK_SUBSET[1], 2);
    write_patterned_file(&c, SOAK_SUBSET[0] + SOAK_SUBSET[1], 3);
    let settle = || {
        for e in std::fs::read_dir(&dst).unwrap() {
            let p = e.unwrap().path();
            std::fs::remove_file(p).unwrap();
        }
        std::thread::sleep(Duration::from_millis(
            env_usize("PROBE_SETTLE_MS", 6000) as u64
        ));
    };
    let fa = dst.join("stress_file_000007.dat");
    let fb = dst.join("stress_file_052283.dat");
    let sb = dst.join(".quickthorn-staging.t-j1-i5.1.1");
    let mut rows: Vec<(&str, Vec<f64>)> = Vec::new();
    let mut push = |name: &'static str, x: f64| match rows.iter_mut().find(|r| r.0 == name) {
        Some(r) => r.1.push(x),
        None => rows.push((name, vec![x])),
    };
    for _ in 0..reps {
        // 1. A to final, B to staging, rename B at once.
        settle();
        cfx(&a, &fa, COPY_FILE_FAIL_IF_EXISTS, true);
        let t = Instant::now();
        cfx(&b, &sb, COPY_FILE_FAIL_IF_EXISTS, true);
        push("A final; B staged: copy B", ms(t.elapsed()));
        let t = Instant::now();
        quickthorn_platform::rename_no_replace(&sb, &fb).unwrap();
        push("A final; B staged: rename B", ms(t.elapsed()));

        // 2. Same, rename after 1 s.
        settle();
        cfx(&a, &fa, COPY_FILE_FAIL_IF_EXISTS, true);
        cfx(&b, &sb, COPY_FILE_FAIL_IF_EXISTS, true);
        std::thread::sleep(Duration::from_millis(1000));
        let t = Instant::now();
        quickthorn_platform::rename_no_replace(&sb, &fb).unwrap();
        push("A final; B staged: rename B after 1 s", ms(t.elapsed()));

        // 3. B alone (no A before it), rename at once.
        settle();
        cfx(&b, &sb, COPY_FILE_FAIL_IF_EXISTS, true);
        let t = Instant::now();
        quickthorn_platform::rename_no_replace(&sb, &fb).unwrap();
        push("B alone staged: rename B", ms(t.elapsed()));

        // 4. One file of A+B bytes, rename at once.
        settle();
        cfx(&c, &sb, COPY_FILE_FAIL_IF_EXISTS, true);
        let t = Instant::now();
        quickthorn_platform::rename_no_replace(&sb, &fb).unwrap();
        push("C (=A+B bytes) staged: rename", ms(t.elapsed()));

        // 5. Both to final (robocopy's shape), then metadata ops on B.
        settle();
        cfx(&a, &fa, COPY_FILE_FAIL_IF_EXISTS, true);
        cfx(&b, &fb, COPY_FILE_FAIL_IF_EXISTS, true);
        let t = Instant::now();
        let f = std::fs::OpenOptions::new().write(true).open(&fb).unwrap();
        f.set_modified(std::time::SystemTime::now()).unwrap();
        drop(f);
        push("A,B final: set mtime on B", ms(t.elapsed()));
        let t = Instant::now();
        std::fs::File::create(dst.join("empty.txt")).unwrap();
        push("A,B final: create empty file", ms(t.elapsed()));
        let t = Instant::now();
        std::fs::rename(dst.join("empty.txt"), dst.join("empty2.txt")).unwrap();
        push("A,B final: rename empty file", ms(t.elapsed()));
        let t = Instant::now();
        std::fs::rename(&fb, dst.join("b-renamed.dat")).unwrap();
        push("A,B final: rename B (after the above)", ms(t.elapsed()));

        // 6. A final, B staged, hard-link publish.
        settle();
        cfx(&a, &fa, COPY_FILE_FAIL_IF_EXISTS, true);
        cfx(&b, &sb, COPY_FILE_FAIL_IF_EXISTS, true);
        let t = Instant::now();
        win::hard_link(&sb, &fb).unwrap();
        push("A final; B staged: hardlink B", ms(t.elapsed()));
        let t = Instant::now();
        std::fs::remove_file(&sb).unwrap();
        push("A final; B staged: unlink staging", ms(t.elapsed()));

        // 7. A final, B staged, rename an unrelated empty file first.
        settle();
        cfx(&a, &fa, COPY_FILE_FAIL_IF_EXISTS, true);
        cfx(&b, &sb, COPY_FILE_FAIL_IF_EXISTS, true);
        std::fs::File::create(dst.join("x.txt")).unwrap();
        let t = Instant::now();
        std::fs::rename(dst.join("x.txt"), dst.join("y.txt")).unwrap();
        push(
            "A final; B staged: rename unrelated empty file",
            ms(t.elapsed()),
        );
        let t = Instant::now();
        quickthorn_platform::rename_no_replace(&sb, &fb).unwrap();
        push("A final; B staged: then rename B", ms(t.elapsed()));
    }
    eprintln!("\n## publish_after_backlog (reps {reps}; ms)\n\n| step | median ms | min | max |\n|---|---|---|---|");
    for (name, xs) in &rows {
        let (med, min, max, _) = stats(xs);
        eprintln!("| {name} | {med:.1} | {min:.1} | {max:.1} |");
    }
    settle();
}

struct CbRename {
    to: Vec<u16>,
    done: bool,
    rename_ns: u64,
    error: Option<i32>,
}

/// Progress routine that publishes the staging file by renaming the
/// *destination handle* `CopyFileExW` hands it, on the callback that reports
/// the main stream complete — before the copy closes that handle.
unsafe extern "system" fn rename_routine(
    _total: i64,
    _done: i64,
    stream_size: i64,
    stream_done: i64,
    stream: u32,
    _reason: u32,
    _src: *mut c_void,
    dst: *mut c_void,
    data: *const c_void,
) -> u32 {
    // SAFETY: `data` is the `CbRename` passed by the caller, alive for the call.
    let st = unsafe { &mut *data.cast_mut().cast::<CbRename>() };
    if stream == 1 && stream_done == stream_size && !st.done {
        st.done = true;
        let t = Instant::now();
        let name = &st.to[..st.to.len() - 1];
        let bytes = 20 + (name.len() + 1) * 2;
        let mut buf = vec![0u64; bytes.div_ceil(8)];
        let base = buf.as_mut_ptr().cast::<u8>();
        // SAFETY: `buf` is 8-aligned and at least `bytes` long.
        unsafe {
            base.add(16)
                .cast::<u32>()
                .write(u32::try_from(name.len() * 2).unwrap());
            std::ptr::copy_nonoverlapping(name.as_ptr(), base.add(20).cast::<u16>(), name.len());
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn SetFileInformationByHandle(f: *mut c_void, c: i32, i: *const c_void, s: u32) -> i32;
        }
        // SAFETY: `dst` is the live destination handle for this call.
        let ok = unsafe {
            SetFileInformationByHandle(dst, 3, base.cast::<c_void>(), u32::try_from(bytes).unwrap())
        };
        if ok == 0 {
            st.error = std::io::Error::last_os_error().raw_os_error();
        }
        st.rename_ns = u64::try_from(t.elapsed().as_nanos()).unwrap();
    }
    0
}

/// The second-file publish stall, and whether renaming the destination
/// handle inside `CopyFileExW`'s last progress callback avoids it.
#[test]
#[ignore = "manual measurement"]
fn callback_rename() {
    let guard = fresh_root();
    let root = guard.0.clone();
    let reps = env_usize("PROBE_REPS", 5);
    let v = PathBuf::from(format!("\\\\?\\{}", root.display()));
    let dst = v.join("dst");
    std::fs::create_dir_all(&dst).unwrap();
    let a = v.join("a.dat");
    let b = v.join("b.dat");
    write_patterned_file(&a, SOAK_SUBSET[0], 1);
    write_patterned_file(&b, SOAK_SUBSET[1], 2);
    let settle = || {
        for e in std::fs::read_dir(&dst).unwrap() {
            std::fs::remove_file(e.unwrap().path()).unwrap();
        }
        std::thread::sleep(Duration::from_millis(
            env_usize("PROBE_SETTLE_MS", 6000) as u64
        ));
    };
    let fa = dst.join("stress_file_000007.dat");
    let fb = dst.join("stress_file_052283.dat");
    let sa = dst.join(".quickthorn-staging.t-j1-i3.1.0");
    let sb = dst.join(".quickthorn-staging.t-j1-i5.1.1");
    let mut rows: Vec<(&str, Vec<f64>)> = Vec::new();
    let mut push = |name: &'static str, x: f64| match rows.iter_mut().find(|r| r.0 == name) {
        Some(r) => r.1.push(x),
        None => rows.push((name, vec![x])),
    };
    let cb_copy = |src: &Path, staging: &Path, fin: &Path| -> (f64, Option<i32>) {
        let mut st = CbRename {
            to: wide(fin),
            done: false,
            rename_ns: 0,
            error: None,
        };
        let (s, d) = (wide(src), wide(staging));
        // SAFETY: live buffers; `st` outlives the call.
        let ok = unsafe {
            CopyFileExW(
                s.as_ptr(),
                d.as_ptr(),
                Some(rename_routine),
                std::ptr::from_mut(&mut st).cast::<c_void>().cast_const(),
                std::ptr::null_mut(),
                COPY_FILE_FAIL_IF_EXISTS,
            )
        };
        assert!(ok != 0, "{}", std::io::Error::last_os_error());
        (st.rename_ns as f64 / 1e6, st.error)
    };
    for _ in 0..reps {
        // Both files straight to their final names (robocopy's data path).
        settle();
        let t = Instant::now();
        cfx(&a, &fa, COPY_FILE_FAIL_IF_EXISTS, true);
        cfx(&b, &fb, COPY_FILE_FAIL_IF_EXISTS, true);
        push("A,B to final (no publish)", ms(t.elapsed()));

        // The product's shape: staged + MoveFileExW after each copy.
        settle();
        let t = Instant::now();
        cfx(&a, &sa, COPY_FILE_FAIL_IF_EXISTS, true);
        quickthorn_platform::rename_no_replace(&sa, &fa).unwrap();
        cfx(&b, &sb, COPY_FILE_FAIL_IF_EXISTS, true);
        let r = Instant::now();
        quickthorn_platform::rename_no_replace(&sb, &fb).unwrap();
        push("  staged+MoveFileExW: B rename", ms(r.elapsed()));
        push("A,B staged + MoveFileExW", ms(t.elapsed()));

        // Rename of the destination handle in the last progress callback.
        settle();
        let t = Instant::now();
        let (ra, ea) = cb_copy(&a, &sa, &fa);
        let (rb, eb) = cb_copy(&b, &sb, &fb);
        push("A,B staged + in-callback handle rename", ms(t.elapsed()));
        push("  in-callback: A rename", ra);
        push("  in-callback: B rename", rb);
        assert!(ea.is_none() && eb.is_none(), "rename errors {ea:?} {eb:?}");
        assert!(fa.exists() && fb.exists() && !sa.exists() && !sb.exists());
        assert_eq!(std::fs::metadata(&fb).unwrap().len(), SOAK_SUBSET[1]);
    }
    eprintln!("\n## callback_rename (reps {reps}; ms)\n\n| step | median ms | min | max |\n|---|---|---|---|");
    for (name, xs) in &rows {
        let (med, min, max, _) = stats(xs);
        eprintln!("| {name} | {med:.1} | {min:.1} | {max:.1} |");
    }
    settle();
}

struct TailState {
    last: Option<Instant>,
}

unsafe extern "system" fn tail_routine(
    _total: i64,
    _done: i64,
    stream_size: i64,
    stream_done: i64,
    stream: u32,
    _reason: u32,
    _src: *mut c_void,
    _dst: *mut c_void,
    data: *const c_void,
) -> u32 {
    // SAFETY: `data` is the `TailState` passed by `tail_copy`.
    let st = unsafe { &mut *data.cast_mut().cast::<TailState>() };
    if stream == 1 && stream_done == stream_size {
        st.last = Some(Instant::now());
    }
    0
}

/// `CopyFileExW`; returns (whole call ms, ms from the main stream's final
/// progress callback to the call returning — the copy's close/set-times tail).
fn tail_copy(src: &Path, dst: &Path) -> (f64, f64) {
    let mut st = TailState { last: None };
    let (s, d) = (wide(src), wide(dst));
    let t = Instant::now();
    // SAFETY: live buffers; `st` outlives the call.
    let ok = unsafe {
        CopyFileExW(
            s.as_ptr(),
            d.as_ptr(),
            Some(tail_routine),
            std::ptr::from_mut(&mut st).cast::<c_void>().cast_const(),
            std::ptr::null_mut(),
            COPY_FILE_FAIL_IF_EXISTS,
        )
    };
    assert!(ok != 0, "{}", std::io::Error::last_os_error());
    let end = Instant::now();
    (ms(end - t), ms(end - st.last.unwrap()))
}

/// Per-file split of the two-file subset copy: `CopyFileExW` data time, its
/// post-data tail, the publish rename, and robocopy-style metadata set, so the
/// second-file stall can be attributed.
#[test]
#[ignore = "manual measurement"]
fn copy_tail() {
    let guard = fresh_root();
    let root = guard.0.clone();
    let reps = env_usize("PROBE_REPS", 5);
    let v = PathBuf::from(format!("\\\\?\\{}", root.display()));
    let dst = v.join("dst");
    std::fs::create_dir_all(&dst).unwrap();
    let a = v.join("a.dat");
    let b = v.join("b.dat");
    write_patterned_file(&a, SOAK_SUBSET[0], 1);
    write_patterned_file(&b, SOAK_SUBSET[1], 2);
    let settle = || {
        for e in std::fs::read_dir(&dst).unwrap() {
            std::fs::remove_file(e.unwrap().path()).unwrap();
        }
        std::thread::sleep(Duration::from_millis(
            env_usize("PROBE_SETTLE_MS", 6000) as u64
        ));
    };
    let fa = dst.join("stress_file_000007.dat");
    let fb = dst.join("stress_file_052283.dat");
    let sa = dst.join(".quickthorn-staging.t-j1-i3.1.0");
    let sb = dst.join(".quickthorn-staging.t-j1-i5.1.1");
    let mut rows: Vec<(&str, Vec<f64>)> = Vec::new();
    let mut push = |name: &'static str, x: f64| match rows.iter_mut().find(|r| r.0 == name) {
        Some(r) => r.1.push(x),
        None => rows.push((name, vec![x])),
    };
    for _ in 0..reps {
        settle();
        let t = Instant::now();
        let (ca, ta) = tail_copy(&a, &fa);
        let (cb, tb) = tail_copy(&b, &fb);
        push("final: total", ms(t.elapsed()));
        push("final: A copy", ca);
        push("final: A tail", ta);
        push("final: B copy", cb);
        push("final: B tail", tb);

        settle();
        let t = Instant::now();
        let (ca, ta) = tail_copy(&a, &sa);
        let r = Instant::now();
        quickthorn_platform::rename_no_replace(&sa, &fa).unwrap();
        let ra = ms(r.elapsed());
        let (cb, tb) = tail_copy(&b, &sb);
        let r = Instant::now();
        quickthorn_platform::rename_no_replace(&sb, &fb).unwrap();
        let rb = ms(r.elapsed());
        push("staged: total", ms(t.elapsed()));
        push("staged: A copy", ca);
        push("staged: A tail", ta);
        push("staged: A rename", ra);
        push("staged: B copy", cb);
        push("staged: B tail", tb);
        push("staged: B rename", rb);

        settle();
        let t = Instant::now();
        tail_copy(&a, &fa);
        tail_copy(&b, &fb);
        let r = Instant::now();
        let f = std::fs::OpenOptions::new().write(true).open(&fb).unwrap();
        f.set_modified(std::time::SystemTime::now()).unwrap();
        drop(f);
        push("final + set mtime on B: set", ms(r.elapsed()));
        push("final + set mtime on B: total", ms(t.elapsed()));
    }
    eprintln!(
        "\n## copy_tail (reps {reps}; ms)\n\n| step | median ms | min | max |\n|---|---|---|---|"
    );
    for (name, xs) in &rows {
        let (med, min, max, _) = stats(xs);
        eprintln!("| {name} | {med:.1} | {min:.1} | {max:.1} |");
    }
    settle();
}

#[link(name = "kernel32")]
extern "system" {
    #[link_name = "SetFileInformationByHandle"]
    fn set_file_info(f: *mut c_void, class: i32, info: *const c_void, size: u32) -> i32;
    #[link_name = "CreateFileW"]
    fn create_file_w(
        name: *const u16,
        access: u32,
        share: u32,
        sa: *const c_void,
        disposition: u32,
        flags: u32,
        template: *mut c_void,
    ) -> *mut c_void;
    #[link_name = "CloseHandle"]
    fn close_handle(h: *mut c_void) -> i32;
}

/// `FILE_RENAME_INFO`/`FILE_RENAME_INFO_EX` (same x64 layout; `flags` is the
/// `ReplaceIfExists` BOOLEAN for class 3 and the `Flags` DWORD for class 22).
fn rename_handle_raw(h: *mut c_void, to: &Path, class: i32, flags: u32) -> Result<(), i32> {
    let name: Vec<u16> = to.as_os_str().encode_wide().collect();
    let bytes = 20 + (name.len() + 1) * 2;
    let mut buf = vec![0u64; bytes.div_ceil(8)];
    let base = buf.as_mut_ptr().cast::<u8>();
    // SAFETY: `buf` is 8-aligned and at least `bytes` long.
    unsafe {
        base.cast::<u32>().write(flags);
        base.add(16)
            .cast::<u32>()
            .write(u32::try_from(name.len() * 2).unwrap());
        std::ptr::copy_nonoverlapping(name.as_ptr(), base.add(20).cast::<u16>(), name.len());
    }
    // SAFETY: caller's live handle; correctly laid out info block.
    let ok = unsafe {
        set_file_info(
            h,
            class,
            base.cast::<c_void>(),
            u32::try_from(bytes).unwrap(),
        )
    };
    if ok == 0 {
        Err(std::io::Error::last_os_error().raw_os_error().unwrap_or(-1))
    } else {
        Ok(())
    }
}

const DELETE_ACCESS: u32 = 0x0001_0000;
const SHARE_ALL: u32 = 0x7;
const OPEN_EXISTING: u32 = 3;

fn open_delete_raw(path: &Path) -> *mut c_void {
    let w = wide(path);
    // SAFETY: live NUL-terminated path.
    let h = unsafe {
        create_file_w(
            w.as_ptr(),
            DELETE_ACCESS,
            SHARE_ALL,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    assert!(
        h as isize != -1,
        "open {}: {}",
        path.display(),
        std::io::Error::last_os_error()
    );
    h
}

/// Publish flavours for the second (stalling) file of the soak subset.
#[test]
#[ignore = "manual measurement"]
fn rename_flavours() {
    let guard = fresh_root();
    let root = guard.0.clone();
    let reps = env_usize("PROBE_REPS", 5);
    let v = PathBuf::from(format!("\\\\?\\{}", root.display()));
    let dst = v.join("dst");
    std::fs::create_dir_all(&dst).unwrap();
    let a = v.join("a.dat");
    let b = v.join("b.dat");
    write_patterned_file(&a, SOAK_SUBSET[0], 1);
    write_patterned_file(&b, SOAK_SUBSET[1], 2);
    let settle = || {
        for e in std::fs::read_dir(&dst).unwrap() {
            std::fs::remove_file(e.unwrap().path()).unwrap();
        }
        std::thread::sleep(Duration::from_millis(
            env_usize("PROBE_SETTLE_MS", 6000) as u64
        ));
    };
    let fa = dst.join("stress_file_000007.dat");
    let fb = dst.join("stress_file_052283.dat");
    let sb = dst.join(".quickthorn-staging.t-j1-i5.1.1");
    let mut rows: Vec<(&str, Vec<f64>)> = Vec::new();
    let mut push = |name: &'static str, x: f64| match rows.iter_mut().find(|r| r.0 == name) {
        Some(r) => r.1.push(x),
        None => rows.push((name, vec![x])),
    };
    for _ in 0..reps {
        // Baseline: both to final names, nothing after.
        settle();
        let t = Instant::now();
        cfx(&a, &fa, COPY_FILE_FAIL_IF_EXISTS, true);
        cfx(&b, &fb, COPY_FILE_FAIL_IF_EXISTS, true);
        push("0 to final, no publish: total", ms(t.elapsed()));

        // a. MoveFileExW.
        settle();
        let t = Instant::now();
        cfx(&a, &fa, COPY_FILE_FAIL_IF_EXISTS, true);
        cfx(&b, &sb, COPY_FILE_FAIL_IF_EXISTS, true);
        let r = Instant::now();
        quickthorn_platform::rename_no_replace(&sb, &fb).unwrap();
        push("a MoveFileExW: rename", ms(r.elapsed()));
        push("a MoveFileExW: total", ms(t.elapsed()));

        // b. Open DELETE, then FileRenameInfo by handle.
        settle();
        let t = Instant::now();
        cfx(&a, &fa, COPY_FILE_FAIL_IF_EXISTS, true);
        cfx(&b, &sb, COPY_FILE_FAIL_IF_EXISTS, true);
        let r = Instant::now();
        let h = open_delete_raw(&sb);
        push("b split: open DELETE", ms(r.elapsed()));
        let r = Instant::now();
        rename_handle_raw(h, &fb, 3, 0).unwrap();
        push("b split: FileRenameInfo", ms(r.elapsed()));
        let r = Instant::now();
        // SAFETY: handle from `open_delete_raw`.
        unsafe { close_handle(h) };
        push("b split: close", ms(r.elapsed()));
        push("b split: total", ms(t.elapsed()));

        // c. FileRenameInfoEx, POSIX semantics, no replace.
        settle();
        let t = Instant::now();
        cfx(&a, &fa, COPY_FILE_FAIL_IF_EXISTS, true);
        cfx(&b, &sb, COPY_FILE_FAIL_IF_EXISTS, true);
        let r = Instant::now();
        let h = open_delete_raw(&sb);
        rename_handle_raw(h, &fb, 22, 0x2).unwrap();
        // SAFETY: handle from `open_delete_raw`.
        unsafe { close_handle(h) };
        push("c RenameInfoEx POSIX: rename", ms(r.elapsed()));
        push("c RenameInfoEx POSIX: total", ms(t.elapsed()));

        // e. Open DELETE + FileRenameInfo, handle closed on a detached
        //    thread (the name is published when the rename returns).
        settle();
        let t = Instant::now();
        cfx(&a, &fa, COPY_FILE_FAIL_IF_EXISTS, true);
        cfx(&b, &sb, COPY_FILE_FAIL_IF_EXISTS, true);
        let r = Instant::now();
        let h = open_delete_raw(&sb);
        rename_handle_raw(h, &fb, 3, 0).unwrap();
        let hv = h as usize;
        let closer = std::thread::spawn(move || {
            let c = Instant::now();
            // SAFETY: handle from `open_delete_raw`, closed exactly once.
            unsafe { close_handle(hv as *mut c_void) };
            ms(c.elapsed())
        });
        push("e deferred close: rename", ms(r.elapsed()));
        push("e deferred close: total", ms(t.elapsed()));
        push("e deferred close: background close", closer.join().unwrap());
        assert!(fb.exists() && !sb.exists());

        // f. Robocopy's shape: both to final, then set mtime on B.
        settle();
        let t = Instant::now();
        cfx(&a, &fa, COPY_FILE_FAIL_IF_EXISTS, true);
        cfx(&b, &fb, COPY_FILE_FAIL_IF_EXISTS, true);
        let r = Instant::now();
        let f = std::fs::OpenOptions::new().write(true).open(&fb).unwrap();
        f.set_modified(std::time::SystemTime::now()).unwrap();
        drop(f);
        push("f final + set mtime: set", ms(r.elapsed()));
        push("f final + set mtime: total", ms(t.elapsed()));

        // d. (A DELETE handle opened during the copy is refused: the copy's
        // destination handle does not share delete — sharing violation 32.)
    }
    eprintln!("\n## rename_flavours (reps {reps}; ms)\n\n| step | median ms | min | max |\n|---|---|---|---|");
    for (name, xs) in &rows {
        let (med, min, max, _) = stats(xs);
        eprintln!("| {name} | {med:.1} | {min:.1} | {max:.1} |");
    }
    settle();
}
