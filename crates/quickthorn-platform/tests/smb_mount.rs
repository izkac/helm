use quickthorn_platform::smb_mount::{
    plan_smb_mount, plan_smb_mount_for, SmbMountError, SmbMountOs,
};

#[test]
fn plans_one_encoded_share_segment_for_each_supported_os() {
    let cases = [
        (
            SmbMountOs::Linux,
            "linux",
            "gio mount 'smb://nas.local/Team%20Files'",
        ),
        (
            SmbMountOs::MacOs,
            "macos",
            "open 'smb://nas.local/Team%20Files'",
        ),
        (
            SmbMountOs::Windows,
            "windows",
            r#"explorer.exe "\\nas.local\Team Files""#,
        ),
    ];

    for (os, label, command) in cases {
        let plan = plan_smb_mount_for(os, "nas.local", "Team Files").expect("valid plan");
        assert_eq!(plan.os, label);
        assert_eq!(plan.url, "smb://nas.local/Team%20Files");
        assert_eq!(plan.command, command);
    }
}

#[test]
fn unicode_share_is_encoded_by_utf8_byte_and_ipv6_is_bracketed_in_url() {
    let plan = plan_smb_mount_for(SmbMountOs::Linux, "2001:db8::1", "Skupno č").unwrap();
    assert_eq!(plan.url, "smb://[2001:db8::1]/Skupno%20%C4%8D");
    assert_eq!(
        plan.command,
        "gio mount 'smb://[2001:db8::1]/Skupno%20%C4%8D'"
    );

    let ipv4 = plan_smb_mount_for(SmbMountOs::MacOs, "192.0.2.10", "Public").unwrap();
    assert_eq!(ipv4.url, "smb://192.0.2.10/Public");
}

#[test]
fn windows_plan_uses_an_ipv6_literal_unc_host() {
    let plan = plan_smb_mount_for(SmbMountOs::Windows, "2001:db8::1", "Public").unwrap();
    assert_eq!(plan.url, "smb://[2001:db8::1]/Public");
    assert_eq!(
        plan.command,
        r#"explorer.exe "\\2001-db8--1.ipv6-literal.net\Public""#
    );
}

#[test]
fn windows_plan_rejects_shell_and_unc_metacharacters_but_keeps_unicode_spaces() {
    for invalid in [
        "%", "!", "^", "&", "|", "<", ">", "\"", "(", ")", ":", "*", "?", "[", "]", "+", "=", ";",
        ",",
    ] {
        let share = format!("Team{invalid}Files");
        assert!(
            matches!(
                plan_smb_mount_for(SmbMountOs::Windows, "nas.local", &share),
                Err(SmbMountError::InvalidShare { .. })
            ),
            "Windows-unsafe share must be refused: {share:?}"
        );
    }

    let plan = plan_smb_mount_for(SmbMountOs::Windows, "nas.local", "Skupno č").unwrap();
    assert_eq!(plan.command, r#"explorer.exe "\\nas.local\Skupno č""#);
}

#[test]
fn dns_name_respects_the_253_byte_wire_limit() {
    let valid = format!(
        "{}.{}.{}.{}",
        "a".repeat(63),
        "b".repeat(63),
        "c".repeat(63),
        "d".repeat(61)
    );
    assert_eq!(valid.len(), 253);
    assert!(plan_smb_mount_for(SmbMountOs::Linux, &valid, "Public").is_ok());
    assert!(plan_smb_mount_for(SmbMountOs::Linux, &format!("{valid}."), "Public").is_ok());

    let too_long = format!(
        "{}.{}.{}.{}",
        "a".repeat(63),
        "b".repeat(63),
        "c".repeat(63),
        "d".repeat(63)
    );
    assert_eq!(too_long.len(), 255);
    assert!(matches!(
        plan_smb_mount_for(SmbMountOs::Linux, &too_long, "Public"),
        Err(SmbMountError::InvalidHost { .. })
    ));
}

#[test]
fn planner_refuses_empty_controls_and_endpoint_delimiters() {
    for host in [
        "",
        "nas/name",
        r"nas\name",
        "user@nas.local",
        "nas.local:445",
        "nas.local?x",
        "nas.local#x",
        "bad\nname",
        "-bad.local",
        "bad..local",
    ] {
        assert!(
            matches!(
                plan_smb_mount_for(SmbMountOs::Linux, host, "Public"),
                Err(SmbMountError::InvalidHost { .. })
            ),
            "host must be refused: {host:?}"
        );
    }

    for share in ["", ".", "..", "team/reports", r"team\reports", "bad\nname"] {
        assert!(
            matches!(
                plan_smb_mount_for(SmbMountOs::Linux, "nas.local", share),
                Err(SmbMountError::InvalidShare { .. })
            ),
            "share must be refused: {share:?}"
        );
    }
}

#[test]
fn reserved_share_characters_are_encoded_instead_of_becoming_url_delimiters() {
    let plan = plan_smb_mount_for(SmbMountOs::Linux, "nas.local", "A?#%'B").unwrap();
    assert_eq!(plan.url, "smb://nas.local/A%3F%23%25%27B");
    assert_eq!(plan.command, "gio mount 'smb://nas.local/A%3F%23%25%27B'");
}

#[test]
fn current_os_entry_point_returns_the_same_bounded_shape() {
    let plan = plan_smb_mount("nas.local", "Public").expect("supported build target");
    assert!(matches!(plan.os.as_str(), "linux" | "macos" | "windows"));
    assert_eq!(plan.url, "smb://nas.local/Public");
    assert!(!plan.command.is_empty());
}
