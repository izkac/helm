//! F133: a copy above 64 KiB can be undone too, on a real drive, and Undo
//! still refuses whatever somebody changed.

#![cfg(any(target_os = "linux", windows))]
#![allow(clippy::expect_used, clippy::panic)]

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use quickthorn_ops::{
    ConflictPolicy, Engine, EngineUndoStatus, JobRequest, JobSpec, JobState, Journal,
    ProviderIdentity,
};
use quickthorn_vfs::{LocalProvider, MountTable, MountedProvider, VPath, VfsProvider};
use tempfile::TempDir;

/// Around every size at which a local copy changes how it works, and one
/// above the largest file that is copied as part of a group.
const SIZES: [u64; 7] = [
    64 * 1024,
    64 * 1024 + 1,
    200_000,
    256 * 1024 + 1,
    1024 * 1024 + 1,
    5_000_000,
    16 * 1024 * 1024 + 1,
];

struct Disk {
    engine: Engine,
    root: TempDir,
    _queue: TempDir,
}

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid path")
}

impl Disk {
    /// `None` where the temporary folder's drive cannot prove anything.
    fn new() -> Option<Self> {
        let root = tempfile::tempdir().expect("root");
        let queue = tempfile::tempdir().expect("queue");
        let mut table = MountTable::new();
        for folder in ["from", "to"] {
            let real = root.path().join(folder);
            fs::create_dir(&real).expect("folder");
            let provider = LocalProvider::new(real);
            if !provider.capabilities().strong_mutation_proof {
                return None;
            }
            table.mount(vp(&format!("/{folder}")), Arc::new(provider));
        }
        let mounted = MountedProvider::new(table);
        let identity = mounted.stable_undo_identity().expect("identity");
        let engine = Engine::open_with_provider_identity(
            mounted.as_provider(),
            ProviderIdentity::new(identity),
            Journal::open(queue.path().join("queue.jsonl")).expect("journal"),
            |_| {},
        )
        .expect("engine");
        Some(Self {
            engine,
            root,
            _queue: queue,
        })
    }

    fn at(&self, path: &str) -> PathBuf {
        self.root.path().join(path)
    }

    fn run(&self, request: JobRequest) {
        let job = self
            .engine
            .submit(JobSpec::new(request, ConflictPolicy::Overwrite))
            .expect("submit");
        assert_eq!(self.engine.wait(job), Some(JobState::Completed));
    }

    fn copy(&self, names: &[String]) {
        self.run(JobRequest::Copy {
            sources: names.iter().map(|n| vp(&format!("/from/{n}"))).collect(),
            destination: vp("/to"),
        });
        // Else a test that expects a refusal would pass without a check.
        assert!(
            matches!(self.engine.undo_status(), EngineUndoStatus::Ready(_)),
            "{names:?}: {:?}",
            self.engine.undo_status()
        );
    }

    fn undo(&self) {
        let reverse = self.engine.submit_undo().expect("undo is offered");
        assert_eq!(self.engine.wait(reverse), Some(JobState::Completed));
    }

    /// Undo must not change anything, whether it refuses at once or later.
    fn undo_is_refused(&self) {
        if let Ok(reverse) = self.engine.submit_undo() {
            assert_ne!(self.engine.wait(reverse), Some(JobState::Completed));
        }
    }

    fn names_in(&self, folder: &str) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(self.at(folder))
            .expect("folder")
            .map(|entry| entry.expect("entry").file_name().to_string_lossy().into())
            .collect();
        names.sort();
        names
    }
}

fn write(path: PathBuf, byte: u8, size: u64) {
    fs::write(path, vec![byte; size as usize]).expect("write");
}

#[test]
fn a_new_copy_of_any_size_can_be_undone() {
    let Some(disk) = Disk::new() else { return };
    let names: Vec<String> = SIZES.iter().map(|size| format!("{size}.bin")).collect();
    for (name, size) in names.iter().zip(SIZES) {
        write(disk.at("from").join(name), b'n', size);
    }

    // One at a time and all together: the engine groups them differently.
    for name in &names {
        disk.copy(std::slice::from_ref(name));
        disk.undo();
        assert_eq!(disk.names_in("to"), Vec::<String>::new(), "{name}");
    }
    disk.copy(&names);
    disk.undo();
    assert_eq!(disk.names_in("to"), Vec::<String>::new());
    assert_eq!(disk.names_in("from").len(), names.len());
}

