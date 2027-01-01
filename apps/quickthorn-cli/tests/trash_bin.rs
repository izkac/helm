//! `quickthorn-cli trash-bin` & P2 product loop integration tests (Tasks 4.3, 4.4).
#![cfg(feature = "dev-fixtures")]

use std::fs;
use std::path::Path;
use std::process::Command as ProcessCommand;
use std::sync::Arc;

use quickthorn_api::{ApiError, ApiErrorKind, TrashPlatformSupport, TrashWindow};
use quickthorn_cli::{
    run_trash_bin_with_trash, CliError, QueueArgs, QueueSession, TrashBinAction, TrashConflictArg,
    TrashDirectionArg, TrashSortArg,
};
use quickthorn_platform::trash::{FakeTrash, TrashSourceState, TrashSourceStatus};
use quickthorn_testkit::TrashFixture;

fn default_queue() -> QueueArgs {
    QueueArgs {
        queue: None,
        wait: false,
    }
}

fn same_path_text(a: &str, b: &Path) -> bool {
    let b_str = b.to_string_lossy();
    let norm = |s: &str| {
        let stripped = s.strip_prefix(r"\\?\").unwrap_or(s);
        if cfg!(windows) {
            stripped.replace('/', "\\").to_ascii_lowercase()
        } else {
            stripped.to_owned()
        }
    };
    norm(a) == norm(&b_str)
}

/// Task 4.4: 6-step P2 product loop driven through `quickthorn-cli` against FakeTrash:
/// 1. Trash a fixture file (`quickthorn-cli trash` / `QueueSession::submit_trash`).
/// 2. Find it with `trash-bin list --json` by its original path and assert deletion time.
/// 3. Restore it and assert exact bytes at original path.
/// 4. Trash it again, recreate original path, restore with `--on-conflict skip` -> both survive.
/// 5. Purge it with `--confirm` -> gone from list.
/// 6. Run `empty --json` without `--confirm` -> typed `ConfirmationRequired` refusal.
#[test]
fn p2_product_loop_against_fake_trash() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let file_path = tmp.path().join("product-loop-note.txt");
    let original_bytes = b"quickthorn-p2-trash-product-loop-bytes";
    fs::write(&file_path, original_bytes).expect("seed file");

    let trash = Arc::new(FakeTrash::new());

    // Step 1: Trash the fixture file via QueueSession (same engine as `quickthorn-cli trash`).
    {
        let mut session =
            QueueSession::open_with_trash(None, trash.clone()).expect("open queue session");
        session
            .submit_trash(&file_path, true)
            .expect("submit_trash");
    }
    assert!(!file_path.exists(), "trashed file must leave original path");

    // Step 2: Find it with `trash-bin list --json` by its original path and assert deletion time.
    let list_json = run_trash_bin_with_trash(
        TrashBinAction::List {
            offset: 0,
            limit: 64,
            sort: TrashSortArg::DeletedAt,
            direction: None,
            filter: "product-loop-note".into(),
            json: true,
            queue: None,
        },
        trash.clone(),
    )
    .expect("list json");
    let window: TrashWindow = serde_json::from_str(&list_json).expect("parse TrashWindow");
    assert_eq!(window.total, 1);
    assert_eq!(window.rows.len(), 1);
    let row = &window.rows[0];
    assert!(
        same_path_text(
            row.original_location.as_deref().expect("original location"),
            &file_path
        ),
        "expected original location {:?}, got {:?}",
        file_path,
        row.original_location
    );
    assert!(
        row.deleted_at_secs.is_some(),
        "listed item must report deletion time"
    );
    let key1 = row.key.clone();

    // Step 3: Restore it and assert identical bytes at original path.
    let restore_json = run_trash_bin_with_trash(
        TrashBinAction::Restore {
            keys: vec![key1],
            to: None,
            on_conflict: TrashConflictArg::Fail,
            json: true,
            queue: default_queue(),
        },
        trash.clone(),
    )
    .expect("restore");
    let restore_val: serde_json::Value =
        serde_json::from_str(&restore_json).expect("parse restore report");
    assert_eq!(restore_val["state"], "Completed");
    assert_eq!(fs::read(&file_path).expect("read restored"), original_bytes);

    // Step 4: Trash again, recreate original path with new content, restore with --on-conflict skip.
    {
        let mut session =
            QueueSession::open_with_trash(None, trash.clone()).expect("open queue session");
        session
            .submit_trash(&file_path, true)
            .expect("submit_trash again");
    }
    let replacement = b"replacement-file-must-survive";
    fs::write(&file_path, replacement).expect("recreate occupied destination");

    let list_json2 = run_trash_bin_with_trash(
        TrashBinAction::List {
            offset: 0,
            limit: 64,
            sort: TrashSortArg::DeletedAt,
            direction: None,
            filter: String::new(),
            json: true,
            queue: None,
        },
        trash.clone(),
    )
    .expect("list2");
    let win2: TrashWindow = serde_json::from_str(&list_json2).expect("parse win2");
    assert_eq!(win2.rows.len(), 1);
    let key2 = win2.rows[0].key.clone();

    let skip_json = run_trash_bin_with_trash(
        TrashBinAction::Restore {
            keys: vec![key2.clone()],
            to: None,
            on_conflict: TrashConflictArg::Skip,
            json: true,
            queue: default_queue(),
        },
        trash.clone(),
    )
    .expect("restore skip");
    let skip_val: serde_json::Value = serde_json::from_str(&skip_json).expect("parse skip report");
    assert_eq!(skip_val["skipped"], 1);
    assert_eq!(
        fs::read(&file_path).expect("read occupied"),
        replacement,
        "occupying file must remain byte-identical"
    );

    // Trashed item must also still be present in Trash after Skip.
    let list_after_skip = run_trash_bin_with_trash(
        TrashBinAction::List {
            offset: 0,
            limit: 64,
            sort: TrashSortArg::DeletedAt,
            direction: None,
            filter: String::new(),
            json: true,
            queue: None,
        },
        trash.clone(),
    )
    .expect("list after skip");
    let win_after_skip: TrashWindow =
        serde_json::from_str(&list_after_skip).expect("parse win_after_skip");
    assert_eq!(win_after_skip.total, 1);
    assert_eq!(win_after_skip.rows[0].key, key2);

    // Step 5: Purge with --confirm and assert gone from list.
    let purge_json = run_trash_bin_with_trash(
        TrashBinAction::Purge {
            keys: vec![key2],
            confirm: true,
            json: true,
            queue: default_queue(),
        },
        trash.clone(),
    )
    .expect("purge confirmed");
    let purge_val: serde_json::Value = serde_json::from_str(&purge_json).expect("parse purge");
    assert_eq!(purge_val["state"], "Completed");

    let list_after_purge = run_trash_bin_with_trash(
        TrashBinAction::List {
            offset: 0,
            limit: 64,
            sort: TrashSortArg::DeletedAt,
            direction: None,
            filter: String::new(),
            json: true,
            queue: None,
        },
        trash.clone(),
    )
    .expect("list after purge");
    let win_after_purge: TrashWindow =
        serde_json::from_str(&list_after_purge).expect("parse win_after_purge");
    assert_eq!(win_after_purge.total, 0);

    // Step 6: Seed one item so empty isn't NothingChosen, then run `empty --json` WITHOUT --confirm.
    trash.seed_item(
        quickthorn_platform::trash::FakeSeedItem::virtual_file("spare.txt", b"keep".to_vec())
            .with_original_path(tmp.path().join("spare.txt"))
            .with_deleted_at(1_700_000_500),
    );
    let err = run_trash_bin_with_trash(
        TrashBinAction::Empty {
            confirm: false,
            dry_run: false,
            json: true,
            queue: default_queue(),
        },
        trash.clone(),
    )
    .expect_err("unconfirmed empty must refuse");
    let CliError::Json(payload) = err else {
        panic!("expected CliError::Json, got {err:?}");
    };
    let api_err: ApiError = serde_json::from_str(&payload).expect("parse ApiError json");
    assert_eq!(api_err.kind, ApiErrorKind::ConfirmationRequired);
    assert!(api_err.reason.to_lowercase().contains("permanently"));

    // Item must still be untouched in Trash.
    let final_list = run_trash_bin_with_trash(
        TrashBinAction::List {
            offset: 0,
            limit: 64,
            sort: TrashSortArg::DeletedAt,
            direction: None,
            filter: String::new(),
            json: true,
            queue: None,
        },
        trash,
    )
    .expect("final list");
    let final_win: TrashWindow = serde_json::from_str(&final_list).expect("parse final win");
    assert_eq!(final_win.total, 1);
}

