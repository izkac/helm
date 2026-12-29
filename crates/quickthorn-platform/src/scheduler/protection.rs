//! Separate task identity so a daily quarantine job cannot become a pressure job.
use super::*;

// Decode before converting to lossy UTF-8 so non-ASCII installation paths
// survive a round trip through schtasks on Windows.
pub(super) fn decode_xml(raw: &[u8]) -> String {
    if raw.starts_with(&[0xff, 0xfe]) || raw.starts_with(&[b'<', 0]) {
        let data = raw.strip_prefix(&[0xff, 0xfe]).unwrap_or(raw);
        return String::from_utf16_lossy(
            &data
                .as_chunks()
                .0
                .iter()
                .map(|pair| u16::from_le_bytes(*pair))
                .collect::<Vec<_>>(),
        );
    }
    String::from_utf8_lossy(raw).into_owned()
}

pub trait ProtectionTask {
    fn verified(&self) -> Result<bool, String>;
    fn verified_for(&self, _installed: Option<&Path>) -> Result<bool, String> {
        self.verified()
    }
    fn proposed_worker(&self) -> Option<PathBuf> {
        None
    }
    fn install_verified(&self) -> Result<(), String>;
    fn remove_owned(&self) -> Result<(), String>;
}

pub struct ProtectionSchedule {
    dir: PathBuf,
}

impl ProtectionSchedule {
    pub fn new(dir: &Path) -> Self {
        Self {
            dir: dir.to_owned(),
        }
    }

    fn spec(&self) -> Result<ScheduleSpec, String> {
        if !self.dir.is_absolute() {
            return Err("Use an absolute configuration directory for scheduled checks.".into());
        }
        #[cfg(windows)]
        let exe = std::env::current_exe()
            .map_err(|e| e.to_string())?
            .with_file_name("quickthorn-storage-check.exe");
        #[cfg(not(windows))]
        let exe = resolve_cli_executable().map_err(|e| e.to_string())?;
        let spec = ScheduleSpec::daily(exe, Some(self.dir.clone()));
        spec.validate().map_err(|e| e.to_string())?;
        Ok(spec)
    }
}

#[cfg(windows)]
impl ProtectionSchedule {
    fn windows(&self) -> WindowsTaskScheduler<OsSchedulerWriter> {
        WindowsTaskScheduler::with_writer(OsSchedulerWriter, self.dir.clone())
            .with_task_name(PROTECTION_TASK)
    }

    fn existing(&self) -> Result<Option<String>, String> {
        let out = OsSchedulerWriter
            .run_command(
                "schtasks",
                &["/Query", "/TN", PROTECTION_TASK, "/XML"],
                None,
            )
            .map_err(|e| e.to_string())?;
        if !out.success() {
            return Ok(None);
        }
        let xml = out.stdout;
        let (_, cfg) = self.spec()?.validate().map_err(|e| e.to_string())?;
        let expected = protection_args(cfg.as_deref());
        if !xml.contains("<Description>Quickthorn Developer Storage</Description>")
            || !xml.contains(
                &format!("<Arguments>{}</Arguments>", escape_xml(&expected))
                    .replace("&quot;", "\""),
            ) && !xml.contains(&format!("<Arguments>{}</Arguments>", escape_xml(&expected)))
        {
            return Err("The protection task belongs to another configuration. Review it in Task Scheduler.".into());
        }
        Ok(Some(xml))
    }
}

#[cfg(any(test, windows))]
fn matches_worker(xml: &str, exe: &Path) -> bool {
    xml.matches("<Command>").count() == 1
        && xml.contains(&format!(
            "<Command>{}</Command>",
            escape_xml(&exe.to_string_lossy())
        ))
        && xml.contains("<Interval>PT5M</Interval>")
        && !xml.contains("<Enabled>false</Enabled>")
}

