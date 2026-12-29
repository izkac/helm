//! Measurement-only native LocalProvider lane; no wall-clock acceptance gate.
use std::cell::RefCell;
use std::io::Write;
use std::path::Path;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use quickthorn_core::project_discovery::{discover_project, snapshot_from_discovery};
use quickthorn_vfs::{
    Capabilities, ListOptions, ListingStream, LocalProvider, Metadata, ProviderKind, ReadHandle,
    VPath, VfsProvider,
};
use serde::Serialize;
use serde_json::{json, Value};

type MeasurementResult<T> = Result<T, Box<dyn std::error::Error>>;

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Work {
    metadata_paths: Vec<String>,
    read_limits: Vec<usize>,
    read_bytes: Vec<usize>,
    other_calls: usize,
}

// This wrapper is used only AFTER each timed scan. Timings use LocalProvider
// directly, without instrumentation, parsing shortcuts or application caches.
struct CountedLocal<'a> {
    local: &'a LocalProvider,
    work: RefCell<Work>,
}

impl VfsProvider for CountedLocal<'_> {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            metadata_no_follow: true,
            read_bounded_no_follow: true,
            ..Capabilities::default()
        }
    }

    fn metadata_no_follow(&self, path: &VPath) -> quickthorn_vfs::Result<Metadata> {
        self.work.borrow_mut().metadata_paths.push(path.display());
        self.local.metadata_no_follow(path)
    }

    fn read_bounded_no_follow(
        &self,
        path: &VPath,
        limit: usize,
    ) -> quickthorn_vfs::Result<Vec<u8>> {
        self.work.borrow_mut().read_limits.push(limit);
        let bytes = self.local.read_bounded_no_follow(path, limit)?;
        self.work.borrow_mut().read_bytes.push(bytes.len());
        Ok(bytes)
    }

    fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<Metadata> {
        self.work.borrow_mut().other_calls += 1;
        self.local.metadata(path)
    }

    fn list(&self, path: &VPath, opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
        self.work.borrow_mut().other_calls += 1;
        self.local.list(path, opts)
    }

    fn read(&self, path: &VPath) -> quickthorn_vfs::Result<ReadHandle> {
        self.work.borrow_mut().other_calls += 1;
        self.local.read(path)
    }
}

fn require(condition: bool, message: &str) -> MeasurementResult<()> {
    if condition {
        Ok(())
    } else {
        Err(message.into())
    }
}

