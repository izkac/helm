use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use quickthorn_api::{ApiErrorKind, DiffBinaryReason, DiffEncoding, DiffStatus};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{ReadHandle, ReadSource, VPath, VfsError};

use super::text::read_text;
use super::{
    binary_scan, binary_window, compare, DiffSession, Input, Outcome, TextOptions, CHUNK_BYTES,
    MAX_TEXT_BYTES,
};

struct Repeated {
    left: usize,
    byte: u8,
    largest: Arc<AtomicUsize>,
}

impl ReadSource for Repeated {
    fn read_chunk(&mut self, into: &mut [u8]) -> quickthorn_vfs::Result<usize> {
        self.largest.fetch_max(into.len(), Ordering::Relaxed);
        // Unequal short reads on the two sides must not shift the comparison.
        let n = self.left.min(into.len()).min(4093 + usize::from(self.byte));
        into[..n].fill(self.byte);
        self.left -= n;
        Ok(n)
    }
}

fn repeated(size: usize, byte: u8, largest: &Arc<AtomicUsize>) -> ReadHandle {
    ReadHandle::new(Box::new(Repeated {
        left: size,
        byte,
        largest: Arc::clone(largest),
    }))
}

#[test]
fn streams_dense_differences_and_unequal_tails_with_bounded_buffers() {
    let largest = Arc::new(AtomicUsize::new(0));
    let cancel = AtomicBool::new(false);
    let size = 34 * 1024 * 1024;
    let result = binary_scan(
        [
            repeated(size, 0, &largest),
            repeated(size + 3, 255, &largest),
        ],
        &cancel,
        |_| {},
    )
    .expect("binary scan");
    assert_eq!(result.different_bytes, (size + 3) as u64);
    assert_eq!(result.sizes, [size as u64, (size + 3) as u64]);
    let rows = binary_window(
        [
            repeated(size, 0, &largest),
            repeated(size + 3, 255, &largest),
        ],
        size as u64 - 1,
        1,
        &cancel,
    )
    .expect("binary window");
    assert_eq!(rows[0].left, [0]);
    assert_eq!(rows[0].right, [255; 4]);
    assert_eq!(
        rows[0].different_offsets,
        (size as u64 - 1..size as u64 + 3).collect::<Vec<_>>()
    );
    assert!(largest.load(Ordering::Relaxed) <= CHUNK_BYTES);
}

fn pair(vfs: &Arc<FakeVfs>) -> [Input; 2] {
    ["/left", "/right"].map(|name| {
        let path = VPath::parse(name).expect("fixture path");
        Input {
            absolute: path.clone(),
            relative: path,
            provider: vfs.clone(),
        }
    })
}

fn compare_bytes(left: Vec<u8>, right: Vec<u8>, options: TextOptions) -> Outcome {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/left", left)
            .file_with_content("/right", right)
            .build(),
    );
    compare(
        &pair(&vfs),
        options,
        MAX_TEXT_BYTES,
        &AtomicBool::new(false),
        &mut |_| {},
    )
    .expect("compare fixture")
}

#[test]
fn text_aligns_insertions_and_preserves_source_lines_across_encodings() {
    let left = [0xff, 0xfe]
        .into_iter()
        .chain(
            "Top  \r\nanchor\r\nold\r\n"
                .encode_utf16()
                .flat_map(u16::to_le_bytes),
        )
        .collect();
    let right = b"\xef\xbb\xbftop\ninserted\nanchor\nnew\n".to_vec();
    let Outcome::Text(diff) = compare_bytes(
        left,
        right,
        TextOptions {
            ignore_case: true,
            ignore_whitespace: true,
        },
    ) else {
        panic!("expected text");
    };
    assert_eq!(
        diff.encodings(),
        [DiffEncoding::Utf16Le, DiffEncoding::Utf8Bom]
    );
    assert_eq!(diff.hunks, [1, 3]);
    let rows = diff.window(0, 4);
    assert_eq!(rows[0].left.as_ref().unwrap().text, "Top  ");
    assert!(rows[1].left.is_none());
    assert_eq!(rows[1].right.as_ref().unwrap().text, "inserted");
    assert_eq!(rows[2].left.as_ref().unwrap().number, 2);
    assert_eq!(rows[2].right.as_ref().unwrap().number, 3);
    assert_eq!(rows[3].hunk, Some(3));
}

