use super::status::parse_status;
use super::*;
use std::io::Cursor;
use std::time::SystemTime;

const LOCAL: &str = include_str!("fixtures/local.xml");

#[test]
fn svn_workspace_stderr_keeps_the_prefix_and_drains_excess_warnings() {
    let warnings = [vec![b'a'; MAX_ERROR_BYTES], vec![b'b'; MAX_ERROR_BYTES]].concat();
    let prefix = warnings[..MAX_ERROR_BYTES].to_vec();
    let (send, receive) = std::sync::mpsc::channel();
    struct ObservedReader(Cursor<Vec<u8>>, std::sync::mpsc::Sender<u64>);
    impl Read for ObservedReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.0.read(buf)
        }
    }
    impl Drop for ObservedReader {
        fn drop(&mut self) {
            let _ = self.1.send(self.0.position());
        }
    }
    let total = warnings.len() as u64;
    let output = read_pipe(ObservedReader(Cursor::new(warnings), send), MAX_ERROR_BYTES)
        .unwrap()
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap();
    assert_eq!(output.bytes, prefix);
    assert!(output.truncated);
    assert_eq!(receive.recv_timeout(Duration::from_secs(5)).unwrap(), total);
}

#[test]
fn status_preserves_local_columns_boundaries_and_path_spelling() {
    let root = Path::new("working copy");
    let parsed = parse_status(LOCAL.as_bytes(), false, root, usize::MAX).unwrap();
    let expected = [
        ("conflict.txt", "added", "none"),
        ("deleted.txt", "deleted", "none"),
        ("ext folder", "external", "none"),
        ("locked.txt", "normal", "none"),
        ("missing.txt", "missing", "none"),
        ("property.txt", "normal", "modified"),
        ("space & Café.txt", "unversioned", "none"),
        ("switch", "normal", "none"),
        ("ext folder/nested file.txt", "unversioned", "none"),
        ("content.txt", "modified", "none"),
    ];
    assert_eq!(parsed.changes.len(), expected.len());
    assert!(!parsed.partial);
    for (row, (path, item, props)) in parsed.changes.iter().zip(expected) {
        assert_eq!(row.path, Path::new(path));
        assert_eq!(row.item, item);
        assert_eq!(row.props, props);
        assert_eq!(row.tree_conflicted, path == "conflict.txt");
        assert_eq!(row.wc_locked, path == "switch");
        assert_eq!(row.switched, path == "switch");
        assert_eq!(row.local_lock, path == "locked.txt");
        let owner = if path == "ext folder/nested file.txt" {
            root.join("ext folder")
        } else {
            root.to_owned()
        };
        assert_eq!(row.working_copy_root, owner);
    }
}

#[test]
fn status_marks_bounded_output_partial_and_keeps_complete_entries() {
    let root = Path::new("working copy");
    let bytes = LOCAL.as_bytes();
    let all = parse_status(bytes, false, root, usize::MAX).unwrap();
    let row_limit = all.changes.len() - 1;
    let rows = parse_status(bytes, false, root, row_limit).unwrap();
    assert_eq!(rows.changes, all.changes[..row_limit]);
    assert!(rows.partial);
    let exact = parse_status(bytes, false, root, all.changes.len()).unwrap();
    assert!(!exact.partial);

    let position = LOCAL.find("space &amp; Café.txt").unwrap();
    let cutoff = position + "space &amp; Caf".len() + 1; // Middle of é.
    let bounded = read_bounded(Cursor::new(bytes), cutoff).unwrap();
    assert!(bounded.truncated);
    assert_eq!(bounded.bytes.as_slice(), &bytes[..cutoff]);
    let expected = all
        .changes
        .iter()
        .position(|row| row.path == Path::new("space & Café.txt"))
        .unwrap();
    let parsed = parse_status(&bounded.bytes, bounded.truncated, root, usize::MAX).unwrap();
    assert!(parsed.partial);
    assert_eq!(parsed.changes, all.changes[..expected]);
    assert!(parse_status(&bounded.bytes, false, root, usize::MAX).is_err());
    assert!(
        !read_bounded(Cursor::new(bytes), bytes.len())
            .unwrap()
            .truncated
    );
}

#[test]
fn status_keeps_one_row_for_a_modified_external_root_and_marks_file_externals() {
    let root = Path::new("working copy");
    let result = parse_status(
        include_bytes!("fixtures/externals.xml"),
        false,
        root,
        usize::MAX,
    )
    .unwrap();
    let expected = [
        ("extfile.txt", "modified", "none", root.to_owned()),
        ("extfolder", "normal", "modified", root.join("extfolder")),
    ];
    assert_eq!(result.changes.len(), expected.len());
    for (row, (path, item, props, working_copy_root)) in result.changes.iter().zip(expected) {
        assert_eq!(row.path, Path::new(path));
        assert_eq!((&*row.item, &*row.props), (item, props));
        assert_eq!(row.working_copy_root, working_copy_root);
        assert!(row.external);
    }
}

#[test]
fn server_check_reports_repository_changes_and_only_current_server_lock_owners() {
    let before = SystemTime::now();
    let result = status::server_check_with(
        Path::new("working copy"),
        &AtomicBool::new(false),
        |_, args, _| {
            assert_eq!(args, ["status", "--xml", "-u"]);
            Ok(Output {
                bytes: include_bytes!("fixtures/server.xml").to_vec(),
                truncated: false,
            })
        },
    )
    .unwrap();
    assert!((before..=SystemTime::now()).contains(&result.checked_at));
    assert!(!result.partial);
    let row = |name| {
        result
            .changes
            .iter()
            .find(|row| row.path == Path::new(name))
            .unwrap()
    };
    for (name, item, props) in [
        ("props.txt", "none", "modified"),
        ("outdated.txt", "modified", "none"),
    ] {
        let repo = row(name).repository.as_ref().unwrap();
        assert!(repo.out_of_date());
        assert_eq!((&*repo.item, &*repo.props), (item, props));
    }
    let locked = row("locked.txt");
    let repo = locked.repository.as_ref().unwrap();
    assert!(!locked.local_lock);
    assert!(!repo.out_of_date());
    assert_eq!(repo.lock_owner.as_deref(), Some("Fixture & Owner"));
    let stolen = row("stolen.txt");
    assert!(stolen.local_lock);
    assert!(stolen.repository.is_none());
}

