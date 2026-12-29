use super::{
    linux::{discover_tool, mount_filesystem, Prunes},
    process::{stream_query, CandidateStream, PipedChild},
    BackendId, CoverageReason, IndexError, QueryEnd, RootCoverage, UnavailableReason, BATCH_SIZE,
};
use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

const CONFIG: &str = include_str!("fixtures/updatedb.conf");
const MOUNTS: &str = include_str!("fixtures/mountinfo.txt");
const OUTPUT: &[u8] = b"/home/plan.txt\0/home/multi\nline.txt\0/home/.hidden\0/home-other/miss\0";

#[test]
fn locate_prune_config_matches_path_components_and_the_innermost_filesystem() {
    let rules = Prunes::parse(CONFIG);
    let omissions = rules.omissions();
    for expected in ["/mnt", "tmpfs", ".git"] {
        assert!(omissions
            .as_slice()
            .iter()
            .any(|note| note.contains(expected)));
    }
    assert_eq!(
        rules.coverage(Path::new("/mnt/data"), Some("ext4")),
        RootCoverage::NotCovered {
            reason: CoverageReason::PrunedPath("/mnt".into())
        },
    );
    assert_eq!(
        rules.coverage(Path::new("/mnt-data/.git/objects"), Some("ext4")),
        RootCoverage::NotCovered {
            reason: CoverageReason::PrunedName(".git".into())
        },
    );
    assert_eq!(
        rules.coverage(Path::new("/mnt-data"), Some("ext4")),
        RootCoverage::Covered,
    );
    let root = Path::new("/home/User Files/new");
    assert_eq!(mount_filesystem(MOUNTS, root), Some("tmpfs"));
    assert_eq!(
        rules.coverage(root, mount_filesystem(MOUNTS, root)),
        RootCoverage::NotCovered {
            reason: CoverageReason::PrunedFilesystem("tmpfs".into())
        },
    );
    assert_eq!(
        mount_filesystem(MOUNTS, Path::new("/home/User Files extra")),
        Some("ext4")
    );
}

#[test]
fn locate_discovery_prefers_plocate_and_checks_the_locate_version() {
    let lookup = |path: &Path| match (
        path.parent().unwrap(),
        path.file_name().unwrap().to_str().unwrap(),
    ) {
        (dir, "locate") if dir == Path::new("/usr/bin") => {
            Ok(Some("BusyBox locate 1.0".to_owned()))
        }
        (dir, "locate") if dir == Path::new("/usr/local/bin") => {
            Ok(Some("mlocate 0.26".to_owned()))
        }
        (dir, "plocate") if dir == Path::new("/bin") => Ok(Some("plocate 1.1.25".to_owned())),
        _ => Ok(None),
    };
    let tool = discover_tool(lookup).unwrap();
    assert_eq!(tool.backend, BackendId::Plocate);
    assert_eq!(tool.version, "plocate 1.1.25");
    assert_eq!(tool.executable, Path::new("/bin/plocate"));
    let tool = discover_tool(|path| {
        if path.file_name().unwrap() == "locate" {
            lookup(path)
        } else {
            Ok(None)
        }
    })
    .unwrap();
    assert_eq!(tool.backend, BackendId::Mlocate);
    assert_eq!(tool.executable, Path::new("/usr/local/bin/locate"));
    assert_eq!(
        discover_tool(|_| Ok(Some("BusyBox locate 1.0".to_owned()))).unwrap_err(),
        UnavailableReason::UnsupportedVersion,
    );
}

#[test]
fn locate_output_keeps_embedded_newlines_and_filters_root_components() {
    let cancel = AtomicBool::new(false);
    let mut batches = Vec::new();
    let mut sink = |batch| batches.push(batch);
    let mut stream = CandidateStream::new(Path::new("/home"), OUTPUT.len(), &mut sink, &cancel);
    for chunk in OUTPUT.chunks(7) {
        assert_eq!(stream.push(chunk).unwrap(), None);
    }
    stream.finish().unwrap();
    assert_eq!(
        batches.into_iter().flatten().collect::<Vec<_>>(),
        [
            PathBuf::from("/home/plan.txt"),
            PathBuf::from("/home/multi\nline.txt"),
            PathBuf::from("/home/.hidden"),
        ]
    );
}

#[test]
fn locate_output_rejects_truncated_or_nonabsolute_records() {
    let cancel = AtomicBool::new(false);
    let mut sink = |_| panic!("unexpected candidate");
    let mut stream = CandidateStream::new(Path::new("/"), OUTPUT.len(), &mut sink, &cancel);
    assert!(matches!(
        stream.push(b"relative.txt\0"),
        Err(IndexError::InvalidOutput(_))
    ));
    let mut stream = CandidateStream::new(Path::new("/"), OUTPUT.len(), &mut sink, &cancel);
    stream.push(b"/home/cut-off").unwrap();
    assert!(matches!(stream.finish(), Err(IndexError::InvalidOutput(_))));
}