#[test]
fn invalid_encodings_and_expensive_text_fall_back_to_binary() {
    for (left, right, expected) in [
        (vec![0xff, 0xff], vec![], DiffBinaryReason::BinaryContent),
        (
            vec![0xff, 0xfe, 0x00, 0xd8],
            vec![],
            DiffBinaryReason::BinaryContent,
        ),
        (vec![b'a'; 8193], vec![], DiffBinaryReason::TextLineLimit),
        (
            b"left\n".repeat(1300),
            b"right\n".repeat(1300),
            DiffBinaryReason::TextWorkLimit,
        ),
    ] {
        let Outcome::Binary(reason, summary) = compare_bytes(left, right, TextOptions::default())
        else {
            panic!("expected fallback for {expected:?}");
        };
        assert_eq!(reason, expected);
        assert!(summary.different_bytes > 0);
    }
}

#[test]
fn text_reads_only_one_byte_past_the_limit_even_if_metadata_was_wrong() {
    let largest = Arc::new(AtomicUsize::new(0));
    let mut consumed = 0;
    let result = read_text(
        0,
        repeated(10_000, b'a', &largest),
        1024,
        &AtomicBool::new(false),
        |n| consumed = n,
    )
    .expect("read fixture");
    assert!(matches!(result, Err(DiffBinaryReason::TextSizeLimit)));
    assert_eq!(consumed, 1025);
    assert_eq!(largest.load(Ordering::Relaxed), 1025);
}

#[test]
fn progress_and_cancellation_are_queryable_while_a_provider_read_is_parked() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/left", "left\n")
            .file_with_content("/right", "right\n")
            .build(),
    );
    let (rule, gate) = FaultRule::hang(OpKind::Read);
    vfs.schedule(rule.on_path(&VPath::parse("/right").unwrap()));
    let (tx, rx) = std::sync::mpsc::channel();
    let draft =
        DiffSession::start(7, pair(&vfs), TextOptions::default(), MAX_TEXT_BYTES, tx).unwrap();
    let entered = gate.wait_until_entered(Duration::from_secs(5));
    let running = draft.window(0, 1);
    draft.cancel();
    let cancelled = draft.window(0, 1);
    gate.release();
    draft.retire().unwrap().join().unwrap();
    assert!(entered, "right-side read reached its gate");
    assert_eq!(running.status, DiffStatus::Comparing);
    assert_eq!(running.bytes_read, [5, 0]);
    assert_eq!(cancelled.status, DiffStatus::Cancelled);
    assert!(rx
        .try_iter()
        .any(|event| matches!(event, crate::TaggedEvent::DiffChanged { session: 7 })));
}

#[test]
fn transient_binary_window_error_allows_retrying_the_same_range() {
    use quickthorn_api::DiffRows;
    use quickthorn_vfs::{RenameOptions, VfsProvider};

    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/left", vec![0, 1])
            .file_with_content("/right", vec![0, 2])
            .build(),
    );
    let (tx, rx) = std::sync::mpsc::channel();
    let session = DiffSession::start(7, pair(&vfs), TextOptions::default(), 0, tx).unwrap();
    let wait = || {
        rx.recv_timeout(Duration::from_secs(30))
            .expect("diff event")
    };
    while session.window(0, 0).status == DiffStatus::Comparing {
        wait();
    }
    let right = VPath::parse("/right").unwrap();
    let away = VPath::parse("/away").unwrap();
    vfs.rename(&right, &away, RenameOptions::default()).unwrap();
    let fetch = || loop {
        let answer = session.window(0, 1);
        if !answer.window_pending {
            break answer;
        }
        wait();
    };
    let first = fetch();
    assert_eq!(first.error.unwrap().target.as_deref(), Some("/right"));
    vfs.rename(&away, &right, RenameOptions::default()).unwrap();
    let reads = vfs.call_count(OpKind::Read);
    let retry = fetch();
    assert_eq!(retry.error, None);
    let Some(DiffRows::Binary { rows }) = retry.window else {
        panic!("expected the requested binary window after retry");
    };
    assert_eq!(rows[0].different_offsets, [1]);
    assert_eq!(
        vfs.call_count(OpKind::Read) - reads,
        2,
        "only the window was reread"
    );
    assert!(fetch().window.is_some());
    assert_eq!(
        vfs.call_count(OpKind::Read) - reads,
        2,
        "successful rows stay cached"
    );
}

