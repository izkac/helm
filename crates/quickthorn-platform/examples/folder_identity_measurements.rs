use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use quickthorn_platform::folder_identity::{
    FolderIdentity, FolderIdentityPort, IdentityBudget, IdentityCancelToken, IdentityCapture,
    IdentityPlatform, IdentityResolution, OsFolderIdentity,
};
use serde_json::{json, Value};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const WITNESS: &[u8] = b"owned native identity measurement witness";
const REPEATS: usize = 100;
const FIRST_TOUCH: usize = 40;
#[cfg(target_os = "linux")]
const BOUND_REPEATS: usize = 30;

#[derive(Default)]
struct Port {
    capture_calls: usize,
    resolve_calls: usize,
}

impl Port {
    fn capture(&mut self, path: &Path) -> Result<FolderIdentity> {
        self.capture_calls += 1;
        match OsFolderIdentity.capture(path, &IdentityCancelToken::new())? {
            IdentityCapture::Captured(identity) => Ok(identity),
            IdentityCapture::Unsupported(reason) => {
                Err(format!("capture unsupported: {reason:?}").into())
            }
        }
    }

    fn resolve(
        &mut self,
        path: &Path,
        identity: &FolderIdentity,
        timeout: Option<Duration>,
    ) -> Result<IdentityResolution> {
        self.resolve_calls += 1;
        let budget = match timeout {
            Some(timeout) => IdentityBudget::with_timeout(identity.platform(), timeout),
            None => IdentityBudget::for_platform(identity.platform()),
        };
        Ok(OsFolderIdentity.resolve(path, identity, &budget, &IdentityCancelToken::new())?)
    }
}

fn folder(path: &Path) -> Result<()> {
    fs::create_dir_all(path)?;
    fs::write(path.join("witness"), WITNESS)?;
    Ok(())
}

fn verify_capture(port: &mut Port, path: &Path, expected: &FolderIdentity) -> Result<()> {
    if port.capture(path)? != *expected || fs::read(path.join("witness"))? != WITNESS {
        return Err("complete identity or witness mismatch".into());
    }
    Ok(())
}

fn verify_found(
    port: &mut Port,
    outcome: &IdentityResolution,
    path: &Path,
    identity: &FolderIdentity,
) -> Result<()> {
    match outcome {
        IdentityResolution::Found { path: actual } if actual.as_os_str() == path.as_os_str() => {}
        _ => return Err("resolution did not return the exact expected native path".into()),
    }
    verify_capture(port, path, identity)?;
    // The real confirmation seam requires this exact-path inverse lookup too.
    match port.resolve(path, identity, None)? {
        IdentityResolution::Found { path: actual } if actual.as_os_str() == path.as_os_str() => {
            Ok(())
        }
        _ => Err("candidate inverse resolution did not round-trip exactly".into()),
    }
}

#[cfg(target_os = "linux")]
fn label(outcome: &IdentityResolution) -> &'static str {
    match outcome {
        IdentityResolution::Found { .. } => "found",
        IdentityResolution::NotFound {
            limited_coverage: true,
        } => "not_found_limited",
        IdentityResolution::NotFound {
            limited_coverage: false,
        } => "not_found",
        IdentityResolution::TimedOut => "timed_out",
        IdentityResolution::InTrash => "in_trash",
        IdentityResolution::Ambiguous => "ambiguous",
        IdentityResolution::VolumeMismatch => "volume_mismatch",
        IdentityResolution::VolumeUnavailable => "volume_unavailable",
        IdentityResolution::Unsupported(_) => "unsupported",
        IdentityResolution::VerificationFailed => "verification_failed",
        IdentityResolution::Cancelled => "cancelled",
    }
}

