use super::*;
use quickthorn_api::*;
use std::fs;

#[test]
fn malformed_profile_is_rejected_with_file_and_reason() {
    let dir = tempfile::tempdir().unwrap();
    let profiles = dir.path().join("profiles");
    fs::create_dir(&profiles).unwrap();
    for (fields, key, reason) in [
        ("program = 'echo'", "program", "unknown field"),
        (
            "[env]\nWORK = '{caches}/{unknown}'",
            "env.WORK",
            "placeholder",
        ),
        ("[env]\nWORK = '{caches}/../outside'", "env.WORK", "inside"),
        ("[env]\nPATH = '{tmp}'", "env.PATH", "reserved"),
        (
            "[env]\nQUICKTHORN_SESSION_ID = '{tmp}'",
            "env.QUICKTHORN_SESSION_ID",
            "reserved",
        ),
        (
            "[[folder]]\npath = '/outside'\nkind = 'cache'",
            "folder.path",
            "inside",
        ),
    ] {
        fs::write(
            profiles.join("example.toml"),
            format!("version = 1\nid = 'example'\ndescription = 'Example tool'\n{fields}\n"),
        )
        .unwrap();
        let error = ManagedStore::at(dir.path())
            .config()
            .unwrap_err()
            .to_string();
        assert!(error.contains("example.toml"), "{error}");
        assert!(error.contains(key) && error.contains(reason), "{error}");
    }
}

#[test]
fn profile_paths_reject_dot_space_components_and_colons() {
    let dir = tempfile::tempdir().unwrap();
    let profiles = dir.path().join("profiles");
    fs::create_dir(&profiles).unwrap();
    let store = ManagedStore::at(dir.path());
    for path in [
        ".. ",
        "sub/.. /..",
        "./x",
        "a:b",
        "name/child:stream",
        "sub//child",
        "sub/   ",
    ] {
        for (fields, setting) in [
            (
                format!("[[folder]]\npath = '{path}'\nkind = 'cache'"),
                "folder.path",
            ),
            (format!("detect = ['{path}']"), "detect"),
        ] {
            fs::write(
                profiles.join("example.toml"),
                format!("version = 1\nid = 'example'\ndescription = 'Example tool'\n{fields}\n"),
            )
            .unwrap();
            let Err(error) = store.config() else {
                panic!("expected rejection for {setting} {path:?}");
            };
            let error = error.to_string();
            assert!(
                error.contains("example.toml") && error.contains(setting),
                "{error}"
            );
        }
    }
}

#[cfg(windows)]
#[test]
fn profile_reserved_environment_names_are_case_insensitive_on_windows() {
    let dir = tempfile::tempdir().unwrap();
    let profiles = dir.path().join("profiles");
    fs::create_dir(&profiles).unwrap();
    fs::write(
        profiles.join("example.toml"),
        "version = 1\nid = 'example'\ndescription = 'Example tool'\n[env]\npath = '{tmp}'\n",
    )
    .unwrap();
    let error = ManagedStore::at(dir.path())
        .config()
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("env.path") && error.contains("reserved"),
        "{error}"
    );
}

#[test]
fn config_defaults_dormant_and_builtin_lifetimes() {
    let dir = tempfile::tempdir().unwrap();
    let effective = Documents::load(dir.path())
        .unwrap()
        .validate(dir.path())
        .unwrap();
    assert!(effective.roots.is_empty());
    assert_eq!(effective.kinds["tmp"], Some(1));
    assert_eq!(effective.kinds["scratch"], Some(7));
    assert_eq!(effective.kinds["worktree"], Some(14));
    assert_eq!(effective.kinds["evidence"], Some(30));
    assert_eq!(effective.kinds["cache"], None);
    fs::write(
        dir.path().join(PORTABLE),
        "version = 1\n[[root]]\nid='remote'\nmode='observe'\n",
    )
    .unwrap();
    let report = ManagedStore::at(dir.path())
        .report(ManagedReportQuery { root: None })
        .unwrap();
    assert!(report.roots[0].dormant);
    assert!(report.roots[0].folders.is_empty());
}

