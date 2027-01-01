use proptest::prelude::*;
use quickthorn_platform::elevation::*;

fn plan() -> Review {
    let parent = Fingerprint {
        volume: 1,
        id: [2, 3],
        directory: true,
        size: 0,
        modified: 123,
        links: 1,
    };
    Review {
        origin: 7,
        user: "1000".into(),
        actions: vec![Action::CreateDirectory {
            destination: Destination {
                path: if cfg!(windows) { r"C:\test" } else { "/test" }.into(),
                parent,
                replace: None,
            },
            mode: None,
        }],
    }
}

proptest! {
    #[test]
    fn round_trip_and_separate_review_from_launch(origin in 1u64..u64::MAX, at in 0u64..u64::MAX-121) {
        let mut review=plan();
        review.origin=origin;
        let first=review.launch(17,at).unwrap();
        let second=review.launch(18,at+1).unwrap();
        let bytes=first.bytes().unwrap();
        let canonical=serde_json::to_vec(&review).unwrap();
        prop_assert!(bytes.windows(canonical.len()).any(|part|part==canonical));
        prop_assert_eq!(first.digest().unwrap(),blake3::hash(&bytes).to_hex().to_string());
        let decoded=Manifest::decode(&bytes).unwrap();
        prop_assert_eq!(decoded.review.digest().unwrap(), second.review.digest().unwrap());
        prop_assert_ne!(first.digest().unwrap(), second.digest().unwrap());
        prop_assert_eq!(decoded,first);
        let Action::CreateDirectory{destination,..}=&mut review.actions[0] else {unreachable!()};
        destination.parent.modified+=1;
        prop_assert_ne!(review.digest().unwrap(),second.review.digest().unwrap());
    }
}

#[test]
fn rejects_empty_oversized_and_unsafe_input_before_transport() {
    let mut review = plan();
    review.actions.clear();
    assert!(review.launch(1, 1).is_err());
    review.actions = vec![plan().actions.remove(0); 4097];
    assert!(review.launch(1, 1).is_err());
    let mut review = plan();
    for bad in [
        "relative",
        r"\\server\share",
        r"C:\file:stream",
        r"\\?\GLOBALROOT\file",
        "/tmp/../x",
        "/a\0b",
    ] {
        let Action::CreateDirectory { destination, .. } = &mut review.actions[0] else {
            unreachable!()
        };
        destination.path = bad.into();
        assert!(review.launch(1, 1).is_err(), "{bad}");
    }
    assert!(Manifest::decode(&vec![0; 1_048_577]).is_err());
}

#[test]
fn frames_are_bounded_on_both_ends() {
    let mut bytes = Vec::new();
    write_frame(&mut bytes, b"data", 4096).unwrap();
    assert_eq!(read_frame(&mut &bytes[..], 4096).unwrap(), b"data");
    assert!(read_frame(&mut &u32::MAX.to_le_bytes()[..], 4096).is_err());
    assert!(write_frame(&mut bytes, &[0; 4097], 4096).is_err());
}