fn record(name: &str, ns: Vec<u64>, outcomes: Vec<&str>, fixture: Value) -> Value {
    let mut sorted = ns.clone();
    sorted.sort_unstable();
    let rank = (95 * sorted.len()).div_ceil(100);
    json!({
        "name": name, "sample_count": ns.len(), "elapsed_ns": ns,
        "outcomes": outcomes, "fixture": fixture,
        "summary_ns": {"min": sorted[0], "median_lower": sorted[(sorted.len()-1)/2],
            "p95_nearest_rank": sorted[rank-1], "max": sorted[sorted.len()-1]},
        "p95_one_based_rank": rank
    })
}

fn captures(port: &mut Port, root: &Path, cases: &mut Vec<Value>) -> Result<()> {
    let warm = root.join("capture-warm");
    folder(&warm)?;
    let identity = port.capture(&warm)?;
    for _ in 0..5 {
        verify_capture(port, &warm, &identity)?;
    }
    let mut ns = Vec::new();
    for _ in 0..REPEATS {
        let start = Instant::now();
        let actual = port.capture(&warm)?;
        ns.push(start.elapsed().as_nanos() as u64);
        if actual != identity {
            return Err("warm capture complete identity changed".into());
        }
        verify_capture(port, &warm, &actual)?;
    }
    cases.push(record(
        "capture_warm_repeat",
        ns,
        vec!["captured"; REPEATS],
        json!({"untimed_warmups": 5, "timed_capture_calls_per_sample": 1,
            "validation_capture_calls_per_sample": 1, "witness_checked_per_sample": true}),
    ));
    let mut ns = Vec::new();
    for i in 0..FIRST_TOUCH {
        let path = root.join(format!("capture-first-{i}"));
        folder(&path)?;
        let start = Instant::now();
        let actual = port.capture(&path)?;
        ns.push(start.elapsed().as_nanos() as u64);
        verify_capture(port, &path, &actual)?;
    }
    cases.push(record(
        "capture_new_fixture_first_identity_call",
        ns,
        vec!["captured"; FIRST_TOUCH],
        json!({"untimed_warmups": 0,
            "timed_capture_calls_per_sample": 1, "validation_capture_calls_per_sample": 1,
            "witness_checked_per_sample": true, "setup_has_already_touched_metadata": true}),
    ));
    Ok(())
}

fn moved_pair(root: &Path, name: &str, distant: bool) -> Result<(PathBuf, PathBuf)> {
    let original = root.join(name).join("original");
    let moved = if distant {
        root.join(format!("{name}-unrelated")).join("moved")
    } else {
        root.join(name).join("moved")
    };
    folder(&original)?;
    if let Some(parent) = moved.parent() {
        fs::create_dir_all(parent)?;
    }
    Ok((original, moved))
}

fn resolutions(port: &mut Port, root: &Path, cases: &mut Vec<Value>, distant: bool) -> Result<()> {
    let (original, moved) = moved_pair(root, "resolve-warm", distant)?;
    let identity = port.capture(&original)?;
    fs::rename(&original, &moved)?;
    let warm = port.resolve(&original, &identity, None)?;
    verify_found(port, &warm, &moved, &identity)?;
    let mut ns = Vec::new();
    for _ in 0..REPEATS {
        let start = Instant::now();
        let outcome = port.resolve(&original, &identity, None)?;
        ns.push(start.elapsed().as_nanos() as u64);
        verify_found(port, &outcome, &moved, &identity)?;
    }
    cases.push(record(if distant {"resolve_moved_unrelated_subtree_warm_repeat"}
        else {"resolve_nearby_rename_warm_repeat"}, ns, vec!["found"; REPEATS],
        json!({"untimed_warmups": 1, "exact_path_full_identity_witness_inverse_checked_per_sample": true})));
    let mut ns = Vec::new();
    for i in 0..FIRST_TOUCH {
        let (original, moved) = moved_pair(root, &format!("resolve-first-{i}"), distant)?;
        let identity = port.capture(&original)?;
        fs::rename(&original, &moved)?;
        let start = Instant::now();
        let outcome = port.resolve(&original, &identity, None)?;
        ns.push(start.elapsed().as_nanos() as u64);
        verify_found(port, &outcome, &moved, &identity)?;
    }
    cases.push(record(
        "resolve_newly_moved_fixture_first_resolve",
        ns,
        vec!["found"; FIRST_TOUCH],
        json!({"untimed_warmups": 0,
            "exact_path_full_identity_witness_inverse_checked_per_sample": true,
            "setup_has_already_touched_metadata": true}),
    ));
    Ok(())
}

