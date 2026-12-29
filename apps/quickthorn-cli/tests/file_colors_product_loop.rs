#![allow(clippy::unwrap_used)]

use std::fs::{self, File};
use std::path::Path;
use std::process::{Command, Output};
use std::time::{Duration, SystemTime};

use serde_json::Value;

fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

fn colors(store: &Path, args: &[&str]) -> Output {
    cli()
        .arg("colors")
        .args(args)
        .arg("--file-colors-store")
        .arg(store)
        .arg("--json")
        .output()
        .unwrap()
}

fn success(output: Output) -> Output {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn json_output(output: Output) -> Value {
    serde_json::from_slice(&success(output).stdout).unwrap()
}

#[test]
fn invalid_cli_choices_report_the_loaders_diagnostic() {
    use quickthorn_api::{ApiError, ApiErrorKind};
    use quickthorn_core::file_colors::{FileColorError, FileColorStore};

    let temp = tempfile::tempdir().unwrap();
    let store = temp.path().join("file-colors.toml");
    let prefix =
        "version = 1\n[[rule]]\nid = 'archives'\nname = 'Archives'\nextensions = ['zip']\n";
    let valid = format!("{prefix}color = 'orange'\n");
    for (field, value, invalid) in [
        ("color", "cyan", format!("{prefix}color = 'cyan'\n")),
        (
            "hidden",
            "sometimes",
            format!("{valid}hidden = 'sometimes'\n"),
        ),
    ] {
        fs::write(&store, invalid).unwrap();
        let Err(FileColorError::Invalid(loader)) = FileColorStore::at(&store).read() else {
            panic!("loader must reject invalid {field}");
        };
        fs::write(&store, &valid).unwrap();
        let output = colors(&store, &["edit", "archives", &format!("--{field}"), value]);
        assert!(!output.status.success());
        let error: ApiError = serde_json::from_slice(&output.stderr)
            .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&output.stderr)));
        let ApiErrorKind::FileColorRuleInvalid { issue } = error.kind else {
            panic!("expected invalid rule error, got {error:?}");
        };
        assert_eq!(*issue, loader.as_ref().into());
        assert_eq!(issue.path, store.to_str().unwrap());
        assert_eq!(issue.rule_index, Some(1));
        assert_eq!(issue.rule_id.as_deref(), Some("archives"));
        assert_eq!(issue.field, field);
        assert_eq!(fs::read(&store).unwrap(), valid.as_bytes());
    }
}

fn assert_invalid_file_diagnostic(use_draft: bool) -> Result<(), String> {
    use quickthorn_api::{ApiError, ApiErrorKind};
    use quickthorn_core::file_colors::{FileColorError, FileColorStore};

    let temp = tempfile::tempdir().unwrap();
    let store = temp.path().join("file-colors.toml");
    let invalid = b"version = 1\n[[rule]]\nid = 'archives'\nname = 'Archives'\ncolor = 'cyan'\n";
    fs::write(&store, invalid).unwrap();
    let loader = match FileColorStore::at(&store).read() {
        Err(FileColorError::Invalid(issue)) => issue,
        result => {
            return Err(format!(
                "expected the loader to reject the colour, got {result:?}"
            ))
        }
    };
    let rules_file = store.to_str().unwrap();
    let output = if use_draft {
        let listing = temp.path().join("listing");
        fs::create_dir(&listing).unwrap();
        let absent_store = temp.path().join("unused.toml");
        colors(
            &absent_store,
            &["preview", listing.to_str().unwrap(), "--draft", rules_file],
        )
    } else {
        colors(&store, &["check", rules_file])
    };
    assert_eq!(output.status.code(), Some(1));
    let diagnostic: ApiError = serde_json::from_slice(&output.stderr)
        .map_err(|error| format!("{error}: {}", String::from_utf8_lossy(&output.stderr)))?;
    let ApiErrorKind::FileColorRuleInvalid { issue } = diagnostic.kind else {
        return Err(format!("expected invalid rule error, got {diagnostic:?}"));
    };
    assert_eq!(*issue, loader.as_ref().into());
    assert_eq!(issue.field, "color");
    assert!(issue.fix.contains("orange") && issue.fix.contains("muted"));
    assert_eq!(fs::read(&store).unwrap(), invalid);
    Ok(())
}