#[test]
fn a_replaced_file_of_any_size_comes_back() {
    let Some(disk) = Disk::new() else { return };
    let names: Vec<String> = SIZES.iter().map(|size| format!("{size}.bin")).collect();
    for (name, size) in names.iter().zip(SIZES) {
        write(disk.at("from").join(name), b'n', size);
        write(disk.at("to").join(name), b'o', size);
    }
    let mut groups: Vec<&[String]> = names.chunks(1).collect();
    groups.push(&names);

    for group in groups {
        disk.copy(group);
        for name in group {
            assert_eq!(fs::read(disk.at("to").join(name)).expect("new")[0], b'n');
        }
        disk.undo();
        // The old files, and nothing hidden beside them.
        assert_eq!(disk.names_in("to").len(), names.len());
        for (name, size) in names.iter().zip(SIZES) {
            let old = fs::read(disk.at("to").join(name)).expect("old");
            assert!(old.len() as u64 == size && old.iter().all(|&b| b == b'o'));
        }
    }
}

#[test]
fn an_edit_that_keeps_size_and_date_is_never_undone_away() {
    for replaced in [false, true] {
        let Some(disk) = Disk::new() else { return };
        write(disk.at("from/f.bin"), b'n', 1_000_000);
        if replaced {
            write(disk.at("to/f.bin"), b'o', 1_000_000);
        }
        disk.copy(&["f.bin".into()]);

        let target = disk.at("to/f.bin");
        let date = fs::metadata(&target)
            .and_then(|m| m.modified())
            .expect("date");
        {
            use std::io::{Seek as _, SeekFrom, Write as _};
            let mut edit = fs::File::options().write(true).open(&target).expect("open");
            edit.seek(SeekFrom::Start(500_000)).expect("seek");
            edit.write_all(b"edited").expect("edit");
            edit.set_modified(date).expect("same date");
        }
        assert_eq!(fs::metadata(&target).expect("meta").len(), 1_000_000);

        disk.undo_is_refused();
        assert_eq!(
            &fs::read(&target).expect("kept")[500_000..500_006],
            b"edited"
        );
    }
}

#[test]
fn another_file_under_the_same_name_is_never_undone_away() {
    let Some(disk) = Disk::new() else { return };
    write(disk.at("from/f.bin"), b'n', 1_000_000);
    disk.copy(&["f.bin".into()]);

    let target = disk.at("to/f.bin");
    let date = fs::metadata(&target)
        .and_then(|m| m.modified())
        .expect("date");
    write(disk.at("to/other"), b'n', 1_000_000);
    let other = fs::File::options().write(true).open(disk.at("to/other"));
    other.expect("open").set_modified(date).expect("same date");
    fs::rename(disk.at("to/other"), &target).expect("replace");

    disk.undo_is_refused();
    assert!(target.exists());
}

/// Windows may settle a file's times only when its writer closes it.
#[test]
#[cfg(windows)]
fn a_file_somebody_is_writing_to_is_left_alone_until_they_are_done() {
    use std::io::Write as _;
    use std::os::windows::fs::OpenOptionsExt as _;

    let Some(disk) = Disk::new() else { return };
    write(disk.at("from/f.bin"), b'n', 1_000_000);
    disk.copy(&["f.bin".into()]);

    // Shared for everything, so nothing but Quickthorn's own check can object.
    let mut writer = fs::File::options()
        .write(true)
        .share_mode(0x1 | 0x2 | 0x4)
        .open(disk.at("to/f.bin"))
        .expect("open");
    writer.write_all(b"edited").expect("edit");
    disk.undo_is_refused();
    drop(writer);
    disk.undo_is_refused();
    assert_eq!(
        &fs::read(disk.at("to/f.bin")).expect("kept")[..6],
        b"edited"
    );
}

#[test]
fn a_read_only_copy_can_be_undone() {
    let Some(disk) = Disk::new() else { return };
    let source = disk.at("from/f.bin");
    write(source.clone(), b'n', 1_000_000);
    let mut rights = fs::metadata(&source).expect("meta").permissions();
    rights.set_readonly(true);
    fs::set_permissions(&source, rights).expect("read-only");

    disk.copy(&["f.bin".into()]);
    disk.undo();
    assert_eq!(disk.names_in("to"), Vec::<String>::new());

    #[cfg(windows)]
    {
        let mut rights = fs::metadata(&source).expect("meta").permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        rights.set_readonly(false);
        fs::set_permissions(&source, rights).expect("removable");
    }
}