#[cfg(target_os = "linux")]
fn negative_samples(
    port: &mut Port,
    name: &str,
    recorded: &Path,
    identity: &FolderIdentity,
    timeout: Option<Duration>,
    fixture: Value,
    cases: &mut Vec<Value>,
) -> Result<()> {
    let mut ns = Vec::new();
    let mut outcomes = Vec::new();
    for i in 0..=BOUND_REPEATS {
        let start = Instant::now();
        let outcome = port.resolve(recorded, identity, timeout)?;
        let elapsed = start.elapsed().as_nanos() as u64;
        if !matches!(
            outcome,
            IdentityResolution::NotFound {
                limited_coverage: true
            } | IdentityResolution::TimedOut
        ) {
            return Err(format!("unexpected negative outcome: {}", label(&outcome)).into());
        }
        if i != 0 {
            ns.push(elapsed);
            outcomes.push(label(&outcome));
        }
    }
    cases.push(record(name, ns, outcomes, fixture));
    Ok(())
}

#[cfg(target_os = "linux")]
fn linux_bounds(port: &mut Port, root: &Path, cases: &mut Vec<Value>) -> Result<()> {
    let budget = IdentityBudget::for_platform(IdentityPlatform::Linux);
    let held = root.join("held-target-outside-search");
    folder(&held)?;
    let identity = port.capture(&held)?;
    let cap = root.join("entry-cap");
    fs::create_dir(&cap)?;
    for i in 0..=budget.max_entries() {
        fs::create_dir(cap.join(format!("child-{i}")))?;
    }
    negative_samples(
        port,
        "linux_entry_cap_enumeration_early_return",
        &cap.join("missing"),
        &identity,
        None,
        json!({"root_directory_children": budget.max_entries()+1,
            "untimed_warmups": 1, "native_examined_entry_telemetry": false,
            "does_not_drain_child_descriptor_queue": true}),
        cases,
    )?;
    let drain = root.join("flat-drain");
    fs::create_dir(&drain)?;
    for i in 0..budget.max_entries() - 1 {
        fs::create_dir(drain.join(format!("child-{i}")))?;
    }
    negative_samples(
        port,
        "linux_nearly_full_flat_directory_queue_drain",
        &drain.join("missing"),
        &identity,
        None,
        json!({"root_directory_children": budget.max_entries()-1,
            "untimed_warmups": 1, "native_examined_entry_telemetry": false}),
        cases,
    )?;
    let deep = root.join("deep-drain");
    fs::create_dir(&deep)?;
    let total = |width: usize| {
        (1..=budget.max_depth())
            .map(|d| width.pow(d as u32))
            .sum::<usize>()
    };
    let mut width = 1;
    while total(width + 1) < budget.max_entries() {
        width += 1;
    }
    let mut level = vec![deep.clone()];
    for _ in 0..budget.max_depth() {
        let mut next = Vec::new();
        for parent in level {
            for i in 0..width {
                let child = parent.join(format!("child-{i}"));
                fs::create_dir(&child)?;
                next.push(child);
            }
        }
        level = next;
    }
    let deep_fixture = json!({"directory_nodes_excluding_root": total(width),
        "branching_factor": width, "depth": budget.max_depth(), "untimed_warmups": 1,
        "native_examined_entry_telemetry": false});
    negative_samples(
        port,
        "linux_nearly_full_depth_bound_queue_drain",
        &deep.join("missing"),
        &identity,
        None,
        deep_fixture.clone(),
        cases,
    )?;
    let shorter = budget.timeout() / 500;
    negative_samples(
        port,
        "linux_deep_drain_shortened_deadline",
        &deep.join("missing"),
        &identity,
        Some(shorter),
        json!({"tree": deep_fixture,
            "supplied_timeout_ns": shorter.as_nanos() as u64,
            "is_default_deadline": false}),
        cases,
    )?;
    // The target remains real and unchanged throughout all negative probes.
    verify_capture(port, &held, &identity)?;
    let start = root.join("ascent-depth");
    fs::create_dir(&start)?;
    let moved = start.join("moved");
    folder(&moved)?;
    let target = port.capture(&moved)?;
    let mut recorded = start.clone();
    for i in 0..budget.max_missing_ancestors() {
        recorded.push(format!("missing-{i}"));
    }
    let warm = port.resolve(&recorded, &target, None)?;
    verify_found(port, &warm, &moved, &target)?;
    let mut ns = Vec::new();
    for _ in 0..BOUND_REPEATS {
        let begin = Instant::now();
        let outcome = port.resolve(&recorded, &target, None)?;
        ns.push(begin.elapsed().as_nanos() as u64);
        verify_found(port, &outcome, &moved, &target)?;
    }
    cases.push(record(
        "linux_maximum_missing_ascent_finds_real_target",
        ns,
        vec!["found"; BOUND_REPEATS],
        json!({"missing_components": budget.max_missing_ancestors(),
            "exact_path_full_identity_witness_inverse_checked_per_sample": true}),
    ));
    recorded.push("one-too-far");
    negative_samples(
        port,
        "linux_one_past_missing_ascent_is_limited",
        &recorded,
        &target,
        None,
        json!({"missing_components": budget.max_missing_ancestors()+1}),
        cases,
    )?;
    let mut beyond = start.join("outside-depth");
    for i in 0..budget.max_depth() {
        beyond.push(format!("level-{i}"));
    }
    fs::create_dir_all(beyond.parent().ok_or("missing parent")?)?;
    fs::rename(&moved, &beyond)?;
    negative_samples(
        port,
        "linux_one_past_search_depth_is_limited",
        &start.join("original"),
        &target,
        None,
        json!({"target_depth": budget.max_depth()+1}),
        cases,
    )?;
    verify_capture(port, &beyond, &target)?;
    Ok(())
}