#[test]
fn trash_bin_restore_to_rename_dry_run_empty_and_sources() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dst = tmp.path().join("recovered");
    fs::create_dir_all(&dst).expect("mkdir");
    fs::write(dst.join("doc.txt"), b"existing-do-not-overwrite").expect("seed collider");

    let built = TrashFixture::builder()
        .source(TrashSourceStatus {
            id: "home".into(),
            label: "Home Trash".into(),
            state: TrashSourceState::Complete,
            detail: None,
            orphan_info_count: 1,
            malformed_count: 0,
        })
        .source(TrashSourceStatus {
            id: "usb".into(),
            label: "USB".into(),
            state: TrashSourceState::TimedOut,
            detail: Some("deadline reached".into()),
            orphan_info_count: 0,
            malformed_count: 0,
        })
        .foreign_file(
            "doc",
            "doc.txt",
            tmp.path().join("doc.txt"),
            1_700_000_100,
            b"restored".to_vec(),
        )
        .foreign_file(
            "other",
            "other.txt",
            tmp.path().join("other.txt"),
            1_700_000_200,
            b"other".to_vec(),
        )
        .build();

    // Dry-run empty reports count and sample and deletes nothing.
    let dry_json = run_trash_bin_with_trash(
        TrashBinAction::Empty {
            confirm: false,
            dry_run: true,
            json: true,
            queue: default_queue(),
        },
        built.trash.clone(),
    )
    .expect("dry run empty");
    let dry: serde_json::Value = serde_json::from_str(&dry_json).expect("parse dry run");
    assert_eq!(dry["dry_run"], true);
    assert_eq!(dry["total"], 2);
    assert_eq!(dry["sample"].as_array().expect("sample").len(), 2);

    // Restore to folder with --on-conflict rename preserves collider and writes renamed sibling.
    let key = built.key("doc").expect("doc key").as_str().to_owned();
    let res = run_trash_bin_with_trash(
        TrashBinAction::Restore {
            keys: vec![key],
            to: Some(dst.clone()),
            on_conflict: TrashConflictArg::Rename,
            json: true,
            queue: default_queue(),
        },
        built.trash.clone(),
    )
    .expect("restore_to rename");
    let val: serde_json::Value = serde_json::from_str(&res).expect("parse report");
    assert_eq!(val["state"], "Completed");
    assert_eq!(
        fs::read(dst.join("doc.txt")).expect("existing untouched"),
        b"existing-do-not-overwrite"
    );
    assert_eq!(
        fs::read(dst.join("doc (2).txt")).expect("renamed copy"),
        b"restored"
    );

    // List plain text prints source status.
    let text = run_trash_bin_with_trash(
        TrashBinAction::List {
            offset: 0,
            limit: 64,
            sort: TrashSortArg::Name,
            direction: Some(TrashDirectionArg::Asc),
            filter: String::new(),
            json: false,
            queue: None,
        },
        built.trash.clone(),
    )
    .expect("list text");
    assert!(text.contains("source [home]: Home Trash (complete)"));
    assert!(text.contains("source [usb]: USB (timed-out)"));

    // Limit > 256 returns WindowLenExceeded JSON error.
    let bound_err = run_trash_bin_with_trash(
        TrashBinAction::List {
            offset: 0,
            limit: 257,
            sort: TrashSortArg::DeletedAt,
            direction: None,
            filter: String::new(),
            json: true,
            queue: None,
        },
        built.trash,
    )
    .expect_err("limit 257 must refuse");
    let CliError::Json(payload) = bound_err else {
        panic!("expected CliError::Json");
    };
    let api_err: ApiError = serde_json::from_str(&payload).expect("parse api error");
    assert_eq!(
        api_err.kind,
        ApiErrorKind::WindowLenExceeded {
            requested: 257,
            max: 256,
        }
    );
}

