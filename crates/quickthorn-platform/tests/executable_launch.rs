//! On-demand executable classification and exact-argv launch plans.
#![allow(clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::sync::Arc;

use quickthorn_platform::launcher::{
    windows_launch_command, ActivationClass, ExecutableLauncher, FakeLauncher, LaunchError,
    LaunchPlan, OsExecutableLauncher, RunnableKind,
};

#[cfg(unix)]
fn chmod_exec(path: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    let mut perms = std::fs::metadata(path).expect("stat").permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(path, perms).expect("chmod");
}

#[cfg(unix)]
#[test]
fn posix_executable_classifies_as_launch_with_containing_cwd() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("run-me");
    std::fs::write(&path, b"#!/bin/sh\nexit 0\n").expect("write");
    chmod_exec(&path);
    let notes = dir.path().join("notes.txt");
    std::fs::write(&notes, b"not-runnable").expect("notes");

    let launcher = OsExecutableLauncher::new();
    let class = launcher.classify(&path).expect("classify");
    let ActivationClass::Launch(plan) = class else {
        panic!("+x regular file must be Launch, got {class:?}");
    };
    assert_eq!(plan.program, path);
    assert_eq!(plan.argv, vec![path.as_os_str().to_os_string()]);
    assert_eq!(plan.cwd, dir.path());
    assert_eq!(plan.kind, RunnableKind::PosixExecutable);

    let notes_class = launcher.classify(&notes).expect("classify notes");
    assert_eq!(
        notes_class,
        ActivationClass::NotRunnable,
        "fixture: notes.txt has no execute bit and must not share the executable's class"
    );
}

#[cfg(unix)]
#[test]
fn posix_file_without_execute_bit_is_not_runnable() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("script.sh");
    std::fs::write(&path, b"#!/bin/sh\nexit 0\n").expect("write");
    let launcher = OsExecutableLauncher::new();
    assert_eq!(
        launcher.classify(&path).expect("classify"),
        ActivationClass::NotRunnable
    );
}

#[cfg(unix)]
#[test]
fn posix_windows_script_with_execute_bit_is_unsupported() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("run.bat");
    std::fs::write(&path, b"@echo off\n").expect("write");
    chmod_exec(&path);
    let launcher = OsExecutableLauncher::new();
    match launcher.classify(&path).expect("classify") {
        ActivationClass::Unsupported { reason } => {
            assert!(
                reason.to_ascii_lowercase().contains("windows"),
                "reason must name the unsupported form, got {reason}"
            );
        }
        other => panic!(".bat must be Unsupported, got {other:?}"),
    }
}

#[cfg(unix)]
#[test]
fn posix_empty_shebang_is_unsupported() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("empty-bang");
    std::fs::write(&path, b"#!\n").expect("write");
    chmod_exec(&path);
    let launcher = OsExecutableLauncher::new();
    match launcher.classify(&path).expect("classify") {
        ActivationClass::Unsupported { reason } => {
            assert!(
                reason.to_ascii_lowercase().contains("shebang")
                    || reason.to_ascii_lowercase().contains("interpreter"),
                "reason must name the shebang problem, got {reason}"
            );
        }
        other => panic!("empty shebang must be Unsupported, got {other:?}"),
    }
}

#[test]
fn fake_launcher_refuses_without_recording_a_launch() {
    let fake = FakeLauncher::new();
    let path = PathBuf::from("/tmp/blocked");
    fake.treat_as_runnable(&path);
    fake.refuse_path(&path);
    let ActivationClass::Launch(plan) = fake.classify(&path).expect("classify") else {
        panic!("configured runnable");
    };
    let err = fake.launch(&plan).expect_err("refuse");
    match err {
        LaunchError::Refused { path: refused, .. } => {
            assert_eq!(refused, path.display().to_string());
        }
        other => panic!("expected Refused, got {other:?}"),
    }
    assert!(fake.launched().is_empty());
}

#[test]
fn os_launcher_missing_program_is_typed_spawn() {
    let launcher = OsExecutableLauncher::new();
    let plan = quickthorn_platform::launcher::LaunchPlan {
        program: PathBuf::from("/no/such/quickthorn-exec-9f3a2c"),
        argv: vec!["/no/such/quickthorn-exec-9f3a2c".into()],
        cwd: PathBuf::from("/tmp"),
        kind: RunnableKind::PosixExecutable,
    };
    let err = launcher.launch(&plan).expect_err("missing binary");
    match err {
        LaunchError::Spawn { program, .. } => {
            assert!(program.contains("quickthorn-exec-9f3a2c"));
        }
        other => panic!("expected Spawn, got {other:?}"),
    }
}

#[test]
fn executable_launcher_trait_is_injectable_as_dyn_send_sync() {
    let fake: Arc<dyn ExecutableLauncher> = Arc::new(FakeLauncher::new());
    let handle = std::thread::spawn(move || fake.classify(std::path::Path::new("/tmp/x")));
    handle.join().expect("thread").expect("classify");
}

/// Windows launch must use the path as the process image, not `cmd /C start`.
#[test]
fn windows_launch_command_does_not_reparse_metacharacters_through_cmd() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("run me & notes.exe");
    let notes = dir.path().join("notes.txt");
    std::fs::write(&notes, b"loser").expect("notes");
    assert_ne!(
        path, notes,
        "fixture: the metacharacter path must differ from notes.txt"
    );
    let plan = LaunchPlan {
        program: path.clone(),
        argv: vec![path.as_os_str().to_os_string()],
        cwd: dir.path().to_path_buf(),
        kind: RunnableKind::WindowsExecutable,
    };
    let cmd = windows_launch_command(&plan);
    assert_ne!(
        cmd.get_program(),
        std::ffi::OsStr::new("cmd"),
        "Windows launch must not hand the path to cmd.exe"
    );
    assert_eq!(
        cmd.get_program(),
        path.as_os_str(),
        "the program path is the process image, derived from the fixture"
    );
    let args: Vec<_> = cmd.get_args().collect();
    assert!(
        args.is_empty(),
        "program is argv0; extra args must not interpolate the path, got {args:?}"
    );
}

/// Non-macOS `.app` directories are unsupported runnables, not association-open.
#[cfg(all(unix, not(target_os = "macos")))]
#[test]
fn posix_app_bundle_directory_is_unsupported_not_not_runnable() {
    let dir = tempfile::tempdir().expect("tempdir");
    let bundle = dir.path().join("Foo.app");
    std::fs::create_dir(&bundle).expect("bundle dir");
    let loser = dir.path().join("loser.txt");
    std::fs::write(&loser, b"not-a-bundle").expect("loser");
    let launcher = OsExecutableLauncher::new();
    match launcher.classify(&bundle).expect("classify bundle") {
        ActivationClass::Unsupported { reason } => {
            let lower = reason.to_ascii_lowercase();
            assert!(
                lower.contains("macos") || lower.contains("app"),
                "reason must name the unsupported form, got {reason}"
            );
        }
        other => panic!("Foo.app directory must be Unsupported, got {other:?}"),
    }
    assert_eq!(
        launcher.classify(&loser).expect("classify loser"),
        ActivationClass::NotRunnable,
        "fixture: loser.txt must not share the bundle class"
    );
}
