use std::ffi::OsStr;
use std::fs;

use crate::git_test_repo::Repo;
use crate::ignore::{check_ignored, MAX_CACHED_DIRECTORIES};
use crate::IgnoreCache;

#[test]
fn ignore_tests_launch_once_per_unknown_window_batch() {
    let Some(repo) = Repo::new() else {
        return;
    };
    let build = "build";
    let tracked = "tracked.log";
    let ordinary = "ordinary.txt";
    let ignored = "Čebela file.log";
    let output = repo.root.join(build);
    fs::create_dir(&output).unwrap();
    for file in 0..256 {
        fs::write(output.join(format!("artifact-{file}")), "").unwrap();
    }
    for name in [tracked, ordinary, ignored] {
        fs::write(repo.root.join(name), "").unwrap();
    }
    repo.git(&["add", "--", tracked]);
    fs::write(repo.root.join(".gitignore"), "/build/\n*.log\n").unwrap();

    let mut cache = IgnoreCache::default();
    let mut launches = Vec::new();
    let mut window = |generation, names: &[&str]| {
        let names = names.iter().map(OsStr::new).collect::<Vec<_>>();
        cache
            .check_window_with(
                &repo.root,
                generation,
                &names,
                &repo.cancel,
                |directory, input, cancel| {
                    launches.push(input.clone());
                    check_ignored(directory, input, cancel)
                },
            )
            .unwrap()
    };
    let first = [build, ordinary];
    let second = [ordinary, ignored, tracked, ignored];
    assert_eq!(window(1, &first), [true, false]);
    assert_eq!(window(1, &second), [false, true, false, true]);
    assert_eq!(window(1, &first), [true, false]);
    assert_eq!(window(1, &second), [false, true, false, true]);

    fs::write(repo.root.join(".gitignore"), "").unwrap();
    assert_eq!(window(2, &first), [false, false]);
    assert_eq!(window(2, &first), [false, false]);

    let unknown_batches = [&first[..], &[ignored, tracked], &first];
    assert_eq!(
        launches,
        unknown_batches.map(|names| {
            names
                .iter()
                .flat_map(|name| format!("./{name}\0").into_bytes())
                .collect::<Vec<_>>()
        })
    );
}

#[test]
fn ignore_tests_keep_directory_results_separate_and_evict_oldest() {
    let Some(repo) = Repo::new() else {
        return;
    };
    let filename = "artifact.log";
    let directories = (0..=MAX_CACHED_DIRECTORIES)
        .map(|index| {
            let directory = repo.root.join(format!("folder-{index}"));
            fs::create_dir(&directory).unwrap();
            fs::write(directory.join(filename), "").unwrap();
            directory
        })
        .collect::<Vec<_>>();
    fs::write(directories[0].join(".gitignore"), "*.log\n").unwrap();
    let mut cache = IgnoreCache::default();
    let mut launches = Vec::new();
    let mut window = |directory: &std::path::Path| {
        cache
            .check_window_with(
                directory,
                1,
                &[OsStr::new(filename)],
                &repo.cancel,
                |directory, input, cancel| {
                    launches.push(directory.to_owned());
                    check_ignored(directory, input, cancel)
                },
            )
            .unwrap()
    };
    for (index, directory) in directories.iter().enumerate() {
        assert_eq!(window(directory), [index == 0]);
    }
    assert_eq!(window(directories.last().unwrap()), [false]);
    assert_eq!(window(&directories[0]), [true]);
    let mut expected = directories.clone();
    expected.push(directories[0].clone());
    assert_eq!(launches, expected);
}

// macOS refuses to create a name that is not UTF-8.
#[cfg(target_os = "linux")]
#[test]
fn ignore_tests_keep_literal_names_and_raw_bytes() {
    use std::os::unix::ffi::OsStrExt;
    let Some(repo) = Repo::new() else {
        return;
    };
    fs::write(repo.root.join(".gitignore"), "*.raw\n").unwrap();
    let name = OsStr::from_bytes(b":(exclude)-\xff.raw");
    fs::write(repo.root.join(name), "").unwrap();
    assert_eq!(
        IgnoreCache::default()
            .check_window(&repo.root, 1, &[name], &repo.cancel)
            .unwrap(),
        [true]
    );
}