#[test]
fn check_reports_invalid_rules_file_as_json() -> Result<(), String> {
    assert_invalid_file_diagnostic(false)
}

#[test]
fn draft_preview_reports_invalid_rules_file_as_json() -> Result<(), String> {
    assert_invalid_file_diagnostic(true)
}

#[test]
fn preview_reports_the_load_error_from_a_broken_store() {
    let temp = tempfile::tempdir().unwrap();
    let store = temp.path().join("file-colors.toml");
    let listing = temp.path().join("listing");
    fs::create_dir(&listing).unwrap();
    fs::write(listing.join("a.zip"), b"").unwrap();
    let malformed = b"version = ]";
    fs::write(&store, malformed).unwrap();
    let listed = json_output(colors(&store, &["list"]));
    let failure = &listed["status"]["load_failed"];
    assert_eq!(failure["path"], store.to_str().unwrap());
    let preview = json_output(colors(&store, &["preview", listing.to_str().unwrap()]));
    assert_eq!(preview["file_colors_error"], failure["message"]);
    assert!(preview["file_colors_error"]
        .as_str()
        .unwrap()
        .contains(store.to_str().unwrap()));
    assert_eq!(preview["window"]["rows"][0]["name"], "a.zip");
    assert!(preview["window"]["rows"][0]["file_color"].is_null());
    assert_eq!(fs::read(&store).unwrap(), malformed);
}

#[test]
fn literal_comma_pattern_matches_the_whole_name() {
    let temp = tempfile::tempdir().unwrap();
    let store = temp.path().join("file-colors.toml");
    let listing = temp.path().join("listing");
    fs::create_dir(&listing).unwrap();
    let names = ["report,final.txt", "report", "final.txt"];
    for name in names {
        fs::write(listing.join(name), b"").unwrap();
    }
    let saved = json_output(colors(
        &store,
        &[
            "add",
            "--name",
            "Reports",
            "--color",
            "teal",
            "--name-pattern",
            names[0],
            "--name-pattern",
            "*.md",
        ],
    ));
    assert_eq!(
        saved["rules"][0]["names"],
        serde_json::json!([names[0], "*.md"])
    );
    let preview = json_output(colors(&store, &["preview", listing.to_str().unwrap()]));
    let rows = preview["window"]["rows"].as_array().unwrap();
    for name in names {
        let row = rows.iter().find(|row| row["name"] == name).unwrap();
        if name == names[0] {
            assert_eq!(row["file_color"]["rule_id"], saved["rules"][0]["id"]);
            assert_eq!(row["file_color"]["slot"], saved["rules"][0]["color"]);
        } else {
            assert!(row["file_color"].is_null());
        }
    }
}

#[test]
fn literal_comma_extension_matches_only_the_whole_suffix() {
    let temp = tempfile::tempdir().unwrap();
    let store = temp.path().join("file-colors.toml");
    let listing = temp.path().join("listing");
    fs::create_dir(&listing).unwrap();
    let files = [
        ("report.a,b", true),
        ("report.a", false),
        ("report.b", false),
        ("report.csv", true),
        ("report.md", true),
        ("report.txt", true),
    ];
    for (name, _) in files {
        fs::write(listing.join(name), b"").unwrap();
    }
    let saved = json_output(colors(
        &store,
        &[
            "add",
            "--name",
            "Reports",
            "--color",
            "teal",
            "--extensions",
            "csv,md",
            "--extension",
            "a,b",
            "--extension",
            "txt",
        ],
    ));
    let rule = &saved["rules"][0];
    assert_eq!(
        rule["extensions"],
        serde_json::json!(["csv", "md", "a,b", "txt"])
    );
    let preview = json_output(colors(&store, &["preview", listing.to_str().unwrap()]));
    let rows = preview["window"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), files.len());
    for (name, matches) in files {
        let row = rows.iter().find(|row| row["name"] == name).unwrap();
        if matches {
            assert_eq!(row["file_color"]["rule_id"], rule["id"], "{name}");
            assert_eq!(row["file_color"]["slot"], rule["color"], "{name}");
        } else {
            assert!(row["file_color"].is_null(), "{name}");
        }
    }
}

const ADD_ARCHIVES: &[&str] = &[
    "add",
    "--name",
    "Archives",
    "--color",
    "orange",
    "--extensions",
    "zip,7z",
];