#[test]
fn read_failures_retain_the_failing_path_and_completed_progress() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/left", "left\n")
            .file_with_content("/right", "right\n")
            .build(),
    );
    vfs.schedule(
        FaultRule::fail(
            OpKind::Read,
            VfsError::AccessDenied {
                path: "/right".into(),
            },
        )
        .on_path(&VPath::parse("/right").unwrap()),
    );
    let (tx, rx) = std::sync::mpsc::channel();
    let draft =
        DiffSession::start(7, pair(&vfs), TextOptions::default(), MAX_TEXT_BYTES, tx).unwrap();
    loop {
        let result = draft.window(0, 1);
        if result.status == DiffStatus::Failed {
            assert_eq!(result.bytes_read, [5, 0]);
            let error = result.error.expect("read error");
            assert_eq!(error.kind, ApiErrorKind::Vfs);
            assert_eq!(error.target.as_deref(), Some("/right"));
            return;
        }
        rx.recv_timeout(Duration::from_secs(30))
            .expect("failure event");
    }
}

#[test]
fn workspace_diff_defaults_to_cursors_then_two_selected_files_and_clamps_windows() {
    use quickthorn_api::{Command, DiffRows, PaneSide, Query, QueryResult, MAX_DIFF_WINDOW_ROWS};
    use quickthorn_vfs::MountTable;
    use std::time::Instant;

    use crate::{build_registry, default_keymap, handle_command, handle_query, Workspace};

    let fixture = FakeVfs::builder()
        .dir("/left")
        .dir("/right")
        .file_with_content("/left/a.txt", "alpha\n".repeat(40))
        .file_with_content("/left/b.txt", "beta\n".repeat(40))
        .file_with_content("/right/c.txt", "gamma\n".repeat(40))
        .build();
    let mut mounts = MountTable::new();
    mounts.mount(VPath::parse("/").unwrap(), Arc::new(fixture));
    let mut ws = Workspace::new(
        mounts,
        VPath::parse("/left").unwrap(),
        VPath::parse("/right").unwrap(),
    )
    .unwrap();
    let registry = build_registry().unwrap();
    let keymap = default_keymap().unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    for pane in [PaneSide::Left, PaneSide::Right] {
        let file = ws.column(pane).active().file().unwrap();
        while !file.session().is_complete() {
            assert!(
                Instant::now() < deadline,
                "listing for {pane:?} did not finish"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        ws.set_active_side(pane);
        ws.cursor_to(1).unwrap();
    }
    ws.set_active_side(PaneSide::Left);
    let compare_default = |ws: &mut Workspace| {
        handle_command(
            ws,
            &registry,
            Command::Execute {
                id: "compare.files".into(),
                args: serde_json::Value::Null,
                binding_chord: None,
            },
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let QueryResult::DiffWindow(answer) = handle_query(
                Some(ws),
                &registry,
                &keymap,
                Query::DiffWindow {
                    offset: 0,
                    len: u32::MAX,
                },
            )
            .unwrap() else {
                panic!("expected a diff window");
            };
            if answer.status != DiffStatus::Comparing {
                assert_eq!(answer.status, DiffStatus::Ready, "{:?}", answer.error);
                return answer;
            }
            assert!(Instant::now() < deadline, "diff did not finish");
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let cursors = compare_default(&mut ws);
    assert_eq!(cursors.left.as_str(), "/left/a.txt");
    assert_eq!(cursors.right.as_str(), "/right/c.txt");
    let Some(DiffRows::Text { rows }) = cursors.window else {
        panic!("expected text rows");
    };
    assert_eq!(rows.len(), MAX_DIFF_WINDOW_ROWS as usize);
    assert_eq!(cursors.total_rows, Some(40));

    ws.toggle_selection_at(2).unwrap();
    ws.toggle_selection_at(1).unwrap();
    let selected = compare_default(&mut ws);
    assert_eq!(selected.left.as_str(), "/left/a.txt");
    assert_eq!(selected.right.as_str(), "/left/b.txt");
}

#[cfg(any(unix, windows))]
#[test]
fn workspace_diff_default_and_restart_preserve_native_names() {
    use std::ffi::OsString;
    use std::time::Instant;

    use quickthorn_api::{Command, DiffRows, PaneSide, Query, QueryResult};
    use quickthorn_vfs::MountTable;

    use crate::{build_registry, default_keymap, handle_command, handle_query, Workspace};

    #[cfg(unix)]
    let name = {
        use std::os::unix::ffi::OsStringExt;
        OsString::from_vec(b"bad\xff.txt".to_vec())
    };
    #[cfg(windows)]
    let name = {
        use std::os::windows::ffi::OsStringExt;
        let mut name: Vec<_> = "bad".encode_utf16().collect();
        name.push(0xd800);
        name.extend(".txt".encode_utf16());
        OsString::from_wide(&name)
    };
    let alias = format!("/left/{}", name.to_string_lossy());
    let fixture = FakeVfs::builder()
        .dir("/left")
        .dir("/right")
        .file_named("/left", name, 4)
        .file(&alias, 7)
        .file("/left/other.txt", 2)
        .file("/right/right.txt", 3)
        .build();
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), Arc::new(fixture));
    let mut ws = Workspace::new(
        mounts,
        VPath::parse("/left").unwrap(),
        VPath::parse("/right").unwrap(),
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    for pane in [PaneSide::Left, PaneSide::Right] {
        let file = ws.column(pane).active().file().unwrap();
        while !file.session().is_complete() {
            assert!(Instant::now() < deadline, "listing did not finish");
            std::thread::yield_now();
        }
    }

    let rows = ws
        .column(PaneSide::Left)
        .active()
        .file()
        .unwrap()
        .query_window(0, 8)
        .rows;
    let index_of = |size| rows.iter().position(|row| row.size == size).unwrap() as u64;
    ws.set_active_side(PaneSide::Left);
    ws.cursor_to(index_of(4)).unwrap();
    ws.set_active_side(PaneSide::Right);
    ws.cursor_to(1).unwrap();
    ws.set_active_side(PaneSide::Left);

    let registry = build_registry().unwrap();
    let keymap = default_keymap().unwrap();
    let run = |ws: &mut Workspace, args: serde_json::Value| {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let answer = handle_command(
                ws,
                &registry,
                Command::Execute {
                    id: "compare.files".into(),
                    args: args.clone(),
                    binding_chord: None,
                },
            );
            // An older comparison can still be ending its thread.
            match &answer {
                Err(error) if error.reason.contains("still stopping") => {
                    assert!(Instant::now() < deadline, "{error:?}");
                    std::thread::yield_now();
                }
                _ => return answer,
            }
        }
    };
    let read = |ws: &mut Workspace| {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let QueryResult::DiffWindow(answer) = handle_query(
                Some(ws),
                &registry,
                &keymap,
                Query::DiffWindow { offset: 0, len: 1 },
            )
            .unwrap() else {
                panic!("expected a diff window");
            };
            if let Some(DiffRows::Binary { rows }) = answer.window {
                return (answer.session, [rows[0].left.len(), rows[0].right.len()]);
            }
            assert!(answer.error.is_none(), "{:?}", answer.error);
            assert!(Instant::now() < deadline, "diff window did not finish");
            std::thread::yield_now();
        }
    };
    run(&mut ws, serde_json::json!({"text_limit_bytes":0})).unwrap();
    let (cursor_session, lengths) = read(&mut ws);
    assert_eq!(
        lengths,
        [4, 3],
        "implicit cursor paths keep the native name"
    );

    ws.toggle_selection_at(index_of(4)).unwrap();
    ws.toggle_selection_at(index_of(2)).unwrap();
    run(&mut ws, serde_json::json!({"text_limit_bytes":0})).unwrap();
    let (selection_session, lengths) = read(&mut ws);
    assert_eq!(
        lengths,
        [4, 2],
        "implicit selected paths keep the native name"
    );

    ws.toggle_selection_at(index_of(4)).unwrap();
    ws.toggle_selection_at(index_of(2)).unwrap();
    assert!(run(&mut ws, serde_json::json!({"session":cursor_session})).is_err());
    run(
        &mut ws,
        serde_json::json!({"session":selection_session,"ignore_case":true,"text_limit_bytes":0}),
    )
    .unwrap();
    assert_eq!(
        read(&mut ws).1,
        [4, 2],
        "options restart the captured inputs"
    );
}
