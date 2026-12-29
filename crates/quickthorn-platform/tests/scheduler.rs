use std::path::PathBuf;

use quickthorn_platform::scheduler::{
    FakeSchedulerWriter, LinuxCronScheduler, LinuxScheduler, LinuxSystemdScheduler,
    MacOsLaunchAgent, ScheduleSpec, SchedulerBackend, TaskScheduler, WindowsTaskScheduler,
    CRON_MARKER, LAUNCHD_LABEL, SYSTEMD_SERVICE_NAME, SYSTEMD_TIMER_NAME, WINDOWS_TASK_NAME,
};

fn sample_spec() -> ScheduleSpec {
    ScheduleSpec::daily(
        PathBuf::from(r"C:\Program Files\Quickthorn\quickthorn-cli.exe"),
        None,
    )
}

#[test]
fn windows_print_install_remove_user_scope_and_ignore_new() {
    let writer = FakeSchedulerWriter::new();
    let temp_dir = PathBuf::from(r"C:\Users\alice\AppData\Local\quickthorn");
    let scheduler = WindowsTaskScheduler::with_writer(writer.clone(), temp_dir);

    let spec = ScheduleSpec::daily(
        PathBuf::from(r"C:\Program Files\Quickthorn & Tools\quickthorn-cli.exe"),
        Some(PathBuf::from(r"C:\Users\alice\AppData\Local\quickthorn")),
    );

    // print (render) must install nothing and invoke no commands.
    let rendered = scheduler.render(&spec).expect("render windows task");
    assert_eq!(rendered.backend, SchedulerBackend::WindowsTaskScheduler);
    assert_eq!(rendered.task_name, WINDOWS_TASK_NAME);
    assert!(
        writer.commands().is_empty(),
        "print must invoke no commands"
    );
    assert!(writer.files().is_empty(), "print must write no files");

    let xml = &rendered.definition;
    assert!(
        xml.contains("<MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>"),
        "Windows task must forbid overlapping runs with IgnoreNew:\n{xml}"
    );
    assert!(
        xml.contains("<RunLevel>LeastPrivilege</RunLevel>"),
        "Windows task must run non-elevated:\n{xml}"
    );
    assert!(
        xml.contains("<LogonType>InteractiveToken</LogonType>"),
        "Windows task must run in the current user scope:\n{xml}"
    );
    assert!(
        !xml.contains("HighestAvailable"),
        "Windows task must never request elevation:\n{xml}"
    );
    assert!(xml.contains("Quickthorn &amp; Tools"), "XML must escape &");
    assert!(xml.contains("managed") && xml.contains("run-scheduled"));
    assert!(xml.contains("--config-dir"));

    // install writes XML, invokes schtasks /Create /TN <name> /XML <file> /F, and removes temp XML.
    let installed = scheduler.install(&spec).expect("install windows task");
    assert_eq!(installed.backend, SchedulerBackend::WindowsTaskScheduler);
    assert_eq!(installed.task_name, WINDOWS_TASK_NAME);
    let commands = writer.commands();
    assert_eq!(commands.len(), 1);
    assert_eq!(commands[0].program, "schtasks");
    assert!(commands[0].args.contains(&"/Create".to_string()));
    assert!(commands[0].args.contains(&WINDOWS_TASK_NAME.to_string()));
    assert!(commands[0].args.contains(&"/XML".to_string()));
    assert!(
        !commands[0]
            .args
            .iter()
            .any(|arg| arg.eq_ignore_ascii_case("HIGHEST")),
        "install must never request elevation"
    );
    assert!(
        writer.files().is_empty(),
        "temporary XML file must be cleaned up after schtasks /Create"
    );

    // status reflects schtasks /Query exit code.
    writer.set_next_command_exit("schtasks", 0, "TaskName: QuickthornManagedFoldersCheck", "");
    assert!(scheduler.status().expect("status installed").installed);

    writer.set_next_command_exit(
        "schtasks",
        1,
        "",
        "ERROR: The system cannot find the file specified.",
    );
    assert!(!scheduler.status().expect("status missing").installed);

    // remove deletes only Quickthorn's task and reports whether it existed.
    writer.clear_commands();
    writer.set_next_command_exit("schtasks", 0, "SUCCESS", "");
    let removed = scheduler.remove().expect("remove windows task");
    assert!(removed.removed);
    let commands = writer.commands();
    assert_eq!(commands.len(), 1);
    assert_eq!(commands[0].program, "schtasks");
    assert_eq!(
        commands[0].args,
        vec!["/Delete", "/TN", WINDOWS_TASK_NAME, "/F"]
    );

    // Removing when already absent succeeds cleanly with removed = false.
    writer.set_next_command_exit(
        "schtasks",
        1,
        "",
        "ERROR: The system cannot find the file specified.",
    );
    let already_absent = scheduler.remove().expect("remove absent windows task");
    assert!(!already_absent.removed);
}