// Regression: a watched temp folder deleted after enrollment made every
// managed action, including removing that location, fail with
// "cannot inspect ... (os error 2)".
#[test]
fn deleted_mapped_folder_is_dormant_and_removable() {
    let dir = tempfile::tempdir().unwrap();
    let watched = dir.path().join("watched");
    fs::create_dir(&watched).unwrap();
    let store = ManagedStore::at(dir.path());
    store
        .edit_config(
            ManagedConfigEdit::AddRoot {
                id: "gone".into(),
                mode: ManagedRootMode::Observe,
                path: Some(watched.display().to_string()),
            },
            false,
        )
        .unwrap();
    fs::remove_dir(&watched).unwrap();

    let report = store.report(ManagedReportQuery { root: None }).unwrap();
    assert!(report.roots[0].dormant);
    store
        .edit_config(ManagedConfigEdit::RemoveRoot { id: "gone".into() }, false)
        .unwrap();
    assert!(store.config().unwrap().effective.roots.is_empty());
}

#[test]
fn remove_missing_excludes_session_and_unmapped_roots_and_rechecks_before_saving() {
    let dir = tempfile::tempdir().unwrap();
    let store = ManagedStore::at(dir.path());
    for id in ["session", "gone", "unmapped"] {
        let path = dir.path().join(id);
        fs::create_dir(&path).unwrap();
        store
            .edit_config(
                ManagedConfigEdit::AddRoot {
                    id: id.into(),
                    mode: ManagedRootMode::Allocate,
                    path: (id != "unmapped").then(|| path.display().to_string()),
                },
                false,
            )
            .unwrap();
    }
    store
        .edit_config(
            ManagedConfigEdit::Set {
                setting: "sessions.root".into(),
                value: "session".into(),
            },
            false,
        )
        .unwrap();
    let gone = dir.path().join("gone");
    fs::remove_dir(&gone).unwrap();
    fs::remove_dir(dir.path().join("session")).unwrap();
    let preview = store
        .edit_config(
            ManagedConfigEdit::RemoveMissing {
                reviewed: Default::default(),
            },
            true,
        )
        .unwrap();
    assert_eq!(preview.missing_locations.len(), 1);
    assert!(preview.missing_locations.contains_key("gone"));
    fs::create_dir(&gone).unwrap();
    let result = store.edit_config(
        ManagedConfigEdit::RemoveMissing {
            reviewed: preview.missing_locations,
        },
        false,
    );
    assert!(result
        .unwrap_err()
        .to_string()
        .contains("check for missing locations again"));
    assert_eq!(store.config().unwrap().effective.roots.len(), 3);
    assert!(gone.is_dir());
}

#[test]
fn config_fails_closed_with_fix_and_file_name() {
    let dir = tempfile::tempdir().unwrap();
    for (contents, expected) in [
        ("version=1\nunknown=[]", "unknown"),
        ("version=4", "version 4"),
        ("version = [", "configuration"),
        ("[policy]\nmax_retain_days=90", "version"),
        (
            "version=1\n[policy]\nmax_retain_days='forever'",
            "max_retain_days",
        ),
    ] {
        fs::write(dir.path().join(PORTABLE), contents).unwrap();
        let error = Documents::load(dir.path()).unwrap_err().to_string();
        assert!(error.contains(PORTABLE), "{error}");
        assert!(error.contains(expected), "{error}");
        assert!(error.contains("Fix"), "{error}");
    }
}

#[test]
fn config_rejects_volume_root() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().ancestors().last().unwrap();
    let error = ManagedStore::at(dir.path())
        .edit_config(
            ManagedConfigEdit::AddRoot {
                id: "volume".into(),
                mode: ManagedRootMode::Observe,
                path: Some(path.display().to_string()),
            },
            true,
        )
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("volume root") && error.contains(LOCAL),
        "{error}"
    );
}

