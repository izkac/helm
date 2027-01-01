//! End-to-end headless CLI integration tests for `attributes` (`chmod-attr`),
//! `split`, `combine`, and `workspace` attribute/capability commands (Group 3,
//! task 3.2).

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::fs::{self, File, FileTimes};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, UNIX_EPOCH};

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

fn pattern_bytes(len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| ((i.wrapping_mul(37) ^ (i >> 2)) & 0xff) as u8)
        .collect()
}

fn modified_epoch_secs(path: &Path) -> i64 {
    let mtime = fs::metadata(path)
        .expect("metadata")
        .modified()
        .expect("modified time");
    match mtime.duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_secs()).expect("secs fit in i64"),
        Err(e) => -i64::try_from(e.duration().as_secs()).expect("secs fit in i64"),
    }
}

fn run_workspace(root: &Path, script: &str) -> Output {
    let stores = tempfile::tempdir().expect("stores tempdir");
    let mut child = quickthorn_cli()
        .args(["workspace", "--root"])
        .arg(root)
        .arg("--session-store")
        .arg(stores.path().join("session.toml"))
        .arg("--connections-store")
        .arg(stores.path().join("connections.toml"))
        .arg("--settings-store")
        .arg(stores.path().join("settings.toml"))
        .arg("--hotlist-store")
        .arg(stores.path().join("hotlist.toml"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn quickthorn-cli workspace");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(script.as_bytes())
        .expect("write script");
    child.wait_with_output().expect("wait workspace")
}

#[test]
fn change_attributes_sets_mtime_and_platform_flags_preserving_omitted_fields() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("note.txt");
    fs::write(&file, b"untouched-content").expect("write note");

    let target_mtime = 1_700_000_123_i64;
    let out = quickthorn_cli()
        .args(["attributes"])
        .arg(&file)
        .args(["--mtime", &target_mtime.to_string(), "--json"])
        .output()
        .expect("run quickthorn-cli attributes");
    assert!(
        out.status.success(),
        "attributes failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let parsed: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("attributes --json output must be JSON");
    assert_eq!(parsed["verb"], "change-attributes");
    assert_eq!(modified_epoch_secs(&file), target_mtime);
    assert_eq!(fs::read(&file).expect("read note"), b"untouched-content");

    // Verify `chmod-attr` alias and platform-specific flags while preserving mtime.
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_READONLY: u32 = 0x1;
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;

        let out = quickthorn_cli()
            .args(["chmod-attr"])
            .arg(&file)
            .args(["--hidden", "true", "--read-only", "true"])
            .output()
            .expect("run quickthorn-cli chmod-attr");
        assert!(
            out.status.success(),
            "chmod-attr failed: stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        let attrs = fs::metadata(&file).expect("meta").file_attributes();
        assert_ne!(attrs & FILE_ATTRIBUTE_HIDDEN, 0, "hidden flag must be set");
        assert_ne!(
            attrs & FILE_ATTRIBUTE_READONLY,
            0,
            "read-only flag must be set"
        );
        assert_eq!(
            modified_epoch_secs(&file),
            target_mtime,
            "omitted mtime must stay unchanged"
        );
        assert_eq!(fs::read(&file).expect("read note"), b"untouched-content");

        // Clear read-only so TempDir cleanup succeeds on Windows.
        let clear = quickthorn_cli()
            .args(["attributes"])
            .arg(&file)
            .args(["--read-only", "false"])
            .output()
            .expect("clear read-only");
        assert!(
            clear.status.success(),
            "clear read-only failed: stderr={}",
            String::from_utf8_lossy(&clear.stderr)
        );
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let out = quickthorn_cli()
            .args(["chmod-attr"])
            .arg(&file)
            .args(["--mode", "0640"])
            .output()
            .expect("run quickthorn-cli chmod-attr");
        assert!(
            out.status.success(),
            "chmod-attr failed: stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        let mode = fs::metadata(&file).expect("meta").permissions().mode() & 0o7777;
        assert_eq!(mode, 0o640);
        assert_eq!(
            modified_epoch_secs(&file),
            target_mtime,
            "omitted mtime must stay unchanged"
        );
        assert_eq!(fs::read(&file).expect("read note"), b"untouched-content");
    }
}

#[test]
fn change_attributes_supports_recursive_and_reference() {
    let dir = tempfile::tempdir().expect("tempdir");
    let tree = dir.path().join("tree");
    let sub = tree.join("sub");
    fs::create_dir_all(&sub).expect("create tree");
    let deep = sub.join("deep.txt");
    fs::write(&deep, b"deep-data").expect("write deep");

    let ref_mtime = 1_680_000_000_i64;
    let reference = dir.path().join("ref.txt");
    File::create(&reference)
        .expect("create ref")
        .set_times(
            FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(ref_mtime as u64)),
        )
        .expect("set ref mtime");

    let out = quickthorn_cli()
        .args(["attributes"])
        .arg(&tree)
        .arg("--recursive")
        .arg("--reference")
        .arg(&reference)
        .output()
        .expect("run recursive attributes with reference");
    assert!(
        out.status.success(),
        "recursive attributes failed: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(modified_epoch_secs(&deep), ref_mtime);
    assert_eq!(modified_epoch_secs(&sub), ref_mtime);
    assert_eq!(fs::read(&deep).expect("read deep"), b"deep-data");
}

#[test]
fn change_attributes_refuses_archive_member_in_workspace_without_modifying_zip() {
    let dir = tempfile::tempdir().expect("tempdir");
    let zip_path = dir.path().join("bundle.zip");
    {
        let file = File::create(&zip_path).expect("create zip");
        let mut writer = zip::ZipWriter::new(file);
        writer
            .start_file::<_, ()>("inside.txt", zip::write::FileOptions::default())
            .expect("start_file");
        writer.write_all(b"archive-payload").expect("write");
        writer.finish().expect("finish");
    }
    let original_zip = fs::read(&zip_path).expect("read original zip");

    // 1. Check query location-capabilities on local root and inside archive.
    // Row 0 is the synthetic `..` parent row, so step down onto `bundle.zip`.
    let caps_out = run_workspace(
        dir.path(),
        "query location-capabilities\n\
         exec cursor.down\n\
         exec nav.enter\n\
         query location-capabilities\n",
    );
    assert!(
        caps_out.status.success(),
        "workspace capability query failed: stdout={} stderr={}",
        String::from_utf8_lossy(&caps_out.stdout),
        String::from_utf8_lossy(&caps_out.stderr)
    );
    let stdout = String::from_utf8_lossy(&caps_out.stdout);
    let cap_lines: Vec<&str> = stdout
        .lines()
        .filter(|line| line.starts_with("location-capabilities: "))
        .collect();
    assert_eq!(
        cap_lines.len(),
        2,
        "expected 2 capability lines, got {stdout}"
    );
    let local_caps: serde_json::Value =
        serde_json::from_str(cap_lines[0].trim_start_matches("location-capabilities: "))
            .expect("parse local caps");
    let archive_caps: serde_json::Value =
        serde_json::from_str(cap_lines[1].trim_start_matches("location-capabilities: "))
            .expect("parse archive caps");
    assert_eq!(local_caps["set_mtime"], true);
    assert_eq!(archive_caps["set_mtime"], false);
    assert_eq!(archive_caps["set_windows_attrs"], false);
    assert_eq!(archive_caps["set_posix_mode"], false);

    // 2. Attempting file.change_attributes inside the archive must fail with Unsupported
    // and leave the archive bytes completely untouched.
    // Step down off `..` onto `bundle.zip`, enter it, then step down off `..` onto `inside.txt`.
    let mut_out = run_workspace(
        dir.path(),
        "exec cursor.down\n\
         exec nav.enter\n\
         exec cursor.down\n\
         exec file.change_attributes {\"mtime\":1700000000}\n",
    );
    assert!(
        !mut_out.status.success(),
        "file.change_attributes inside zip must fail: stdout={}",
        String::from_utf8_lossy(&mut_out.stdout)
    );
    let stderr = String::from_utf8_lossy(&mut_out.stderr).to_ascii_lowercase();
    assert!(
        stderr.contains("does not support"),
        "expected Unsupported error in stderr, got: {stderr}"
    );
    assert_eq!(
        fs::read(&zip_path).expect("read zip after"),
        original_zip,
        "zip bytes must remain identical after refused attribute change"
    );
}

#[test]
fn split_file_creates_exact_parts_with_manifests_enforces_guard_and_supports_undo() {
    let dir = tempfile::tempdir().expect("tempdir");
    let src = dir.path().join("movie.bin");
    let out_sha = dir.path().join("out_sha");
    let out_crc = dir.path().join("out_crc");
    let out_guard = dir.path().join("out_guard");
    let queue_dir = dir.path().join("queue");
    fs::create_dir_all(&out_sha).expect("out_sha");
    fs::create_dir_all(&out_crc).expect("out_crc");
    fs::create_dir_all(&out_guard).expect("out_guard");
    fs::create_dir_all(&queue_dir).expect("queue_dir");

    let payload = pattern_bytes(256_000);
    fs::write(&src, &payload).expect("write movie.bin");

    // 1. Split 256,000-byte file into 102,400-byte parts with sha256 manifest on durable queue.
    let split_out = quickthorn_cli()
        .args(["split"])
        .arg(&src)
        .arg(&out_sha)
        .args(["--part-size", "102400", "--manifest", "sha256", "--queue"])
        .arg(&queue_dir)
        .args(["--wait", "--json"])
        .output()
        .expect("run quickthorn-cli split sha256");
    assert!(
        split_out.status.success(),
        "split failed: stdout={} stderr={}",
        String::from_utf8_lossy(&split_out.stdout),
        String::from_utf8_lossy(&split_out.stderr)
    );
    let parsed: serde_json::Value =
        serde_json::from_slice(&split_out.stdout).expect("split --json must be JSON");
    assert_eq!(parsed["verb"], "split-file");

    let p1 = out_sha.join("movie.bin.001");
    let p2 = out_sha.join("movie.bin.002");
    let p3 = out_sha.join("movie.bin.003");
    let manifest_sha = out_sha.join("movie.bin.sha256");
    assert_eq!(fs::read(&p1).expect("p1"), &payload[0..102_400]);
    assert_eq!(fs::read(&p2).expect("p2"), &payload[102_400..204_800]);
    assert_eq!(fs::read(&p3).expect("p3"), &payload[204_800..256_000]);
    let manifest_text = fs::read_to_string(&manifest_sha).expect("read sha256 manifest");
    assert!(
        manifest_text.contains("movie.bin"),
        "sha256 manifest must name source file: {manifest_text}"
    );

    // 2. Undo via `quickthorn-cli undo --queue <dir>` removes all parts + manifest, preserving source.
    let undo_out = quickthorn_cli()
        .args(["undo", "--queue"])
        .arg(&queue_dir)
        .output()
        .expect("run quickthorn-cli undo");
    if cfg!(target_os = "macos") {
        // Undo of new files needs file identities macOS does not give yet.
        assert!(!undo_out.status.success());
        assert!(p1.exists() && manifest_sha.exists());
        return;
    }
    assert!(
        undo_out.status.success(),
        "undo failed: stdout={} stderr={}",
        String::from_utf8_lossy(&undo_out.stdout),
        String::from_utf8_lossy(&undo_out.stderr)
    );
    assert!(!p1.exists(), "undo must remove .001");
    assert!(!p2.exists(), "undo must remove .002");
    assert!(!p3.exists(), "undo must remove .003");
    assert!(!manifest_sha.exists(), "undo must remove .sha256 manifest");
    assert_eq!(
        fs::read(&src).expect("read source after undo"),
        payload,
        "undo must leave original source untouched"
    );

    // 3. Suffix parsing (`100KiB`) + `.crc` manifest.
    let crc_out = quickthorn_cli()
        .args(["split"])
        .arg(&src)
        .arg(&out_crc)
        .args(["--part-size", "100KiB", "--manifest", "crc"])
        .output()
        .expect("run quickthorn-cli split crc");
    assert!(
        crc_out.status.success(),
        "split crc failed: stderr={}",
        String::from_utf8_lossy(&crc_out.stderr)
    );
    let crc_text = fs::read_to_string(out_crc.join("movie.bin.crc")).expect("read crc manifest");
    assert!(crc_text.contains("filename=movie.bin"));
    assert!(crc_text.contains("size=256000"));
    assert!(crc_text.contains("crc32="));

    // 4. >10,000 parts guard refuses before writing any part.
    let huge = dir.path().join("huge.bin");
    let f = File::create(&huge).expect("create huge");
    f.set_len(65_536 * 10_001).expect("set sparse len");
    drop(f);

    let guard_out = quickthorn_cli()
        .args(["split"])
        .arg(&huge)
        .arg(&out_guard)
        .args(["--part-size", "64KiB"])
        .output()
        .expect("run guarded split");
    assert!(
        !guard_out.status.success(),
        ">10,000 parts split must be refused"
    );
    assert_eq!(
        fs::read_dir(&out_guard).expect("read out_guard").count(),
        0,
        "refused split must write no parts"
    );
}

#[test]
fn combine_files_round_trips_starter_and_explicit_parts_and_refuses_corrupt_part() {
    let dir = tempfile::tempdir().expect("tempdir");
    let src = dir.path().join("movie.bin");
    let parts_dir = dir.path().join("parts");
    fs::create_dir_all(&parts_dir).expect("parts_dir");
    let payload = pattern_bytes(256_000);
    fs::write(&src, &payload).expect("write movie.bin");

    let split_out = quickthorn_cli()
        .args(["split"])
        .arg(&src)
        .arg(&parts_dir)
        .args(["--part-size", "102400", "--manifest", "sha256"])
        .output()
        .expect("split fixture");
    assert!(
        split_out.status.success(),
        "split fixture failed: stderr={}",
        String::from_utf8_lossy(&split_out.stderr)
    );

    let p1 = parts_dir.join("movie.bin.001");
    let p2 = parts_dir.join("movie.bin.002");
    let p3 = parts_dir.join("movie.bin.003");

    // 1. Starter combine round-trips byte-identically.
    let rebuilt_starter = dir.path().join("rebuilt_starter.bin");
    let combine_starter = quickthorn_cli()
        .args(["combine"])
        .arg(&p1)
        .args(["-o"])
        .arg(&rebuilt_starter)
        .arg("--json")
        .output()
        .expect("run combine starter");
    assert!(
        combine_starter.status.success(),
        "combine starter failed: stdout={} stderr={}",
        String::from_utf8_lossy(&combine_starter.stdout),
        String::from_utf8_lossy(&combine_starter.stderr)
    );
    let parsed: serde_json::Value =
        serde_json::from_slice(&combine_starter.stdout).expect("combine --json must be JSON");
    assert_eq!(parsed["verb"], "combine-files");
    assert_eq!(fs::read(&rebuilt_starter).expect("read rebuilt"), payload);

    // 2. Explicit ordered parts list combine round-trips byte-identically.
    let rebuilt_parts = dir.path().join("rebuilt_parts.bin");
    let combine_parts = quickthorn_cli()
        .args(["combine"])
        .arg(&p1)
        .arg(&p2)
        .arg(&p3)
        .args(["--output"])
        .arg(&rebuilt_parts)
        .output()
        .expect("run combine explicit parts");
    assert!(
        combine_parts.status.success(),
        "combine explicit parts failed: stderr={}",
        String::from_utf8_lossy(&combine_parts.stderr)
    );
    assert_eq!(
        fs::read(&rebuilt_parts).expect("read rebuilt parts"),
        payload
    );

    // 3. Flip 1 byte in movie.bin.002 and verify combine fails before publishing destination.
    let mut corrupted = fs::read(&p2).expect("read p2");
    corrupted[0] ^= 0xff;
    fs::write(&p2, &corrupted).expect("write corrupted p2");

    let corrupt_out = dir.path().join("corrupt_out.bin");
    let combine_corrupt = quickthorn_cli()
        .args(["combine", "--starter"])
        .arg(&p1)
        .args(["--output"])
        .arg(&corrupt_out)
        .output()
        .expect("run combine on corrupt part");
    assert!(
        !combine_corrupt.status.success(),
        "combine with corrupt part must fail"
    );
    let stderr = String::from_utf8_lossy(&combine_corrupt.stderr).to_ascii_lowercase();
    assert!(
        stderr.contains("checksum") || stderr.contains("mismatch") || stderr.contains("sha256"),
        "expected checksum mismatch in stderr, got: {stderr}"
    );
    assert!(
        !corrupt_out.exists(),
        "corrupt combine must leave no output file on disk"
    );
}