#[cfg(windows)]
impl ProtectionTask for ProtectionSchedule {
    fn proposed_worker(&self) -> Option<PathBuf> {
        self.spec().ok().map(|s| s.executable)
    }
    fn verified(&self) -> Result<bool, String> {
        self.verified_for(None)
    }
    fn verified_for(&self, installed: Option<&Path>) -> Result<bool, String> {
        let Some(xml) = self.existing()? else {
            return Ok(false);
        };
        // A saved path is only a comparison value. Installation always uses
        // the binary beside this executable, never a path from a policy file.
        let local = self.spec()?.executable;
        let exe = installed.unwrap_or(&local);
        Ok(exe.is_file() && matches_worker(&xml, exe))
    }

    fn install_verified(&self) -> Result<(), String> {
        if !self.spec()?.executable.is_file() {
            return Err("Missing quickthorn-storage-check.exe. Repair the Quickthorn installation or select manual checks.".into());
        }
        if self.verified()? {
            return Ok(());
        }
        let mut scheduler = self.windows();
        // Never overwrite an unknown task if Windows denies the ownership query.
        scheduler.replace_existing = self.existing()?.is_some();
        scheduler
            .install(&self.spec()?)
            .map_err(|e| e.to_string())?;
        if !self.verified()? {
            return Err(
                "Could not verify the five-minute protection task. Check Task Scheduler.".into(),
            );
        }
        Ok(())
    }