#[test]
fn add_dry_run_and_invalid_edit_preserve_store_bytes() {
    let temp = tempfile::tempdir().unwrap();
    let store = temp.path().join("file-colors.toml");
    let original = b"version = 1\n# Preserve this comment during a dry run.\n";
    fs::write(&store, original).unwrap();
    let before = json_output(colors(&store, &["list"]));
    let mut args = ADD_ARCHIVES.to_vec();
    args.push("--dry-run");
    let draft = json_output(colors(&store, &args));
    assert_eq!(draft["rules"][0]["id"], "archives");
    assert_eq!(draft["rules"][0]["color"], "orange");
    assert_ne!(draft["revision"], before["revision"]);
    assert_eq!(fs::read(&store).unwrap(), original);

    let saved = json_output(colors(&store, ADD_ARCHIVES));
    assert_eq!(saved["revision"], draft["revision"]);
    assert_eq!(saved["rules"], draft["rules"]);
    let bytes = fs::read(&store).unwrap();
    let invalid = colors(&store, &["edit", "archives", "--newer-than", "10s"]);
    assert!(!invalid.status.success());
    let error = String::from_utf8_lossy(&invalid.stderr);
    assert!(
        error.contains("newer_than") && error.contains("1 minute"),
        "{error}"
    );
    let invalid = colors(&store, &["edit", "archives", "--color", "cyan"]);
    assert!(!invalid.status.success());
    let error = String::from_utf8_lossy(&invalid.stderr);
    for slot in [
        "red", "orange", "yellow", "green", "teal", "blue", "purple", "pink", "muted",
    ] {
        assert!(error.contains(slot), "{error}");
    }
    assert_eq!(fs::read(&store).unwrap(), bytes);
}

#[test]
fn preview_reports_stored_and_draft_matches_without_writing() {
    let temp = tempfile::tempdir().unwrap();
    let store = temp.path().join("file-colors.toml");
    let draft = temp.path().join("draft.toml");
    let listing = temp.path().join("listing");
    fs::create_dir(&listing).unwrap();
    for file in ["a.zip", "b.txt"] {
        fs::write(listing.join(file), b"").unwrap();
    }
    let stored = json_output(colors(&store, ADD_ARCHIVES));
    let draft_rule = json_output(colors(
        &draft,
        &[
            "add",
            "--name",
            "Text",
            "--color",
            "blue",
            "--extensions",
            "txt",
        ],
    ));
    let stored_bytes = fs::read(&store).unwrap();
    let draft_bytes = fs::read(&draft).unwrap();
    let preview = ["preview", listing.to_str().unwrap()];
    let window = json_output(colors(&store, &preview));
    let rows = window["window"]["rows"].as_array().unwrap();
    let [archive, text] = rows.as_slice() else {
        panic!("expected both files, got {rows:?}");
    };
    assert_eq!(archive["name"], "a.zip");
    assert_eq!(archive["file_color"]["slot"], stored["rules"][0]["color"]);
    assert_eq!(archive["file_color"]["rule_id"], stored["rules"][0]["id"]);
    assert!(text["file_color"].is_null());

    let window = json_output(colors(
        &store,
        &[
            preview[0],
            preview[1],
            "--draft",
            draft.to_str().unwrap(),
            "--offset",
            "1",
            "--len",
            "1",
        ],
    ));
    let rows = window["window"]["rows"].as_array().unwrap();
    let [text] = rows.as_slice() else {
        panic!("expected the requested file, got {rows:?}");
    };
    assert_eq!(text["name"], "b.txt");
    assert_eq!(text["file_color"]["slot"], draft_rule["rules"][0]["color"]);
    assert_eq!(text["file_color"]["rule_id"], draft_rule["rules"][0]["id"]);
    let oversized = colors(&store, &[preview[0], preview[1], "--len", "201"]);
    assert!(!oversized.status.success());
    assert!(String::from_utf8_lossy(&oversized.stderr).contains("200"));
    assert_eq!(fs::read(&store).unwrap(), stored_bytes);
    assert_eq!(fs::read(&draft).unwrap(), draft_bytes);
}