#[test]
fn locate_output_uses_the_extra_record_only_to_report_overflow() {
    let records = [b"/root/item\0".as_slice()].repeat(BATCH_SIZE + 3);
    let limit = records.len() - 1;
    let cancel = AtomicBool::new(false);
    let mut batches = Vec::new();
    let mut sink = |batch: Vec<PathBuf>| batches.push(batch.len());
    let mut stream = CandidateStream::new(Path::new("/root"), limit, &mut sink, &cancel);
    assert_eq!(
        stream.push(&records.concat()).unwrap(),
        Some(QueryEnd::LimitReached)
    );
    assert_eq!(batches.iter().sum::<usize>(), limit);
    assert!(batches.iter().all(|count| *count <= BATCH_SIZE));
}

#[test]
fn long_running_child() {
    if std::env::var_os("QUICKTHORN_NAME_INDEX_CHILD").is_some() {
        thread::sleep(Duration::from_secs(30));
    }
}

#[test]
fn locate_cancellation_kills_and_reaps_the_child() {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--exact",
            "name_index::linux_tests::long_running_child",
            "--nocapture",
        ])
        .env("QUICKTHORN_NAME_INDEX_CHILD", "1");
    let mut process = PipedChild::spawn(&mut command).unwrap();
    assert!(process.reaped_status().is_none());
    let cancel = AtomicBool::new(true);
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut sink = |_| panic!("cancelled stream must not deliver a batch");
    let stream = CandidateStream::new(Path::new("/home"), OUTPUT.len(), &mut sink, &cancel);
    assert_eq!(
        stream_query(&mut process, stream, deadline, true).unwrap(),
        QueryEnd::Cancelled
    );
    assert!(
        process.reaped_status().is_some(),
        "the child must be reaped before returning"
    );
}

#[test]
fn locate_output_stops_between_batches_when_the_sink_cancels() {
    let records = [b"/root/item\0".as_slice()].repeat(BATCH_SIZE + 1);
    let cancel = AtomicBool::new(false);
    let mut paths = Vec::new();
    let mut sink = |batch: Vec<PathBuf>| {
        paths.extend(batch);
        cancel.store(true, Ordering::Release);
    };
    let mut stream = CandidateStream::new(Path::new("/root"), records.len(), &mut sink, &cancel);
    assert_eq!(
        stream.push(&records.concat()).unwrap(),
        Some(QueryEnd::Cancelled)
    );
    assert_eq!(paths.len(), BATCH_SIZE);
}

#[test]
fn locate_out_of_root_records_do_not_spend_the_candidate_budget() {
    let expected = [
        PathBuf::from("/root/first"),
        PathBuf::from("/root/nested/last"),
    ];
    let limit = expected.len();
    let mut output = b"/root-other/item\0".repeat(limit + 1);
    output.extend_from_slice(b"/root/first\0/root/nested/last\0");

    // Feed the fixture through a real child pipe so the assertion covers EOF.
    #[cfg(windows)]
    let mut command = {
        let bytes = output
            .iter()
            .map(u8::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let mut command = Command::new("powershell.exe");
        command.args(["-NoProfile", "-NonInteractive", "-Command"]).arg(format!(
            "$bytes = [byte[]]({bytes}); [Console]::OpenStandardOutput().Write($bytes, 0, $bytes.Length)"
        ));
        command
    };
    #[cfg(not(windows))]
    let mut command = {
        let bytes: String = output.iter().map(|byte| format!("\\0{byte:03o}")).collect();
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "printf '%b' \"$1\"", "fixture", &bytes]);
        command
    };
    let mut process = PipedChild::spawn(&mut command).unwrap();
    let cancel = AtomicBool::new(false);
    let mut paths = Vec::new();
    let mut sink = |batch| paths.extend(batch);
    let stream = CandidateStream::new(Path::new("/root"), limit, &mut sink, &cancel);
    assert_eq!(
        stream_query(
            &mut process,
            stream,
            Instant::now() + Duration::from_secs(5),
            true
        )
        .unwrap(),
        QueryEnd::Exhausted
    );
    assert_eq!(paths, expected);
}

#[test]
fn locate_query_leaves_the_limit_to_the_stream_and_uses_utf8_for_single_characters() {
    for version in ["plocate fixture", "mlocate fixture"] {
        let tool = discover_tool(|_| Ok(Some(version.to_owned()))).unwrap();
        let pattern = "a?a";
        let command = tool.query_command(pattern);
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(&args[2..], ["-0", "-i", "-b", "--", pattern]);
        assert!(command.get_envs().any(|(key, value)| {
            key == "LC_ALL" && value.is_some_and(|locale| locale == "C.UTF-8")
        }));
    }
}