    fn remove_owned(&self) -> Result<(), String> {
        if self.existing()?.is_some() {
            self.windows().remove().map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

#[cfg(not(windows))]
impl ProtectionSchedule {
    fn files(&self) -> Result<Vec<(PathBuf, String)>, String> {
        let (exe, config) = self.spec()?.validate().map_err(|e| e.to_string())?;
        let args = [
            exe,
            "managed".into(),
            "--config-dir".into(),
            config.ok_or("Missing configuration path")?,
            "protect".into(),
            "check".into(),
        ];
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or("HOME is unset")?;
        #[cfg(target_os = "macos")]
        {
            let xml = args
                .iter()
                .map(|s| format!("<string>{}</string>", escape_xml(s)))
                .collect::<String>();
            Ok(vec![(
                home.join("Library/LaunchAgents/io.quickthorn.developer-storage.plist"),
                format!(
                    r#"<plist version="1.0"><dict><key>Label</key><string>io.quickthorn.developer-storage</string><key>ProgramArguments</key><array>{xml}</array><key>StartInterval</key><integer>300</integer></dict></plist>"#
                ),
            )])
        }
        #[cfg(not(target_os = "macos"))]
        {
            let location = std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".config"))
                .join("systemd/user");
            let cmd = args
                .iter()
                .map(|s| quote_systemd_arg(s))
                .collect::<Vec<_>>()
                .join(" ");
            Ok(vec![(location.join("quickthorn-developer-storage.service"),format!("[Unit]\nDescription=Quickthorn Developer Storage\n[Service]\nType=oneshot\nExecStart={cmd}\n")),
                (location.join("quickthorn-developer-storage.timer"),"[Unit]\nDescription=Quickthorn Developer Storage\n[Timer]\nOnStartupSec=10s\nOnUnitActiveSec=5min\nAccuracySec=1s\n[Install]\nWantedBy=timers.target\n".into())])
        }
    }

    fn reload(&self) -> Result<(), String> {
        #[cfg(not(target_os = "macos"))]
        if !OsSchedulerWriter
            .run_command("systemctl", &["--user", "daemon-reload"], None)
            .map_err(|e| e.to_string())?
            .success()
        {
            return Err("Could not reload user timers.".into());
        }
        Ok(())
    }

    fn control(&self, action: &str) -> Result<bool, String> {
        #[cfg(target_os = "macos")]
        let out = {
            // SAFETY: geteuid has no preconditions.
            let domain = format!("gui/{}", unsafe { libc::geteuid() });
            let path = self.files()?[0].0.display().to_string();
            let label = format!("{domain}/io.quickthorn.developer-storage");
            let args = match action {
                "enable" => vec!["bootstrap", &domain, &path],
                "disable" => vec!["bootout", &label],
                _ => vec!["print", &label],
            };
            OsSchedulerWriter.run_command("launchctl", &args, None)
        };
        #[cfg(not(target_os = "macos"))]
        let out = {
            let args = if action == "is-active" {
                vec!["--user", action, "quickthorn-developer-storage.timer"]
            } else {
                vec![
                    "--user",
                    action,
                    "--now",
                    "quickthorn-developer-storage.timer",
                ]
            };
            OsSchedulerWriter.run_command("systemctl", &args, None)
        };
        out.map(|o| o.success()).map_err(|e| e.to_string())
    }
}

#[cfg(not(windows))]
impl ProtectionTask for ProtectionSchedule {
    fn verified(&self) -> Result<bool, String> {
        for (path, text) in self.files()? {
            if std::fs::read_to_string(path).ok().as_deref() != Some(&text) {
                return Ok(false);
            }
        }
        self.control("is-active")
    }
    fn install_verified(&self) -> Result<(), String> {
        if self.verified()? {
            return Ok(());
        }
        let files = self.files()?;
        for (path, text) in &files {
            if path.try_exists().map_err(|e| e.to_string())?
                && std::fs::read_to_string(path).map_err(|e| e.to_string())? != *text
            {
                return Err(format!(
                    "Review the conflicting scheduler file {}.",
                    path.display()
                ));
            }
        }
        for (path, text) in files {
            OsSchedulerWriter
                .write_file(&path, text.as_bytes())
                .map_err(|e| e.to_string())?;
        }
        self.reload()?;
        if !self.control("enable")? || !self.verified()? {
            return Err(
                "Could not enable user scheduling. Choose manual checks or repair the scheduler."
                    .into(),
            );
        }
        Ok(())
    }
    fn remove_owned(&self) -> Result<(), String> {
        let files = self.files()?;
        let mut owned = vec![];
        for (path, text) in files {
            match std::fs::read_to_string(&path) {
                Ok(contents) if contents == text => owned.push(path),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                _ => return Err("Review the current scheduler definition before removal.".into()),
            }
        }
        if owned.is_empty() {
            return Ok(());
        }
        if !self.control("disable")? && self.control("is-active")? {
            return Err("Could not disable the timer.".into());
        }
        for path in owned {
            OsSchedulerWriter
                .remove_file(&path)
                .map_err(|e| e.to_string())?;
        }
        self.reload()
    }
}

pub(super) const PROTECTION_TASK: &str = "QuickthornDeveloperStorage";
pub(super) fn protection_args(config: Option<&str>) -> String {
    let mut args = vec!["managed"];
    if let Some(dir) = config {
        args.extend(["--config-dir", dir]);
    }
    args.extend(["protect", "check"]);
    args.into_iter()
        .map(quote_windows_arg)
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scheduler_paths_round_trip_through_utf16() {
        let xml = "<Command>S:\\orodja\\zaščita\\quickthorn-cli.exe</Command>";
        assert_eq!(decode_xml(&encode_utf16le_with_bom(xml)), xml);
        assert_eq!(decode_xml(xml.as_bytes()), xml);
    }
    #[test]
    fn protection_is_separate_from_daily() {
        let fake =
            WindowsTaskScheduler::with_writer(FakeSchedulerWriter::new(), std::env::temp_dir());
        let spec =
            ScheduleSpec::daily(std::env::current_exe().unwrap(), Some(std::env::temp_dir()));
        let daily = fake.render_xml(&spec).unwrap();
        assert!(daily.contains("run-scheduled"));
        let xml = fake
            .with_task_name(PROTECTION_TASK)
            .render_xml(&spec)
            .unwrap();
        assert!(xml.contains("PT5M") && xml.contains("protect") && !xml.contains("run-scheduled"));
        assert!(matches_worker(&xml, &spec.executable));
        assert!(!matches_worker(
            &xml,
            &spec.executable.with_file_name("other-install.exe")
        ));
        assert!(!matches_worker(
            &xml.replace("PT5M", "PT15M"),
            &spec.executable
        ));
    }
}