#[test]
fn server_check_distinguishes_authentication_missing_tools_and_server_errors() {
    let cancel = AtomicBool::new(false);
    let check = |error| status::server_check_with(Path::new("."), &cancel, |_, _, _| Err(error));

    // SVN 1.14.5 returned this sequence when a loopback svnserve disabled
    // anonymous access after a successful checkout.
    let auth = "svn: E170013: Unable to connect to a repository at URL 'svn://127.0.0.1/repo'\n\
                svn: E170001: Can't get username or password";
    assert!(matches!(
        check(Error::Command(auth.into())),
        Err(Error::AuthenticationFailed(_))
    ));
    assert!(matches!(
        check(Error::Command("svn: E215004: No more credentials".into())),
        Err(Error::AuthenticationFailed(_))
    ));
    assert!(matches!(
        check(Error::Command("svn: E170013: Could not connect".into())),
        Err(Error::Server(_))
    ));
    assert!(matches!(
        check(Error::MissingExecutable),
        Err(Error::MissingExecutable)
    ));
}

#[test]
fn parse_repository_info_extracts_branch_revision_and_root_fallback() {
    let trunk = br#"<?xml version="1.0" encoding="UTF-8"?>
<info>
<entry kind="dir" path="." revision="1482">
<url>https://svn.example.com/repo/trunk</url>
<relative-url>^/trunk</relative-url>
<repository>
<root>https://svn.example.com/repo</root>
</repository>
</entry>
</info>"#;
    let info = status::parse_repository_info(trunk).unwrap();
    assert_eq!(info.url, "https://svn.example.com/repo/trunk");
    assert_eq!(info.branch.as_deref(), Some("trunk"));
    assert_eq!(info.revision, 1482);

    let encoded = br#"<?xml version="1.0" encoding="UTF-8"?>
<info>
<entry kind="dir" path="." revision="77">
<url>https://svn.example.com/repo/branches/my%20feature</url>
<relative-url>^/branches/my%20feature</relative-url>
</entry>
</info>"#;
    let info = status::parse_repository_info(encoded).unwrap();
    assert_eq!(info.branch.as_deref(), Some("branches/my feature"));
    assert_eq!(info.revision, 77);

    let root_only = br#"<?xml version="1.0" encoding="UTF-8"?>
<info>
<entry kind="dir" path="." revision="5">
<url>https://svn.example.com/repo</url>
<relative-url>^/</relative-url>
</entry>
</info>"#;
    let info = status::parse_repository_info(root_only).unwrap();
    assert_eq!(info.branch, None);
    assert_eq!(info.revision, 5);

    let fallback = br#"<?xml version="1.0" encoding="UTF-8"?>
<info>
<entry kind="dir" path="." revision="19">
<url>https://svn.example.com/repo/tags/v1.0</url>
<repository>
<root>https://svn.example.com/repo</root>
</repository>
</entry>
</info>"#;
    let info = status::parse_repository_info(fallback).unwrap();
    assert_eq!(info.branch.as_deref(), Some("tags/v1.0"));
    assert_eq!(info.revision, 19);

    let nested_trunk = br#"<?xml version="1.0" encoding="UTF-8"?>
<info>
<entry kind="dir" path="." revision="12345">
<url>https://svn.example.com/repo/trunk/lib/src/app/demos/basic</url>
<relative-url>^/trunk/lib/src/app/demos/basic</relative-url>
</entry>
</info>"#;
    let info = status::parse_repository_info(nested_trunk).unwrap();
    assert_eq!(info.branch.as_deref(), Some("trunk"));
    assert_eq!(info.revision, 12345);

    let nested_branch = br#"<?xml version="1.0" encoding="UTF-8"?>
<info>
<entry kind="dir" path="." revision="90">
<url>https://svn.example.com/repo/branches/release-2.0/src/app</url>
<relative-url>^/branches/release-2.0/src/app</relative-url>
</entry>
</info>"#;
    let info = status::parse_repository_info(nested_branch).unwrap();
    assert_eq!(info.branch.as_deref(), Some("branches/release-2.0"));
}

#[test]
fn merge_pane_changes_keeps_immediate_ignored_entries_without_duplicates() {
    let make = |path: &str, item: &str| Change {
        path: PathBuf::from(path),
        working_copy_root: PathBuf::from("."),
        item: item.into(),
        props: "none".into(),
        tree_conflicted: false,
        switched: false,
        external: false,
        wc_locked: false,
        local_lock: false,
        revision: None,
        repository: None,
    };
    let merged = status::merge_pane_changes(
        vec![
            make("modified.txt", "modified"),
            make("sub/child.txt", "added"),
        ],
        vec![
            make("modified.txt", "modified"),
            make("ignored.bin", "ignored"),
        ],
    );
    let pairs: Vec<_> = merged
        .iter()
        .map(|row| (row.path.to_str().unwrap(), row.item.as_str()))
        .collect();
    assert_eq!(
        pairs,
        vec![
            ("modified.txt", "modified"),
            ("sub/child.txt", "added"),
            ("ignored.bin", "ignored"),
        ]
    );
}