#[test]
fn trash_bin_unsupported_platform_reports_reason_cleanly() {
    let built = TrashFixture::builder()
        .unsupported("Listing and restoring Trash on macOS require Finder")
        .build();
    let json_out = run_trash_bin_with_trash(
        TrashBinAction::List {
            offset: 0,
            limit: 64,
            sort: TrashSortArg::DeletedAt,
            direction: None,
            filter: String::new(),
            json: true,
            queue: None,
        },
        built.trash,
    )
    .expect("unsupported list returns honest state");
    let win: TrashWindow = serde_json::from_str(&json_out).expect("parse win");
    assert!(matches!(
        win.support,
        TrashPlatformSupport::Unsupported { .. }
    ));
}

#[test]
fn workspace_cli_exec_trash_open_and_f8_refusal() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let bin = env!("CARGO_BIN_EXE_quickthorn-cli");
    let settings_path = tmp.path().join("settings.toml");
    let session_path = tmp.path().join("session.json");
    let mut child = ProcessCommand::new(bin)
        .args([
            "workspace",
            "--root",
            tmp.path().to_str().expect("utf8 path"),
            "--settings-store",
            settings_path.to_str().expect("utf8 path"),
            "--session-store",
            session_path.to_str().expect("utf8 path"),
        ])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn quickthorn-cli workspace");
    {
        use std::io::Write;
        let stdin = child.stdin.as_mut().expect("stdin");
        writeln!(stdin, r#"exec trash.open {{"pane":"left"}}"#).expect("write");
        writeln!(stdin, "wait-trash left").expect("write");
        writeln!(stdin, r#"exec-refused file.trash {{}}"#).expect("write");
        writeln!(stdin, "quit").expect("write");
    }
    let output = child.wait_with_output().expect("wait child");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "workspace session failed:\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    if cfg!(target_os = "macos") {
        // Only Finder can list and restore Trash items there.
        assert!(stdout.contains("Open Trash in Finder"), "{stdout}");
        return;
    }
    assert!(
        (stdout.contains("NothingChosen")
            || stdout.contains("ConfirmationRequired")
            || stdout.contains("confirmation_required"))
            && !stdout.contains("AlreadyInTrash")
            && !stdout.contains("NotFileRoute"),
        "expected file.trash on Trash to route through trash.purge target/confirmation check:\n{stdout}"
    );
}

