use std::{fs, io::Write, process::Command};

// macOS refuses to create a name that is not UTF-8.
#[cfg(any(target_os = "linux", windows))]
#[test]
fn diff_does_not_read_the_display_alias_of_a_native_file() {
    use std::ffi::OsString;

    #[cfg(unix)]
    let name = {
        use std::os::unix::ffi::OsStringExt;
        OsString::from_vec(b"left\xff.txt".to_vec())
    };
    #[cfg(windows)]
    let name = {
        use std::os::windows::ffi::OsStringExt;
        let mut name: Vec<_> = "left".encode_utf16().collect();
        name.push(0xd800);
        name.extend(".txt".encode_utf16());
        OsString::from_wide(&name)
    };

    let dir = tempfile::tempdir().expect("fixture directory");
    let left = dir.path().join(&name);
    let right = dir.path().join("right.txt");
    fs::write(&left, "native\n").expect("native file");
    fs::write(dir.path().join(name.to_string_lossy().as_ref()), "alias\n").expect("display alias");
    fs::write(&right, "right\n").expect("right file");
    let output = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .arg("diff")
        .arg(left)
        .arg(right)
        .arg("--json")
        .output()
        .expect("run quickthorn-cli diff");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let answer: serde_json::Value = serde_json::from_slice(&output.stdout).expect("diff JSON");
    assert_eq!(answer["window"]["rows"][0]["left"]["text"], "native");
    assert_eq!(answer["window"]["rows"][0]["right"]["text"], "right");
}

#[test]
fn diff_reports_aligned_text_and_hunk_targets() {
    let dir = tempfile::tempdir().expect("fixture directory");
    let left = dir.path().join("left.txt");
    let right = dir.path().join("right.txt");
    fs::write(&left, "top\nbefore\nanchor\nlast-left\n").expect("left file");
    fs::write(&right, "top\nafter\nanchor\nlast-right\n").expect("right file");
    let output = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .arg("diff")
        .arg(left)
        .arg(right)
        .args(["--offset", "1", "--len", "1", "--json"])
        .output()
        .expect("run quickthorn-cli diff");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let answer: serde_json::Value = serde_json::from_slice(&output.stdout).expect("diff JSON");
    assert_eq!(answer["hunk_count"], 2);
    assert_eq!(answer["next_hunk"], 3);
    let rows = answer["window"]["rows"].as_array().expect("text rows");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["left"]["text"], "before");
    assert_eq!(rows[0]["right"]["text"], "after");
}

#[test]
fn diff_reads_an_archive_member_and_applies_text_options() {
    let dir = tempfile::tempdir().expect("fixture directory");
    let archive = dir.path().join("left.zip");
    let mut zip = zip::ZipWriter::new(fs::File::create(&archive).expect("archive"));
    zip.start_file(
        "nested/left.txt",
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
    )
    .expect("archive member");
    zip.write_all(b"First  \nleft\n").expect("member content");
    zip.finish().expect("finish archive");
    let right = dir.path().join("right.txt");
    fs::write(&right, "first\nright\n").expect("local text");

    let output = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .arg("diff")
        .arg(archive)
        .arg(right)
        .args([
            "--left-member",
            "nested/left.txt",
            "--ignore-whitespace",
            "--ignore-case",
            "--json",
        ])
        .output()
        .expect("run quickthorn-cli diff");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let answer: serde_json::Value = serde_json::from_slice(&output.stdout).expect("diff JSON");
    let rows = answer["window"]["rows"].as_array().expect("text rows");
    assert_eq!(answer["hunk_count"], 1);
    assert_eq!(rows[0]["left"]["text"], "First  ");
    assert!(rows[0]["hunk"].is_null());
    assert_eq!(rows[1]["left"]["text"], "left");
    assert_eq!(rows[1]["right"]["text"], "right");
    assert_eq!(rows[1]["hunk"], 1);
}

#[test]
fn diff_reports_absolute_binary_offsets_including_the_longer_tail() {
    let dir = tempfile::tempdir().expect("fixture directory");
    let left = dir.path().join("left.bin");
    let right = dir.path().join("right.bin");
    fs::write(&left, [0, 1, 2, 3]).expect("left bytes");
    fs::write(&right, [0, 1, 7, 3, 4]).expect("right bytes");
    let output = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .arg("diff")
        .arg(left)
        .arg(right)
        .args(["--offset", "2", "--len", "1", "--json"])
        .output()
        .expect("run quickthorn-cli diff");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let answer: serde_json::Value = serde_json::from_slice(&output.stdout).expect("diff JSON");
    assert_eq!(answer["mode"], "binary");
    assert_eq!(answer["different_bytes"], 2);
    let rows = answer["window"]["rows"].as_array().expect("binary rows");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["offset"], 2);
    assert_eq!(rows[0]["left"], serde_json::json!([2, 3]));
    assert_eq!(rows[0]["right"], serde_json::json!([7, 3, 4]));
    assert_eq!(rows[0]["different_offsets"], serde_json::json!([2, 4]));
}