#[cfg(any(windows, target_os = "linux"))]
mod executor {
    use super::*;
    use std::fs;
    use std::path::Path;
    fn copy(root: &Path) -> Result<Action, Outcome> {
        let src = root.join("in");
        let dst = root.join("out");
        Ok(Action::CopyFile {
            source: Source {
                identity: fingerprint(&src)?,
                path: src,
            },
            destination: Destination {
                path: dst,
                parent: fingerprint(root)?,
                replace: None,
            },
        })
    }
    #[test]
    fn publish_only_the_reviewed_bytes_and_clean_up_after_abort() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("in"), vec![2; 512 * 1024]).unwrap();
        let action = copy(root).unwrap();
        let mut copied = 0;
        assert_eq!(
            execute(&action, |n| {
                copied = n;
                n == 0
            }),
            Outcome::NotAttempted
        );
        assert!(copied > 0 && copied < 512 * 1024);
        assert_eq!(fs::read_dir(root).unwrap().count(), 1);
        let action = copy(root).unwrap();
        assert_eq!(execute(&action, |_| true), Outcome::Done);
        assert_eq!(fs::read(root.join("out")).unwrap(), vec![2; 512 * 1024]);
        assert_eq!(fs::read_dir(root).unwrap().count(), 2);
    }
    /// F128: a copy made as administrator keeps what an ordinary copy keeps.
    #[test]
    fn a_copy_keeps_the_date_and_marks_and_an_abort_at_any_point_leaves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let src = root.join("in");
        let out = root.join("out");
        fs::write(&src, "body").unwrap();
        #[cfg(windows)]
        let mark = "[ZoneTransfer]\r\nZoneId=3\r\n";
        #[cfg(windows)]
        {
            fs::write(root.join("in:Zone.Identifier"), mark).unwrap();
            fs::write(root.join("in:large"), vec![7; 300 * 1024]).unwrap();
        }
        let date = std::time::UNIX_EPOCH + std::time::Duration::new(1_000_000_000, 123_456_700);
        let file = fs::File::options().write(true).open(&src).unwrap();
        file.set_modified(date).unwrap();
        drop(file);
        #[cfg(windows)]
        assert!(std::process::Command::new("attrib")
            .args(["+R", "+H", "+S", "-A"])
            .arg(&src)
            .status()
            .unwrap()
            .success());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&src, fs::Permissions::from_mode(0o4576)).unwrap();
        }

        let mut stop_at = 1;
        loop {
            // An aborted attempt moves the folder's date, so review again.
            let action = copy(root).unwrap();
            let mut calls = 0;
            let outcome = execute(&action, |_| {
                calls += 1;
                calls < stop_at
            });
            if outcome == Outcome::Done {
                break;
            }
            assert_eq!(outcome, Outcome::NotAttempted, "stopped at {stop_at}");
            assert_eq!(fs::read_dir(root).unwrap().count(), 1, "at {stop_at}");
            stop_at += 1;
        }
        assert!(stop_at > 3);

        let meta = fs::metadata(&out).unwrap();
        assert_eq!(fs::read(&out).unwrap(), b"body");
        assert_eq!(meta.modified().unwrap(), date);
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            // Read-only, hidden and system.
            assert_eq!(meta.file_attributes() & 0x7, 0x7);
            assert_eq!(
                fs::read_to_string(root.join("out:Zone.Identifier")).unwrap(),
                mark
            );
            assert_eq!(
                fs::read(root.join("out:large")).unwrap(),
                vec![7; 300 * 1024]
            );
            for path in [&src, &out] {
                std::process::Command::new("attrib")
                    .args(["-R", "-H", "-S"])
                    .arg(path)
                    .status()
                    .unwrap();
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // Never set-user-ID, and never writable by group or others.
            assert_eq!(meta.permissions().mode() & 0o7777, 0o554);
        }
    }
    #[test]
    fn changed_source_unexpected_target_and_hard_link_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let src = root.join("in");
        fs::write(&src, "before").unwrap();
        let action = copy(root).unwrap();
        fs::write(&src, "after").unwrap();
        assert!(matches!(
            execute(&action, |_| true),
            Outcome::Changed { .. }
        ));
        let action = copy(root).unwrap();
        fs::write(root.join("out"), "theirs").unwrap();
        assert_eq!(execute(&action, |_| true), Outcome::DestinationOccupied);
        assert_eq!(fs::read(root.join("out")).unwrap(), b"theirs");
        fs::hard_link(&src, root.join("link")).unwrap();
        fs::hard_link(root.join("out"), root.join("second")).unwrap();
        let mut replacement = copy(root).unwrap();
        if let Action::CopyFile { destination, .. } = &mut replacement {
            destination.replace = Some(fingerprint(&destination.path).unwrap());
        }
        assert_eq!(execute(&replacement, |_| true), Outcome::MultipleHardLinks);
        assert_eq!(fs::read(root.join("second")).unwrap(), b"theirs");
        let action = Action::SetAttributes {
            source: Source {
                identity: fingerprint(&src).unwrap(),
                path: src,
            },
            attributes: Attributes {
                mtime: Some(1_600_000_000),
                ..Default::default()
            },
        };
        assert_eq!(execute(&action, |_| true), Outcome::MultipleHardLinks);
    }
    #[test]
    fn replaced_directory_cannot_redirect_a_copy() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("folder");
        let other = dir.path().join("other");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("in"), "safe").unwrap();
        let action = copy(&root).unwrap();
        fs::rename(&root, &other).unwrap();
        #[cfg(windows)]
        assert!(std::process::Command::new("cmd")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(&root)
            .arg(&other)
            .status()
            .unwrap()
            .success());
        #[cfg(unix)]
        std::os::unix::fs::symlink(&other, &root).unwrap();
        assert_eq!(execute(&action, |_| true), Outcome::LinkOnPath);
        assert!(!other.join("out").exists());
    }
}