#[test]
fn trash_bin_cli_rejects_overwrite_conflict_policy() {
    let bin = env!("CARGO_BIN_EXE_quickthorn-cli");
    let output = ProcessCommand::new(bin)
        .args([
            "trash-bin",
            "restore",
            "v1:fake:1:1",
            "--on-conflict",
            "overwrite",
        ])
        .output()
        .expect("run quickthorn-cli");
    assert!(
        !output.status.success(),
        "trash-bin restore must reject --on-conflict overwrite"
    );
}

/// Task 4.4 native Windows Recycle Bin P2 product loop driven purely through
/// the real `quickthorn-cli` binary subprocess against a uniquely named temporary file.
#[cfg(windows)]
#[test]
#[ignore = "touches the real Windows Recycle Bin for one uniquely named temp file"]
fn native_windows_recycle_bin_product_loop() {
    let bin = env!("CARGO_BIN_EXE_quickthorn-cli");
    let tmp = tempfile::tempdir().expect("tempdir");
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let unique_name = format!(
        "quickthorn-e2e-trash-loop-{}-{nanos}.txt",
        std::process::id()
    );
    let file_path = tmp.path().join(&unique_name);
    let original_bytes = b"native-windows-recycle-bin-e2e-payload";
    fs::write(&file_path, original_bytes).expect("write fixture");

    // 1. Trash with `quickthorn-cli trash <PATH>`
    let out1 = ProcessCommand::new(bin)
        .args(["trash", file_path.to_str().expect("utf8")])
        .output()
        .expect("quickthorn-cli trash");
    assert!(
        out1.status.success(),
        "quickthorn-cli trash failed: {}",
        String::from_utf8_lossy(&out1.stderr)
    );
    assert!(!file_path.exists());

    // 2. Find with `quickthorn-cli trash-bin list --json --filter <unique_name>`
    let out2 = ProcessCommand::new(bin)
        .args(["trash-bin", "list", "--json", "--filter", &unique_name])
        .output()
        .expect("quickthorn-cli trash-bin list");
    assert!(
        out2.status.success(),
        "trash-bin list failed: {}",
        String::from_utf8_lossy(&out2.stderr)
    );
    let win: TrashWindow = serde_json::from_slice(&out2.stdout).expect("parse TrashWindow JSON");
    let matched = win
        .rows
        .iter()
        .find(|row| {
            row.original_location
                .as_deref()
                .is_some_and(|loc| same_path_text(loc, &file_path))
        })
        .unwrap_or_else(|| panic!("trashed file not found in Recycle Bin list: {win:?}"));
    assert!(
        matched.deleted_at_secs.is_some(),
        "Windows Recycle Bin row must report deletion time"
    );
    let key1 = matched.key.clone();

    // 3. Restore with `quickthorn-cli trash-bin restore <key> --json`
    let out3 = ProcessCommand::new(bin)
        .args(["trash-bin", "restore", &key1, "--json"])
        .output()
        .expect("quickthorn-cli trash-bin restore");
    assert!(
        out3.status.success(),
        "trash-bin restore failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out3.stdout),
        String::from_utf8_lossy(&out3.stderr)
    );
    assert_eq!(fs::read(&file_path).expect("read restored"), original_bytes);

    // 4. Trash again, recreate original path, restore with `--on-conflict skip`
    let out4a = ProcessCommand::new(bin)
        .args(["trash", file_path.to_str().expect("utf8")])
        .output()
        .expect("quickthorn-cli trash 2");
    assert!(out4a.status.success());
    let replacement = b"native-windows-replacement-must-survive";
    fs::write(&file_path, replacement).expect("write replacement");

    let out4b = ProcessCommand::new(bin)
        .args(["trash-bin", "list", "--json", "--filter", &unique_name])
        .output()
        .expect("list 2");
    assert!(out4b.status.success());
    let win2: TrashWindow = serde_json::from_slice(&out4b.stdout).expect("parse win2");
    let key2 = win2
        .rows
        .iter()
        .find(|row| {
            row.original_location
                .as_deref()
                .is_some_and(|loc| same_path_text(loc, &file_path))
        })
        .expect("re-trashed item present")
        .key
        .clone();

    let out4c = ProcessCommand::new(bin)
        .args([
            "trash-bin",
            "restore",
            &key2,
            "--on-conflict",
            "skip",
            "--json",
        ])
        .output()
        .expect("restore skip");
    assert!(
        out4c.status.success(),
        "restore --on-conflict skip failed: {}",
        String::from_utf8_lossy(&out4c.stderr)
    );
    assert_eq!(fs::read(&file_path).expect("read replacement"), replacement);

    // 5. Purge with `--confirm` and assert gone from list
    let out5 = ProcessCommand::new(bin)
        .args(["trash-bin", "purge", &key2, "--confirm", "--json"])
        .output()
        .expect("purge");
    assert!(
        out5.status.success(),
        "purge failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out5.stdout),
        String::from_utf8_lossy(&out5.stderr)
    );
    let out5b = ProcessCommand::new(bin)
        .args(["trash-bin", "list", "--json", "--filter", &unique_name])
        .output()
        .expect("list after purge");
    assert!(out5b.status.success());
    let win3: TrashWindow = serde_json::from_slice(&out5b.stdout).expect("parse win3");
    assert!(
        !win3.rows.iter().any(|r| r.key == key2),
        "purged item must no longer appear in Recycle Bin list"
    );

    // 6. Run `empty --json` without `--confirm` -> non-zero exit + ConfirmationRequired or NothingChosen
    let out6 = ProcessCommand::new(bin)
        .args(["trash-bin", "empty", "--json"])
        .output()
        .expect("empty unconfirmed");
    assert!(
        !out6.status.success(),
        "unconfirmed empty must exit non-zero"
    );
    let stderr6 = String::from_utf8_lossy(&out6.stderr);
    let json_start = stderr6
        .find('{')
        .unwrap_or_else(|| panic!("expected JSON ApiError on stderr, got: {stderr6}"));
    let err6: ApiError = serde_json::from_str(&stderr6[json_start..])
        .unwrap_or_else(|e| panic!("parse ApiError from stderr ({e}): {stderr6}"));
    assert!(
        matches!(
            err6.kind,
            ApiErrorKind::ConfirmationRequired
                | ApiErrorKind::NothingChosen
                | ApiErrorKind::InventoryTruncated
        ),
        "unexpected error kind from unconfirmed empty: {err6:?}"
    );
}