#[test]
fn rule_management_changes_order_and_requires_explicit_replacement() {
    let temp = tempfile::tempdir().unwrap();
    let store = temp.path().join("file-colors.toml");
    json_output(colors(&store, ADD_ARCHIVES));
    json_output(colors(
        &store,
        &["add", "--name", "Other", "--color", "green"],
    ));
    let edited = json_output(colors(
        &store,
        &["edit", "other", "--name", "All files", "--kind", "file"],
    ));
    assert_eq!(edited["rules"][1]["name"], "All files");
    assert_eq!(edited["rules"][1]["kind"], "file");
    let moved = json_output(colors(&store, &["move", "other", "--to", "1"]));
    assert_eq!(moved["rules"][0]["id"], "other");
    let disabled = json_output(colors(&store, &["disable", "other"]));
    assert_eq!(disabled["rules"][0]["enabled"], false);
    let enabled = json_output(colors(&store, &["enable", "other"]));
    assert_eq!(enabled["rules"][0]["enabled"], true);
    let removed = json_output(colors(&store, &["remove", "other"]));
    assert_eq!(removed["rules"].as_array().unwrap().len(), 1);
    let checked = json_output(colors(&store, &["check", store.to_str().unwrap()]));
    assert_eq!(checked["rules"], removed["rules"]);

    let malformed = b"version = ]";
    fs::write(&store, malformed).unwrap();
    let listed = json_output(colors(&store, &["list"]));
    assert!(listed["status"]["load_failed"]["message"].is_string());
    // Final review, minor 1: a refused write on a broken store is a typed JSON error.
    for refused in [colors(&store, ADD_ARCHIVES), colors(&store, &["reset"])] {
        assert!(!refused.status.success());
        let error: quickthorn_api::ApiError = serde_json::from_slice(&refused.stderr)
            .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&refused.stderr)));
        assert_eq!(
            error.kind,
            quickthorn_api::ApiErrorKind::FileColorRulesReplaceRequired
        );
        assert_eq!(error.target.as_deref(), Some(store.to_str().unwrap()));
    }
    assert_eq!(fs::read(&store).unwrap(), malformed);
    let reset = json_output(colors(&store, &["reset", "--replace"]));
    assert!(reset["rules"].as_array().unwrap().is_empty());
    assert_eq!(json_output(colors(&store, &["list"]))["status"], "loaded");
}

#[test]
fn ls_json_reports_matches_and_preserves_browsing_with_a_broken_store() {
    let temp = tempfile::tempdir().unwrap();
    let listing = temp.path().join("listing");
    let store = temp.path().join("file-colors.toml");
    fs::create_dir(&listing).unwrap();
    let day = Duration::from_secs(86_400);
    let now = SystemTime::now();
    let big = 2 * 1024 * 1024 * 1024;
    let files = [
        ("a.zip", 1, now - 60 * day),
        ("b-large.bin", big, now - day),
        ("c-recent.txt", 1, now),
        ("d-old.txt", 1, now - 60 * day),
        ("e-unmatched.txt", 1, now - day),
    ];
    for (name, size, modified) in files {
        let file = File::create(listing.join(name)).unwrap();
        #[cfg(windows)]
        if size == big {
            windows_sparse::mark_sparse(&file).unwrap();
            assert_sparse_on_windows(&file);
        }
        file.set_len(size).unwrap();
        #[cfg(windows)]
        if size == big {
            let allocated = windows_sparse::allocated_size(&file).unwrap();
            assert!(
                allocated < 1024 * 1024,
                "sparse fixture allocated {allocated} bytes"
            );
        }
        file.set_modified(modified).unwrap();
    }

    let ls = |json: bool| {
        let mut cmd = cli();
        cmd.arg("ls")
            .arg(&listing)
            .arg("--file-colors-store")
            .arg(&store);
        if json {
            cmd.arg("--json");
        }
        cmd.output().unwrap()
    };
    // Capture the real text listing while the store is absent.
    let before = success(ls(false)).stdout;
    let mut expected = Vec::new();
    for (name, args) in [
        (files[0].0, ADD_ARCHIVES),
        (
            files[1].0,
            &[
                "add",
                "--name",
                "Large files",
                "--color",
                "blue",
                "--min-size",
                "2GiB",
            ],
        ),
        (
            files[2].0,
            &[
                "add",
                "--name",
                "Recent",
                "--color",
                "green",
                "--newer-than",
                "1h",
            ],
        ),
        (
            files[3].0,
            &[
                "add",
                "--name",
                "Old",
                "--color",
                "muted",
                "--older-than",
                "30d",
            ],
        ),
    ] {
        let saved = json_output(colors(&store, args));
        let rule = saved["rules"].as_array().unwrap().last().unwrap();
        expected.push((
            name,
            serde_json::json!({"slot": rule["color"], "rule_id": rule["id"]}),
        ));
    }
    expected.push((files[4].0, Value::Null));
    let rules = fs::read(&store).unwrap();

    let window = json_output(ls(true));
    assert_eq!(window["total"], files.len());
    assert_eq!(window["complete"], true);
    assert!(window["generation"].is_u64());
    assert!(window["file_colors_recheck_at"].is_i64());
    assert!(window["file_colors_error"].is_null());
    let rows = window["rows"].as_array().unwrap();
    assert_eq!(rows.len(), expected.len());
    for (row, (name, color)) in rows.iter().zip(expected) {
        assert_eq!(row["name"], name);
        let (_, size, _) = files.iter().find(|(file, ..)| *file == name).unwrap();
        assert_eq!(row["size"], *size);
        assert_eq!(row["is_parent"], false);
        assert_eq!(row["file_color"], color, "{name}");
    }
    assert_eq!(success(ls(false)).stdout, before);
    assert_eq!(fs::read(&store).unwrap(), rules);

    let malformed = b"version = ]";
    fs::write(&store, malformed).unwrap();
    let window = json_output(ls(true));
    assert_eq!(window["total"], files.len());
    let error = window["file_colors_error"].as_str().unwrap();
    assert!(
        error.contains("file-colors.toml") && error.contains("TOML"),
        "{error}"
    );
    let rows = window["rows"].as_array().unwrap();
    assert_eq!(rows.len(), files.len());
    for (row, (name, ..)) in rows.iter().zip(files) {
        assert_eq!(row["name"], name);
        assert_eq!(row["is_parent"], false);
        assert!(row["file_color"].is_null());
    }
    assert_eq!(fs::read(&store).unwrap(), malformed);
}

