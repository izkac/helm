//! Native Git wrapper for the CLI product loop, including on Windows.

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let control = PathBuf::from(std::env::var_os("QUICKTHORN_TEST_GIT_CONTROL").unwrap());
    let line = args
        .iter()
        .map(|arg| arg.to_str().unwrap())
        .collect::<Vec<_>>()
        .join(" ");
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(control.join("launches"))
        .unwrap()
        .write_all(format!("{line}\n").as_bytes())
        .unwrap();

    if args.iter().any(|arg| arg == "status") {
        let deadline = Instant::now() + Duration::from_secs(30);
        while control.join("hold-status").exists() {
            assert!(Instant::now() < deadline, "test did not release Git status");
            std::thread::sleep(Duration::from_millis(10));
        }
        if control.join("fail-status").exists() {
            eprintln!("Git status failed in the fixture");
            std::process::exit(1);
        }
    }

    let mut git = Command::new(std::env::var_os("QUICKTHORN_TEST_REAL_GIT").unwrap());
    git.args(&args);
    let status = if args.iter().any(|arg| arg == "check-ignore") {
        let mut input = Vec::new();
        io::stdin().read_to_end(&mut input).unwrap();
        fs::write(control.join("ignore-input"), &input).unwrap();
        let mut child = git.stdin(Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(&input).unwrap();
        child.wait().unwrap()
    } else {
        git.status().unwrap()
    };
    std::process::exit(status.code().unwrap_or(1));
}