#[test]
fn lease_rejects_invalid_json_and_preserves_extension_data() {
    use serde_json::json;
    let valid = json!({"schema":"quickthorn.lease/v1","kind":"tmp","producer":"runner","created":"2026-12-03T08:00:00Z","extension":{"x":[1,2]}});
    let parse = |value: &serde_json::Value| lease::Lease::parse(value.to_string().as_bytes());
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&parse(&valid).unwrap().encode().unwrap())
            .unwrap(),
        valid
    );
    let large_extension = br#"{"schema":"quickthorn.lease/v1","kind":"tmp","producer":"runner","created":"2026-12-03T08:00:00Z","extension":123456789012345678901234567890}"#;
    let reencoded = lease::Lease::parse(large_extension)
        .unwrap()
        .encode()
        .unwrap();
    assert!(std::str::from_utf8(&reencoded)
        .unwrap()
        .contains("123456789012345678901234567890"));
    let extreme_extension = br#"{"schema":"quickthorn.lease/v1","kind":"tmp","producer":"runner","created":"2026-12-03T08:00:00Z","extension":[1e1000]}"#;
    let reencoded = lease::Lease::parse(extreme_extension)
        .unwrap()
        .encode()
        .unwrap();
    assert!(std::str::from_utf8(&reencoded)
        .unwrap()
        .contains("[1e1000]"));
    for (key, value, reason) in [
        (
            "schema",
            json!("quickthorn.lease/v2"),
            "unsupported-version",
        ),
        ("pin", json!("yes"), "pin"),
        ("path", json!(null), "path"),
        ("created", json!("yesterday"), "created"),
        ("producer", json!(false), "producer"),
    ] {
        let mut invalid = valid.clone();
        invalid[key] = value;
        assert!(parse(&invalid).unwrap_err().to_string().contains(reason));
    }
    for key in ["schema", "kind", "producer", "created"] {
        let mut missing = valid.clone();
        missing.as_object_mut().unwrap().remove(key);
        assert!(parse(&missing).unwrap_err().to_string().contains(key));
    }
    assert!(lease::Lease::parse(&vec![b' '; 16 * 1024 + 1])
        .unwrap_err()
        .to_string()
        .contains("16 KiB"));
    for input in [
        br#"{"kind":"tmp","kind":"cache"}"#.as_slice(),
        br#"{"future":[{"id":1e1000,"\u0069d":2}]}"#,
    ] {
        assert!(lease::Lease::parse(input)
            .unwrap_err()
            .to_string()
            .contains("duplicate key"));
    }
}

#[cfg(unix)]
#[test]
fn adoption_with_replace_still_refuses_lease_links() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let root = base.join("root");
    let folder = root.join("child");
    fs::create_dir_all(&folder).unwrap();
    let store = ManagedStore::at(base.join("config"));
    store
        .edit_config(
            ManagedConfigEdit::AddRoot {
                id: "scratch".into(),
                mode: ManagedRootMode::Observe,
                path: Some(root.display().to_string()),
            },
            false,
        )
        .unwrap();
    let target = base.join("outside.json");
    fs::write(&target, b"target should never be read").unwrap();
    let link = folder.join(lease::FILE_NAME);
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let error = store
        .command(
            ManagedFolderCommand::Adopt {
                path: folder.display().to_string(),
                kind: "scratch".into(),
                why: None,
                replace: true,
            },
            false,
        )
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("link refused") && error.contains(".quickthorn-lease.json"),
        "{error}"
    );
    assert!(fs::symlink_metadata(link).unwrap().is_symlink());
    assert_eq!(fs::read(target).unwrap(), b"target should never be read");
}

