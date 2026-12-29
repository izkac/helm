use std::process::{Child, Command};

use super::{OsProcessProbe, ProcessProbe};

struct RunningChild(Child);

impl Drop for RunningChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn snapshot_sees_a_childs_working_directory_and_executable() {
    #[cfg(windows)]
    let command = {
        let mut command = Command::new("ping.exe");
        command.args(["-n", "60", "127.0.0.1"]);
        command
    };
    #[cfg(unix)]
    let command = {
        let mut command = Command::new("/bin/sleep");
        command.arg("60");
        command
    };
    assert_child(command).unwrap();
}

#[cfg(all(windows, target_pointer_width = "64"))]
#[test]
fn snapshot_reads_the_wow64_working_directory() {
    let windows = std::env::var_os("SystemRoot").unwrap();
    let ping = std::path::PathBuf::from(windows).join("SysWOW64/ping.exe");
    if ping.is_file() {
        let mut command = Command::new(ping);
        command.args(["-n", "60", "127.0.0.1"]);
        assert_child(command).unwrap();
    }
}

fn assert_child(mut command: Command) -> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let child = RunningChild(
        command
            .current_dir(folder.path())
            .stdout(std::process::Stdio::null())
            .spawn()?,
    );
    let pid = child.0.id();
    let snapshot = OsProcessProbe.snapshot()?;
    let process = snapshot
        .processes
        .iter()
        .find(|p| p.pid == pid)
        .ok_or("Child missing from snapshot")?;
    let cwd = process
        .cwd
        .as_ref()
        .ok_or("Child working directory missing")?
        .canonicalize()?;
    assert_eq!(cwd, folder.path().canonicalize()?);
    let executable = process
        .executable
        .as_ref()
        .ok_or("Child executable missing")?;
    assert!(executable
        .file_name()
        .ok_or("Child filename missing")?
        .eq_ignore_ascii_case(
            std::path::Path::new(command.get_program())
                .file_name()
                .ok_or("Command filename missing")?
        ));
    assert!(executable.is_absolute());
    assert_eq!(process.started, crate::process_identity::start_time(pid));
    assert!(process.started.is_some());
    Ok(())
}