#[test]
fn windows_rejects_control_characters_in_paths() {
    let writer = FakeSchedulerWriter::new();
    let scheduler = WindowsTaskScheduler::with_writer(writer, PathBuf::from(r"C:\quickthorn"));
    let bad = ScheduleSpec::daily(PathBuf::from("C:\\quickthorn\nrun.exe"), None);
    assert!(scheduler.render(&bad).is_err());
}

#[test]
fn macos_launchd_print_install_remove_user_scope_and_single_instance() {
    let writer = FakeSchedulerWriter::new();
    let agents_dir = PathBuf::from("/Users/alice/Library/LaunchAgents");
    let unrelated = agents_dir.join("com.example.other.plist");
    writer.seed_file(&unrelated, b"<plist>other</plist>");

    let scheduler = MacOsLaunchAgent::with_writer(writer.clone(), agents_dir.clone(), 501);
    let spec = ScheduleSpec::daily(PathBuf::from("/usr/local/bin/quickthorn-cli"), None);

    // print writes nothing.
    let rendered = scheduler.render(&spec).expect("render launchd plist");
    assert_eq!(rendered.backend, SchedulerBackend::MacOsLaunchd);
    assert_eq!(rendered.task_name, LAUNCHD_LABEL);
    assert!(writer.commands().is_empty());
    assert_eq!(writer.files().len(), 1, "only seeded unrelated file exists");

    let plist = &rendered.definition;
    assert!(plist.contains(&format!("<string>{LAUNCHD_LABEL}</string>")));
    assert!(plist.contains("<key>StartCalendarInterval</key>"));
    assert!(plist.contains("<key>ProgramArguments</key>"));
    assert!(plist.contains("<string>managed</string>"));
    assert!(plist.contains("<string>run-scheduled</string>"));
    assert!(plist.contains("<key>KeepAlive</key>\n    <false/>"));
    assert!(plist.contains("<key>RunAtLoad</key>\n    <false/>"));
    assert!(
        rendered
            .target_paths
            .iter()
            .all(|p| p.starts_with(&agents_dir)),
        "LaunchAgent must target user LaunchAgents directory, never LaunchDaemons"
    );

    // install writes plist and bootstraps in gui/501 user domain.
    let installed = scheduler.install(&spec).expect("install launchd");
    assert_eq!(installed.backend, SchedulerBackend::MacOsLaunchd);
    let plist_path = agents_dir.join(format!("{LAUNCHD_LABEL}.plist"));
    assert!(writer.files().contains_key(&plist_path));
    assert!(scheduler.status().expect("status").installed);
    let cmds = writer.commands();
    assert!(
        cmds.iter().any(|c| c.program == "launchctl"
            && c.args.first().map(String::as_str) == Some("bootstrap")
            && c.args.get(1).map(String::as_str) == Some("gui/501")),
        "launchd install must bootstrap in user gui/<uid> domain: {cmds:?}"
    );

    // remove removes only Quickthorn's plist and leaves unrelated LaunchAgent untouched.
    writer.clear_commands();
    let removed = scheduler.remove().expect("remove launchd");
    assert!(removed.removed);
    assert!(!writer.files().contains_key(&plist_path));
    assert_eq!(
        writer.files().get(&unrelated).map(Vec::as_slice),
        Some(b"<plist>other</plist>".as_slice()),
        "remove must never touch other LaunchAgents"
    );
    assert!(!scheduler.status().expect("status after remove").installed);
}