#[cfg(windows)]
fn assert_sparse_on_windows(file: &File) {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_SPARSE_FILE: u32 = 0x200;
    assert_ne!(
        file.metadata().unwrap().file_attributes() & FILE_ATTRIBUTE_SPARSE_FILE,
        0,
        "mark the fixture sparse before extending it"
    );
}

#[cfg(windows)]
mod windows_sparse {
    use std::ffi::c_void;
    use std::fs::File;
    use std::io;
    use std::os::windows::io::{AsRawHandle, RawHandle};
    use std::ptr;

    const FSCTL_SET_SPARSE: u32 = 0x0009_00c4;
    const FILE_STANDARD_INFO_CLASS: i32 = 1;

    // FILE_STANDARD_INFO from WinBase.h with Win32 BOOLEAN fields.
    #[repr(C)]
    #[derive(Default)]
    struct FileStandardInfo {
        allocation_size: i64,
        end_of_file: i64,
        number_of_links: u32,
        delete_pending: u8,
        directory: u8,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn DeviceIoControl(
            file: RawHandle,
            control_code: u32,
            input: *const c_void,
            input_size: u32,
            output: *mut c_void,
            output_size: u32,
            bytes_returned: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;

        fn GetFileInformationByHandleEx(
            file: RawHandle,
            class: i32,
            info: *mut FileStandardInfo,
            info_size: u32,
        ) -> i32;
    }

    pub(super) fn mark_sparse(file: &File) -> io::Result<()> {
        let mut bytes_returned = 0;
        // SAFETY: file owns the live synchronous handle. FSCTL_SET_SPARSE
        // accepts null input and output buffers when setting the flag.
        let ok = unsafe {
            DeviceIoControl(
                file.as_raw_handle(),
                FSCTL_SET_SPARSE,
                ptr::null(),
                0,
                ptr::null_mut(),
                0,
                &mut bytes_returned,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub(super) fn allocated_size(file: &File) -> io::Result<u64> {
        let mut info = FileStandardInfo::default();
        // SAFETY: file owns the live handle and the writable buffer has the
        // layout and size expected by the FileStandardInfo information class.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FILE_STANDARD_INFO_CLASS,
                &mut info,
                std::mem::size_of::<FileStandardInfo>() as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        u64::try_from(info.allocation_size)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }
}