/// A rename moves the change time that the older copy step remembers. Up to a
/// limit the file is read to carry that step over; a larger one is not, and
/// then the older step must refuse instead of guessing.
#[test]
fn after_an_undone_rename_the_copy_is_undone_or_refused_but_never_guessed() {
    for (size, carried) in [(1_000_000, true), (64 * 1024 * 1024 + 1, false)] {
        let Some(disk) = Disk::new() else { return };
        let source = fs::File::create(disk.at("from/f.bin")).expect("source");
        source.set_len(size).expect("size");
        drop(source);
        disk.copy(&["f.bin".into()]);
        disk.run(JobRequest::Rename {
            from: vp("/to/f.bin"),
            to: vp("/to/g.bin"),
        });
        disk.undo();
        assert_eq!(disk.names_in("to"), ["f.bin"]);
        if carried {
            disk.undo();
            assert_eq!(disk.names_in("to"), Vec::<String>::new());
        } else {
            disk.undo_is_refused();
            assert_eq!(disk.names_in("to"), ["f.bin"]);
        }
    }
}

/// F134: putting a replaced file back renames it, which moves the change time
/// that the step before the overwrite remembers.
#[test]
fn every_copy_over_the_same_files_can_be_undone_in_turn() {
    let names = ["1000.bin", "65536.bin", "200000.bin", "folder"].map(String::from);
    let write_all = |disk: &Disk, byte| {
        fs::create_dir_all(disk.at("from/folder")).expect("folder");
        for size in [1_000, 65_536, 200_000] {
            write(disk.at(&format!("from/{size}.bin")), byte, size);
            write(disk.at(&format!("from/folder/{size}.bin")), byte, size);
        }
    };
    // One at a time and all together: the engine groups them differently.
    for (name, group) in [(&names[2], 2..3), (&names[3], 0..4)] {
        for last_moves in [false, true] {
            let Some(disk) = Disk::new() else { return };
            for byte in [b'1', b'2', b'3'] {
                write_all(&disk, byte);
                if byte == b'3' && last_moves {
                    disk.run(JobRequest::Move {
                        sources: names[group.clone()]
                            .iter()
                            .map(|n| vp(&format!("/from/{n}")))
                            .collect(),
                        destination: vp("/to"),
                    });
                } else {
                    disk.copy(&names[group.clone()]);
                }
            }
            for byte in [b'2', b'1'] {
                disk.undo();
                let file = match name.as_str() {
                    "folder" => disk.at("to/folder/200000.bin"),
                    file => disk.at("to").join(file),
                };
                let old = fs::read(file).expect("the version before");
                assert!(old.len() == 200_000 && old.iter().all(|&b| b == byte));
            }
            disk.undo();
            assert_eq!(disk.names_in("to"), Vec::<String>::new());
        }
    }
}

/// F134: nothing is read for it, so no limit on reading applies.
#[test]
fn a_huge_copy_can_be_undone_after_an_undone_overwrite() {
    let Some(disk) = Disk::new() else { return };
    let source = fs::File::create(disk.at("from/f.bin")).expect("source");
    source.set_len(64 * 1024 * 1024 + 1).expect("size");
    drop(source);
    disk.copy(&["f.bin".into()]);
    disk.copy(&["f.bin".into()]);
    disk.undo();
    assert_eq!(disk.names_in("to"), ["f.bin"]);
    disk.undo();
    assert_eq!(disk.names_in("to"), Vec::<String>::new());
}

/// F134: only a file that is still what the older copy wrote is carried over.
#[test]
fn an_edit_around_an_undone_overwrite_is_never_undone_away() {
    for size in [1_000, 200_000] {
        for edited_first in [false, true] {
            let Some(disk) = Disk::new() else { return };
            let target = disk.at("to/f.bin");
            let edit = || {
                let date = fs::metadata(&target).and_then(|m| m.modified());
                write(target.clone(), b'e', size);
                let file = fs::File::options().write(true).open(&target);
                file.expect("open")
                    .set_modified(date.expect("date"))
                    .expect("same date");
            };
            write(disk.at("from/f.bin"), b'n', size);
            disk.copy(&["f.bin".into()]);
            if edited_first {
                edit();
            }
            disk.copy(&["f.bin".into()]);
            disk.undo();
            if !edited_first {
                edit();
            }
            disk.undo_is_refused();
            assert_eq!(fs::read(&target).expect("kept")[0], b'e');
        }
    }
}