#[test]
fn report_classifies_fake_folders_and_counts_scan_work() {
    use chrono::DateTime;
    use quickthorn_testkit::FakeVfs;
    use quickthorn_vfs::VPath;
    let path = Path::new(if cfg!(windows) {
        r"C:\managed"
    } else {
        "/managed"
    });
    let root = config::EffectiveRoot {
        id: "scratch".into(),
        mode: ManagedRootMode::Observe,
        path: Some(path.into()),
        kind: None,
        kinds: None,
        layout: quickthorn_api::ManagedRootLayout::Flat,
        retain_days: None,
        quarantine_days: None,
        auto_quarantine: None,
        auto_purge: None,
        low_free_space_bytes: None,
    };
    let mut documents = Documents::default();
    documents.portable.pin.push(config::Pin {
        path: path.join("a"),
        identity: None,
    });
    let config = documents.validate(Path::new("/settings")).unwrap();
    let lease = |extra: &str| {
        format!(
            r#"{{"schema":"quickthorn.lease/v1","kind":"tmp","producer":"runner","created":"2026-12-03T08:00:00Z"{extra}}}"#,
        )
    };
    let a_path = serde_json::to_string(&path.join("a")).unwrap();
    let c_path = serde_json::to_string(&path.join("c")).unwrap();
    let fake = FakeVfs::builder()
        .dir("/a")
        .file_with_content("/a/.quickthorn-lease.json", lease(r#","retainUntil":"2028-01-01T00:00:00Z""#))
        .dir("/b")
        .file_with_content("/b/.quickthorn-lease.json", lease(&format!(r#","path":{a_path}"#)))
        .file("/b/.keep", 0)
        .dir("/c")
        .file_with_content("/c/.quickthorn-lease.json", lease(&format!(r#","pin":true,"path":{c_path}"#)))
        .dir("/d")
        .dir("/.quickthorn-new-abcd12")
        .dir("/e")
        .file_with_content("/e/.quickthorn-lease.json", lease(r#","retainUntil":"2028-01-01T00:00:00Z""#))
        .dir("/f")
        .file_with_content("/f/.quickthorn-lease.json", lease(r#","retainUntil":"2026-12-03T08:01:00Z""#))
        .dir("/g")
        .file_with_content("/g/.quickthorn-lease.json", br#"{"schema":"quickthorn.lease/v2","kind":"tmp","producer":"runner","created":"2026-12-03T08:00:00Z"}"#.to_vec())
        .dir("/h")
        .file_with_content("/h/.quickthorn-lease.json", br#"{"schema":"quickthorn.lease/v1","kind":"cache","producer":"runner","created":"2026-12-03T08:00:00Z","retainUntil":"2026-12-04T08:00:00Z"}"#.to_vec())
        .dir("/i")
        .symlink("/i/.quickthorn-lease.json", Some(quickthorn_vfs::TargetKind::File))
        .build();
    let mut budget = 1;
    let report = report::scan_root(
        &fake,
        &VPath::root(),
        &root,
        &documents,
        &config,
        DateTime::from_timestamp(1_800_000_000, 0).unwrap(),
        &mut budget,
    );
    let [staging, a, b, c, d, e, f, g, h, i] = report.folders.as_slice() else {
        panic!("ten folders")
    };
    assert!(staging
        .reasons
        .iter()
        .any(|reason| reason == "Unfinished folder creation by Quickthorn; safe to delete"));
    assert_eq!(budget, 0);
    assert!(matches!(a.size, ManagedSize::Known { bytes } if bytes > 0));
    assert_eq!(a.state, ManagedLeaseState::Unbound);
    assert_eq!(a.kind.as_deref(), Some("tmp"));
    assert_eq!(a.pins, [ManagedPin::User]);
    assert!(a.retain_until.is_none());
    assert!(a.reasons.iter().any(|reason| reason.contains("clamped")));
    assert_eq!(b.size, ManagedSize::Pending);
    assert_eq!(b.state, ManagedLeaseState::PathMismatch);
    assert_eq!(b.pins, [ManagedPin::KeepFile]);
    assert_eq!(c.pins, [ManagedPin::Producer]);
    assert_eq!(d.state, ManagedLeaseState::Unclassified);
    assert!(d.retain_until.is_none());
    assert_eq!(e.retain_until.as_deref(), Some("2027-03-03T08:00:00+00:00"));
    assert!(e.reasons.iter().any(|reason| reason.contains("clamped")));
    assert_eq!(f.retain_until.as_deref(), Some("2026-12-04T08:00:00+00:00"));
    assert_eq!(g.state, ManagedLeaseState::Invalid);
    assert!(g
        .reasons
        .iter()
        .any(|reason| reason.contains("quickthorn.lease/v2")
            && reason.contains(".quickthorn-lease.json")
            && reason.contains("--replace")));
    assert_eq!(h.kind.as_deref(), Some("cache"));
    assert!(h.retain_until.is_none());
    assert_eq!(i.state, ManagedLeaseState::Invalid);
    assert!(i
        .reasons
        .iter()
        .any(|reason| reason.contains(".quickthorn-lease.json")
            && reason.contains("link")
            && reason.contains("Fix")));
    assert!(!i.reasons.iter().any(|reason| reason.contains("--replace")));
}