// The administrator helper exists on Linux and Windows only.
#[cfg(any(target_os = "linux", windows))]
#[test]
fn helper_refuses_tampering_expiry_replay_and_another_user() {
    let request = plan().launch(20, 100).unwrap();
    let bytes = request.bytes().unwrap();
    let digest = request.digest().unwrap();
    let mut once = Admission::default();
    assert_eq!(
        once.accept(&bytes, &digest, "1000", 100),
        Ok(request.clone())
    );
    assert_eq!(
        once.accept(&bytes, &digest, "1000", 101),
        Err(Refusal::Replay)
    );
    assert_eq!(
        Admission::default().accept(&bytes, &digest, "0", 100),
        Err(Refusal::WrongUser)
    );
    assert_eq!(
        Admission::default().accept(&bytes, &digest, "1000", 221),
        Err(Refusal::Expired)
    );
    let mut tampered = bytes;
    tampered[1] ^= 1;
    assert_eq!(
        Admission::default().accept(&tampered, &digest, "1000", 100),
        Err(Refusal::DigestMismatch)
    );
}

/// F129: a folder made as administrator can be opened by the user.
#[cfg(target_os = "linux")]
#[test]
fn a_new_folder_keeps_the_copied_permissions_and_is_never_writable_by_others() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    for (name, mode, expected) in [
        ("new", None, 0o755),
        ("private", Some(0o700), 0o700),
        ("open", Some(0o777), 0o755),
        ("locked", Some(0o050), 0o750),
    ] {
        let path = temp.path().join(name);
        let action = Action::CreateDirectory {
            destination: Destination {
                path: path.clone(),
                parent: fingerprint(temp.path()).unwrap(),
                replace: None,
            },
            mode,
        };
        assert_eq!(execute(&action, |_| true), Outcome::Done);
        let actual = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(actual & 0o7777, expected, "{name}");
    }
}

#[test]
#[cfg(any(windows, target_os = "linux"))]
fn installation_rejects_missing_and_writable_helpers() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("quickthorn-elevate");
    assert_eq!(check_installation(&path), Err(Unavailable::HelperMissing));
    std::fs::write(&path, "untrusted").unwrap();
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o777)).unwrap();
    }
    assert_eq!(
        check_installation(&path),
        Err(Unavailable::HelperNotProtected)
    );
}

#[cfg(windows)]
#[test]
fn installation_recognizes_system_owned_binary_under_protected_ancestors() {
    let path = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap())
        .join(r"System32\whoami.exe");
    assert_eq!(check_installation(&path), Ok(()));
}

#[cfg(target_os = "linux")]
#[test]
fn linux_new_entries_inherit_the_destination_owner_and_group() {
    use std::os::unix::fs::{chown, MetadataExt};
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("home");
    std::fs::create_dir(&dir).unwrap();
    // Also cover a root helper with an unprivileged parent on root CI runners.
    // SAFETY: geteuid has no pointer arguments.
    if unsafe { libc::geteuid() } == 0 {
        chown(&dir, Some(65534), Some(65534)).unwrap();
    }
    let src = temp.path().join("source");
    std::fs::write(&src, "bytes").unwrap();
    for folder in [true, false] {
        let path = dir.join(if folder { "folder" } else { "file" });
        let destination = Destination {
            path: path.clone(),
            parent: fingerprint(&dir).unwrap(),
            replace: None,
        };
        let action = if folder {
            Action::CreateDirectory {
                destination,
                mode: None,
            }
        } else {
            Action::CopyFile {
                source: Source {
                    identity: fingerprint(&src).unwrap(),
                    path: src.clone(),
                },
                destination,
            }
        };
        assert_eq!(execute(&action, |_| true), Outcome::Done);
        let owner = std::fs::metadata(&dir).unwrap();
        let entry = std::fs::metadata(&path).unwrap();
        assert_eq!((owner.uid(), owner.gid()), (entry.uid(), entry.gid()));
        // SAFETY: geteuid reads process credentials without pointers.
        if !folder && unsafe { libc::geteuid() } == 0 {
            let source = Source {
                path: path.clone(),
                identity: fingerprint(&path).unwrap(),
            };
            let destination = Destination {
                path: dir.join("moved"),
                parent: fingerprint(&dir).unwrap(),
                replace: None,
            };
            for operation in [
                Action::Rename {
                    source: source.clone(),
                    destination,
                },
                Action::RemoveFile { source },
            ] {
                assert!(
                    matches!(execute(&operation,|_|true),Outcome::Failed{reason} if reason.contains("another process"))
                );
                assert_eq!(std::fs::read(&path).unwrap(), b"bytes");
                assert!(!dir.join("moved").exists());
            }
        }
    }
}