#[test]
fn linux_systemd_user_timer_print_install_remove_persistent_and_user_scope() {
    let writer = FakeSchedulerWriter::new();
    let unit_dir = PathBuf::from("/home/alice/.config/systemd/user");
    let unrelated = unit_dir.join("other-backup.timer");
    writer.seed_file(&unrelated, b"[Timer]\nOnCalendar=weekly\n");

    let scheduler = LinuxSystemdScheduler::with_writer(writer.clone(), unit_dir.clone());
    let spec = ScheduleSpec::daily(
        PathBuf::from("/home/alice/.local/bin/quickthorn-cli"),
        Some(PathBuf::from("/home/alice/.local/share/quickthorn")),
    );

    // print writes nothing.
    let rendered = scheduler.render(&spec).expect("render systemd units");
    assert_eq!(rendered.backend, SchedulerBackend::LinuxSystemdUser);
    assert_eq!(rendered.task_name, SYSTEMD_TIMER_NAME);
    assert!(writer.commands().is_empty());
    assert_eq!(writer.files().len(), 1);
    assert!(rendered.definition.contains("Type=oneshot"));
    assert!(rendered.definition.contains("Persistent=true"));
    assert!(rendered.definition.contains("OnCalendar="));
    assert!(rendered.definition.contains("managed"));
    assert!(rendered.definition.contains("run-scheduled"));
    assert!(rendered
        .target_paths
        .iter()
        .all(|p| p.starts_with(&unit_dir)));

    // install writes service + timer and enables via systemctl --user.
    scheduler.install(&spec).expect("install systemd timer");
    assert!(writer
        .files()
        .contains_key(&unit_dir.join(SYSTEMD_SERVICE_NAME)));
    assert!(writer
        .files()
        .contains_key(&unit_dir.join(SYSTEMD_TIMER_NAME)));
    let cmds = writer.commands();
    assert!(cmds
        .iter()
        .all(|c| c.program == "systemctl" && c.args.first().map(String::as_str) == Some("--user")));
    assert!(cmds
        .iter()
        .any(|c| c.args == vec!["--user", "daemon-reload"]));
    assert!(cmds
        .iter()
        .any(|c| c.args == vec!["--user", "enable", "--now", SYSTEMD_TIMER_NAME]));

    // remove disables and removes only Quickthorn's units.
    writer.clear_commands();
    let removed = scheduler.remove().expect("remove systemd timer");
    assert!(removed.removed);
    assert!(!writer
        .files()
        .contains_key(&unit_dir.join(SYSTEMD_SERVICE_NAME)));
    assert!(!writer
        .files()
        .contains_key(&unit_dir.join(SYSTEMD_TIMER_NAME)));
    assert!(
        writer.files().contains_key(&unrelated),
        "remove must leave unrelated user units untouched"
    );
    let cmds = writer.commands();
    assert!(cmds
        .iter()
        .any(|c| c.args == vec!["--user", "disable", "--now", SYSTEMD_TIMER_NAME]));
    assert!(cmds
        .iter()
        .any(|c| c.args == vec!["--user", "daemon-reload"]));
}

#[test]
fn linux_falls_back_to_cron_when_systemd_unavailable_and_preserves_other_entries() {
    let writer = FakeSchedulerWriter::new();
    let unit_dir = PathBuf::from("/home/alice/.config/systemd/user");
    let spec = ScheduleSpec::daily(PathBuf::from("/usr/bin/quickthorn-cli"), None);

    // Simulate systemctl --user unavailable.
    writer.set_program_available("systemctl", false);
    writer.set_crontab("0 3 * * * /usr/bin/nightly-backup\n");

    let linux = LinuxScheduler::with_writer(writer.clone(), unit_dir);
    assert_eq!(linux.backend(), SchedulerBackend::LinuxCron);

    // print shows cron line without editing crontab.
    let rendered = linux.render(&spec).expect("render cron fallback");
    assert_eq!(rendered.backend, SchedulerBackend::LinuxCron);
    assert!(rendered.definition.contains(CRON_MARKER));
    assert!(rendered.definition.contains("managed"));
    assert!(rendered.definition.contains("run-scheduled"));
    assert_eq!(
        writer.crontab(),
        "0 3 * * * /usr/bin/nightly-backup\n",
        "print must not modify crontab"
    );

    // install appends only Quickthorn's line; a second install updates in place without duplicating.
    linux.install(&spec).expect("install cron fallback");
    linux.install(&spec).expect("re-install cron fallback");
    let tab = writer.crontab();
    assert!(tab.contains("0 3 * * * /usr/bin/nightly-backup"));
    assert_eq!(
        tab.lines().filter(|l| l.contains(CRON_MARKER)).count(),
        1,
        "re-installing cron must not duplicate Quickthorn's line:\n{tab}"
    );
    assert!(linux.status().expect("cron status installed").installed);

    // remove deletes only Quickthorn's line and keeps other user entries intact.
    let cron_only = LinuxCronScheduler::with_writer(writer.clone());
    let removed = cron_only.remove().expect("remove cron line");
    assert!(removed.removed);
    assert_eq!(writer.crontab(), "0 3 * * * /usr/bin/nightly-backup\n");
    assert!(!linux.status().expect("cron status removed").installed);
}

#[test]
fn daily_spec_defaults_to_valid_time_and_rejects_invalid_clock() {
    let spec = sample_spec();
    assert!(spec.hour < 24 && spec.minute < 60);
    let writer = FakeSchedulerWriter::new();
    let scheduler = WindowsTaskScheduler::with_writer(writer, PathBuf::from(r"C:\quickthorn"));
    let invalid = ScheduleSpec { hour: 25, ..spec };
    assert!(scheduler.render(&invalid).is_err());
}
