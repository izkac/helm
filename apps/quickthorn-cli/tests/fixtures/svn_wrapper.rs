//! A native executable is needed on Windows, where Quickthorn looks for svn.exe.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let control = PathBuf::from(std::env::var_os("QUICKTHORN_TEST_SVN_CONTROL").unwrap());
    let hold = control.join("hold-status");
    let held = args.first().is_some_and(|arg| arg == "status") && hold.exists();
    // Acquire the lock before logging the launch so the test can tell when
    // cancellation has actually stopped this process.
    let _running = held.then(|| {
        let file = File::open(control.join("running-status")).unwrap();
        file.lock().unwrap();
        file
    });
    let mut trace = OpenOptions::new()
        .create(true)
        .append(true)
        .open(control.join("launches"))
        .unwrap();
    let line = args
        .iter()
        .map(|arg| arg.to_str().unwrap())
        .collect::<Vec<_>>()
        .join(" ");
    trace.write_all(format!("{line}\n").as_bytes()).unwrap();

    if held {
        let deadline = Instant::now() + Duration::from_secs(30);
        while hold.exists() {
            assert!(Instant::now() < deadline, "test did not release SVN");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    let status = Command::new(std::env::var_os("QUICKTHORN_TEST_REAL_SVN").unwrap())
        .args(args)
        .arg("--config-dir")
        .arg(control.join("config"))
        .status()
        .unwrap();
    std::process::exit(status.code().unwrap_or(1));
}