fn main() -> Result<()> {
    let platform = if cfg!(windows) {
        IdentityPlatform::Windows
    } else if cfg!(target_os = "linux") {
        IdentityPlatform::Linux
    } else {
        return Err("this measurement tool supports only Windows and Linux; native macOS was skipped by user waiver".into());
    };
    let budget = IdentityBudget::for_platform(platform);
    let fixture = tempfile::Builder::new()
        .prefix("quickthorn-identity-measurement-")
        .tempdir()?;
    let mut port = Port::default();
    let mut cases = Vec::new();
    captures(&mut port, fixture.path(), &mut cases)?;
    resolutions(&mut port, fixture.path(), &mut cases, cfg!(windows))?;
    #[cfg(target_os = "linux")]
    linux_bounds(&mut port, fixture.path(), &mut cases)?;
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "format": 1, "platform": platform,
            "recorded_unix_seconds": SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
            "profile": "release", "quantile_rule": "nearest-rank: sorted[ceil(0.95*n)-1]",
            "clock": "std::time::Instant; elapsed integer nanoseconds",
            "cache_semantics": "warm repeats after untimed warmup; first-call fixtures already touched by creation/capture/rename; no OS-cold claim",
            "scope": "native component only; excludes navigation and asynchronous sidecar persistence",
            "budget": {"timeout_ns": budget.timeout().as_nanos() as u64,
                "max_entries": budget.max_entries(), "max_depth": budget.max_depth(),
                "max_missing_ancestors": budget.max_missing_ancestors()},
            "all_explicit_port_calls_including_untimed_setup_and_validation": {
                "capture": port.capture_calls, "resolve": port.resolve_calls},
            "cases": cases
        }))?
    );
    Ok(())
}