fn measure(out: &Path, samples: usize) -> MeasurementResult<Value> {
    require(!out.exists(), "Refuse to overwrite previous measurements")?;
    require(samples > 0, "Need at least one sample")?;
    std::fs::create_dir_all(out)?;
    // Resolve the harness output directory once, outside every timed scan.
    // Windows verbatim paths cannot contain the test runner's `../..` root.
    let out = std::fs::canonicalize(out)?;
    let mut journal = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(out.join("raw.jsonl"))?;
    let started = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
    let mut cases = Vec::new();
    // The active folder is examined first. d00 is folder 32, not 32 parents
    // above it; the provider/filesystem root is outside the walk.
    let folders: Vec<_> = (0..32)
        .scan(String::new(), |prefix, index| {
            prefix.push_str(&format!("/d{index:02}"));
            Some(prefix.clone())
        })
        .collect();
    let active = VPath::parse(folders.last().ok_or("missing active folder")?)?;
    let mut document = String::from("version = 1\n");
    for index in 0..100 {
        document.push_str(&format!(
            "\n[[place]]\nlabel = \"Measured {index:03}\"\ntarget = \"target{index:03}\"\n"
        ));
    }
    for name in [
        "present-full-probes",
        "absent-full-probes",
        "absent-no-quickthorn",
    ] {
        let present = name == "present-full-probes";
        let full = name != "absent-no-quickthorn";
        let expected_probes: Vec<_> = folders
            .iter()
            .rev()
            .flat_map(|folder| {
                let mut paths = vec![format!("{folder}/.quickthorn")];
                if full {
                    paths.push(format!("{folder}/.quickthorn/places.toml"));
                }
                paths
            })
            .collect();
        let mut raw = Vec::new();
        for index in 0..samples {
            let fixture = out.join("fixtures").join(name).join(format!("{index:02}"));
            for folder in &folders {
                let native = fixture.join(folder.trim_start_matches('/'));
                std::fs::create_dir_all(if full {
                    native.join(".quickthorn")
                } else {
                    native
                })?;
            }
            if present {
                std::fs::write(fixture.join("d00/.quickthorn/places.toml"), &document)?;
            }
            // A distinct project just beyond the permitted walk must not leak
            // into either absent result or replace the boundary project.
            std::fs::create_dir_all(fixture.join(".quickthorn"))?;
            std::fs::write(
                fixture.join(".quickthorn/places.toml"),
                "version = 1\n[[place]]\nlabel = \"Outside walk\"\ntarget = \".\"\n",
            )?;
            let local = LocalProvider::new(fixture.clone());
            let start = Instant::now();
            let found = discover_project(&local, &active, ProviderKind::Local, &[]);
            let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
            let snapshot = snapshot_from_discovery(found);
            let counted = CountedLocal {
                local: &local,
                work: RefCell::default(),
            };
            let replay = snapshot_from_discovery(discover_project(
                &counted,
                &active,
                ProviderKind::Local,
                &[],
            ));
            let work = counted.work.into_inner();
            let row = json!({
                "scenario": name, "index": index, "fixture": fixture,
                "activeLogical": active.display(), "elapsedMs": elapsed_ms,
                "measuredAtUnixMs": SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis(),
                "status": snapshot.state.status, "root": snapshot.state.root,
                "entryCount": snapshot.entries.len(),
                "firstEntry": snapshot.entries.first(), "lastEntry": snapshot.entries.last(),
                "work": {
                    "folders": work.metadata_paths.iter().filter(|path| path.ends_with("/.quickthorn")).count(),
                    "metadataNoFollow": work.metadata_paths.len(), "boundedReads": work.read_limits.len(),
                    "otherCalls": work.other_calls, "readLimits": work.read_limits,
                    "readBytes": work.read_bytes, "metadataPaths": work.metadata_paths,
                    "method": "separate untimed replay through forwarding LocalProvider counters"
                }
            });
            writeln!(journal, "{row}")?;
            journal.flush()?;
            require(snapshot == replay, "timed scan and counted replay disagree")?;
            require(
                work.metadata_paths == expected_probes,
                "wrong folder order or probe count",
            )?;
            require(
                work.other_calls == 0,
                "unexpected ordinary provider operation",
            )?;
            require(
                work.read_limits == if present { vec![65_536] } else { vec![] },
                "wrong bounded read count/limit",
            )?;
            require(
                work.read_bytes
                    == if present {
                        vec![document.len()]
                    } else {
                        vec![]
                    },
                "wrong bytes read",
            )?;
            require(
                snapshot.entries.len() == if present { 100 } else { 0 },
                "wrong parsed entry count",
            )?;
            require(
                serde_json::to_value(snapshot.state.status)?
                    == if present { "active" } else { "none" },
                "wrong discovery status",
            )?;
            if present {
                require(
                    snapshot.state.root.as_ref().map(|root| root.as_str()) == Some("/d00"),
                    "wrong boundary root",
                )?;
                for (index, entry) in snapshot.entries.iter().enumerate() {
                    require(
                        entry.label == format!("Measured {index:03}")
                            && entry.relative_target == format!("target{index:03}"),
                        "wrong parsed content",
                    )?;
                }
            }
            raw.push(row);
        }
        let mut sorted: Vec<_> = raw
            .iter()
            .filter_map(|row| row["elapsedMs"].as_f64())
            .collect();
        sorted.sort_by(f64::total_cmp);
        let p95 = sorted[(samples * 95).div_ceil(100) - 1];
        cases.push(json!({ "name": name, "raw": raw, "sampleCount": samples,
            "p95Ms": p95, "minMs": sorted[0], "maxMs": sorted[samples - 1],
            "goalMs": 10, "goalMet": p95 <= 10.0 }));
    }
    let result = json!({
        "startedAtUnixMs": started, "finishedAtUnixMs": SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis(),
        "profile": if cfg!(debug_assertions) { "debug/unoptimized" } else { "release/optimized" },
        "timer": "Rust std::time::Instant; discover_project entry through return, including strict LocalProvider I/O and TOML validation; excludes fixture creation, provider construction, snapshot projection, counter replay, worker queue/publication and process startup",
        "cache": "Fresh provider and disjoint filesystem fixture for every scan; production synchronous walker has no discovery cache. Files created immediately before scan: OS/device caches UNCONTROLLED and likely warm. No OS flush, physically-cold claim or tuning.",
        "depth": "32 examined folders including active d31 through d00, excluding provider/filesystem root; present file at folder 32; an outside-walk sentinel is never returned",
        "percentileMethod": "nearest rank sorted[ceil(n * 0.95) - 1]; all samples retained",
        "changedP1Gates": false, "cases": cases
    });
    std::fs::write(
        out.join("cold-discovery.json"),
        serde_json::to_string_pretty(&result)? + "\n",
    )?;
    Ok(result)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out = std::env::args_os()
        .nth(1)
        .ok_or("Pass a new output directory")?;
    let result = measure(Path::new(&out), 21)?;
    println!("{}", serde_json::to_string(&result)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_10_2_native_depth32_records_real_results_and_exact_work() {
        let out = std::env::current_dir()
            .expect("cwd")
            .join("../../.tmp")
            .join(format!(
                "project-places-measure-test-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .expect("time")
                    .as_nanos()
            ));
        let result = measure(&out, 3).expect("real native depth-32 measurements must be collected");
        let cases = result["cases"].as_array().expect("cases");
        assert_eq!(cases.len(), 3);
        for case in cases {
            let rows = case["raw"].as_array().expect("raw measurements");
            assert_eq!(rows.len(), 3);
            let mut times: Vec<_> = rows
                .iter()
                .map(|row| row["elapsedMs"].as_f64().expect("time"))
                .collect();
            times.sort_by(f64::total_cmp);
            assert_eq!(case["p95Ms"].as_f64(), times.last().copied());
            for row in rows {
                assert!(row["elapsedMs"].as_f64().expect("native time").is_finite());
                assert_eq!(row["work"]["folders"], 32);
                let present = case["name"] == "present-full-probes";
                let full_probes = case["name"] != "absent-no-quickthorn";
                assert_eq!(
                    row["work"]["metadataNoFollow"],
                    if full_probes { 64 } else { 32 }
                );
                assert_eq!(row["work"]["boundedReads"], usize::from(present));
                assert_eq!(row["work"]["otherCalls"], 0);
                assert_eq!(row["entryCount"], if present { 100 } else { 0 });
                assert_eq!(row["status"], if present { "active" } else { "none" });
                if present {
                    assert_eq!(row["work"]["readLimits"], serde_json::json!([65_536]));
                    assert_eq!(row["root"], "/d00");
                }
            }
        }
        assert!(out.join("cold-discovery.json").is_file());
        assert_eq!(
            std::fs::read_to_string(out.join("raw.jsonl"))
                .expect("raw journal")
                .lines()
                .count(),
            9
        );
    }
}
