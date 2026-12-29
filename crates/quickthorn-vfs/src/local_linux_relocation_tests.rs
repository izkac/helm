use super::*;

#[test]
fn guarded_native_directory_relocation_refuses_a_late_destination_parent_swap() {
    for link in [false, true] {
        assert_late_destination_parent_refused(link);
    }
}

#[allow(clippy::expect_used)] // Test fixture setup and assertions.
fn assert_late_destination_parent_refused(link: bool) {
    let temp = tempfile::tempdir().expect("test directory");
    let root = temp.path();
    let source = root.join("source");
    let parent = root.join("quarantine");
    let pinned_parent = root.join("old-parent");
    let outside = root.join("outside");
    for path in [&source, &parent, &outside] {
        fs::create_dir(path).expect("fixture directory");
    }
    fs::write(source.join("kept"), b"original contents").expect("data");
    let provider = LocalProvider::new(root.to_path_buf());
    let from = VPath::parse("/source").expect("source");
    let to = VPath::parse("/quarantine/moved").expect("destination");
    let identity = provider
        .capture_directory_relocation_identity(&from)
        .expect("native proof");
    let guard = UndoBackupTag::new("quarantine-parent-race").expect("guard tag");
    let mut swap_just_before_publish = |checkpoint| {
        if checkpoint == RELOCATE_BEFORE_PUBLISH {
            fs::rename(&parent, &pinned_parent).expect("move approved target parent");
            if link {
                std::os::unix::fs::symlink(&outside, &parent).expect("insert new route");
            } else {
                fs::create_dir(&parent).expect("insert replacement directory on the same volume");
            }
        }
        Ok(())
    };
    assert!(provider
        .relocate_if_identity_matches_with_test_hook(
            &from,
            &to,
            &identity,
            &guard,
            &mut swap_just_before_publish
        )
        .is_err());
    assert_eq!(
        fs::read(source.join("kept")).expect("rolled-back data"),
        b"original contents"
    );
    assert!(!outside.join("moved").exists());
    assert!(!parent.join("moved").exists());
    assert!(!pinned_parent.join("moved").exists());
}

#[test]
fn guarded_native_directory_relocation_returns_a_replacement_to_its_original_name() {
    let temp = tempfile::tempdir().expect("test directory");
    let source = temp.path().join("source");
    let old = temp.path().join("old-source");
    fs::create_dir(&source).expect("source folder");
    fs::write(source.join("original"), b"original contents").expect("original data");

    let provider = LocalProvider::new(temp.path().to_path_buf());
    let from = VPath::parse("/source").expect("source path");
    let to = VPath::parse("/destination").expect("destination path");
    let identity = provider
        .capture_directory_relocation_identity(&from)
        .expect("capture native identity");
    let tag = UndoBackupTag::new("quarantine-source-swap").expect("valid guard tag");
    let mut swap_just_before_parking = |checkpoint| {
        if checkpoint == RELOCATE_BEFORE_QUARANTINE {
            fs::rename(&source, &old).expect("move original aside");
            fs::create_dir(&source).expect("replacement folder");
            fs::write(source.join("replacement"), b"replacement contents")
                .expect("replacement data");
        }
        Ok(())
    };

    assert_eq!(
        provider
            .relocate_if_identity_matches_with_test_hook(
                &from,
                &to,
                &identity,
                &tag,
                &mut swap_just_before_parking,
            )
            .expect("guarded relocation"),
        GuardedRelocationOutcome::Stale
    );
    assert_eq!(
        fs::read(source.join("replacement")).expect("replacement returned"),
        b"replacement contents"
    );
    assert_eq!(
        fs::read(old.join("original")).expect("original kept"),
        b"original contents"
    );
    assert!(!temp.path().join("destination").exists());
    assert!(!temp
        .path()
        .join(format!(".quickthorn-staging.relocation.{}", tag.as_str()))
        .exists());
}
