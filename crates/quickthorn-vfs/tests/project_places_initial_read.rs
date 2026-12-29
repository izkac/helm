//! Project-places task 2.1: refuse configuration links and preserve ordinary read.
#![allow(clippy::expect_used)]
#![cfg(any(unix, windows))]

use quickthorn_vfs::{FileType, LocalProvider, VPath, VfsError, VfsProvider};

#[test]
fn project_places_configuration_read_refuses_a_final_symlink() {
    let directory = tempfile::tempdir().expect("temporary fixture root");
    let config_dir = directory.path().join("project/.quickthorn");
    std::fs::create_dir_all(&config_dir).expect("real .quickthorn directory");
    let private_bytes = b"version = 1\n# private bytes outside the project\n";
    let private_file = directory.path().join("private.toml");
    std::fs::write(&private_file, private_bytes).expect("private target file");
    let linked_file = config_dir.join("places.toml");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&private_file, &linked_file)
        .expect("fixture needs symlink creation; do not silently skip");
    #[cfg(windows)]
    std::os::windows::fs::symlink_file(&private_file, &linked_file)
        .expect("fixture needs Windows symlink privileges; do not silently skip");

    let provider = LocalProvider::new(directory.path().to_path_buf());
    let path = VPath::parse("/project/.quickthorn/places.toml").expect("linked config path");
    assert!(
        matches!(
            provider
                .metadata(&path)
                .expect("non-following metadata")
                .file_type,
            FileType::Symlink { .. }
        ),
        "fixture must reach a final link, not a regular configuration file"
    );

    let mut handle = provider
        .read(&path)
        .expect("ordinary read still follows links");
    let mut bytes = Vec::new();
    let mut chunk = vec![0; private_bytes.len() + 1];
    loop {
        let read = handle.read(&mut chunk).expect("read followed link target");
        if read == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..read]);
    }
    assert_eq!(bytes, private_bytes, "prove which bytes the link exposed");
    assert_eq!(
        provider.read_bounded_no_follow(&path, private_bytes.len()),
        Err(VfsError::LinkRefused {
            path: path.display()
        }),
        "configuration reads require the exact link refusal, not Unsupported or any other error",
    );
}
