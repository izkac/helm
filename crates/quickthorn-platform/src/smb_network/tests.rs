use super::*;

#[test]
fn native_uri_parser_keeps_unicode_and_rejects_wrong_host_or_subpaths() {
    assert_eq!(
        identity_from_uri("NAS.local.", "smb://nas.local/Team%20Files%20%C4%8Caj"),
        validated_identity("nas.local", "Team Files Čaj")
    );
    for uri in [
        "smb://other/Public",
        "smb://user:password@nas.local/Public",
        "smb://nas.local/Public/child",
        "smb://nas.local/%2E%2E",
        "smb://nas.local/%2Fetc",
        "smb://nas.local/Public?password=secret",
    ] {
        assert_eq!(
            identity_from_uri("nas.local", uri),
            Err(SmbNetworkError::InvalidData)
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn gio_errors_keep_cancel_permission_busy_and_missing_facility_distinct() {
    for (code, expected) in [
        (gio::IOErrorEnum::Cancelled, SmbNetworkError::Cancelled),
        (
            gio::IOErrorEnum::PermissionDenied,
            SmbNetworkError::PermissionDenied,
        ),
        (gio::IOErrorEnum::Busy, SmbNetworkError::Busy),
        (gio::IOErrorEnum::TimedOut, SmbNetworkError::TimedOut),
    ] {
        assert_eq!(
            linux::map_error(glib::Error::new(code, "untrusted private text")),
            expected
        );
    }
    assert!(matches!(
        linux::map_error(glib::Error::new(
            gio::IOErrorEnum::NotSupported,
            "no backend"
        )),
        SmbNetworkError::Unsupported { .. }
    ));
}

#[cfg(target_os = "linux")]
#[test]
fn gio_wait_rejects_success_after_cancellation_or_timeout() {
    let _guard = linux::TEST_GIO_LOCK.lock().unwrap();
    for cancelled in [true, false] {
        let request = SmbRequest::new(
            if cancelled {
                Duration::from_secs(1)
            } else {
                Duration::ZERO
            },
            10,
        );
        let cancel = request.clone();
        let result: Result<(), _> = linux::run(None, &request, move |_, tx| {
            if cancelled {
                cancel.cancel();
            }
            let _ = tx.send(Ok(()));
        });
        assert_eq!(
            result,
            Err(if cancelled {
                SmbNetworkError::Cancelled
            } else {
                SmbNetworkError::TimedOut
            })
        );
    }
}

#[test]
fn bounded_worker_does_not_spawn_more_work_while_native_call_is_stuck() {
    let gate = Arc::new(AtomicBool::new(false));
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let request = SmbRequest::default();
    let worker_request = request.clone();
    let worker_gate = gate.clone();
    let thread = std::thread::spawn(move || {
        bounded_blocking(worker_gate, &worker_request, move || {
            entered_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            Ok(())
        })
    });
    entered_rx.recv().unwrap();
    request.cancel();
    assert_eq!(thread.join().unwrap(), Err(SmbNetworkError::Cancelled));
    assert_eq!(
        bounded_blocking(gate.clone(), &SmbRequest::default(), || Ok(())),
        Err(SmbNetworkError::Busy)
    );
    release_tx.send(()).unwrap();
}

#[test]
fn windows_capabilities_and_native_errors_preserve_exact_scope() {
    for root in [r"\\nas.local\Public", "X:\\subdir", "/mnt/share"] {
        assert!(
            !windows::disconnect_capability(&SmbMountTarget {
                root: root.into(),
                identity: validated_identity("nas.local", "Public").unwrap()
            })
            .supported
        );
    }
    assert!(
        windows::disconnect_capability(&SmbMountTarget {
            root: "X:\\".into(),
            identity: validated_identity("nas.local", "Public").unwrap()
        })
        .supported
    );
    assert_eq!(
        windows::map_status(1326),
        SmbNetworkError::AuthenticationRequired
    );
    assert_eq!(windows::map_status(5), SmbNetworkError::PermissionDenied);
    assert_eq!(windows::map_status(2401), SmbNetworkError::Busy);
    assert_eq!(
        windows::map_sign_in_status(0),
        Ok(SmbSignInOutcome::Authenticated)
    );
    assert_eq!(
        windows::map_sign_in_status(1223),
        Ok(SmbSignInOutcome::Cancelled)
    );
    assert_eq!(
        windows::map_sign_in_status(1326),
        Err(SmbNetworkError::AuthenticationRequired)
    );
    assert_eq!(
        windows::map_sign_in_status(5),
        Err(SmbNetworkError::PermissionDenied)
    );
}

#[test]
fn smb_server_sign_in_targets_validate_hosts_strictly() {
    assert_eq!(
        smb_server_unc_ipc("atheneum.local").unwrap(),
        r"\\atheneum.local\IPC$"
    );
    assert_eq!(
        smb_server_unc_ipc("192.0.2.17").unwrap(),
        r"\\192.0.2.17\IPC$"
    );
    assert_eq!(
        smb_share_unc("atheneum.local", "MULTIMEDIA").unwrap(),
        r"\\atheneum.local\MULTIMEDIA"
    );
    assert_eq!(
        smb_server_url("atheneum.local").unwrap(),
        "smb://atheneum.local/"
    );
    for bad in [
        "",
        "user@atheneum.local",
        "atheneum.local/share",
        "bad host",
    ] {
        assert_eq!(smb_server_unc_ipc(bad), Err(SmbNetworkError::InvalidData));
        assert_eq!(smb_server_url(bad), Err(SmbNetworkError::InvalidData));
    }
}

#[cfg(unix)]
#[test]
fn macos_child_runner_reads_both_pipes_and_reports_auth_without_leaking_output() {
    let mut child = std::process::Command::new("/bin/sh");
    child.args(["-c", "printf 'disk rows'; printf 'notice' >&2"]);
    assert_eq!(
        macos::run_child(&mut child, &SmbRequest::default()).unwrap(),
        b"disk rows"
    );
    let mut child = std::process::Command::new("/bin/sh");
    child.args([
        "-c",
        "printf 'Authentication error: private secret' >&2; exit 1",
    ]);
    assert_eq!(
        macos::run_child(&mut child, &SmbRequest::default()),
        Err(SmbNetworkError::AuthenticationRequired)
    );
}

#[cfg(unix)]
#[test]
fn macos_child_runner_kills_oversized_and_cancelled_children() {
    let mut child = std::process::Command::new("/bin/sh");
    child.args(["-c", "while :; do printf 'xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx'; done"]);
    assert_eq!(
        macos::run_child(&mut child, &SmbRequest::default()),
        Err(SmbNetworkError::InvalidData)
    );
    let request = SmbRequest::new(Duration::from_millis(20), 10);
    let mut child = std::process::Command::new("/bin/sh");
    child.args(["-c", "while :; do :; done"]);
    assert_eq!(
        macos::run_child(&mut child, &request),
        Err(SmbNetworkError::TimedOut)
    );
}

#[test]
fn gio_mount_root_uri_accepts_exact_share_trailing_slash() {
    assert_eq!(
        identity_from_uri("atheneum.local", "smb://atheneum.local./storage/"),
        validated_identity("atheneum.local", "storage")
    );
}

#[test]
fn review_regression_macos_ambiguous_listing_is_unsupported() {
    // Apple prints %-48s%-8s%s: these two DIFFERENT valid shares produce
    // exactly the same output row. A parser cannot recover the actual name.
    let short = "Public";
    let long = format!("{short}{}Disk    Archive", " ".repeat(42));
    assert_ne!(
        validated_identity("nas.local", short),
        validated_identity("nas.local", &long)
    );
    assert_eq!(
        format!("{short:<48}{:<8}ArchiveDisk    comment", "Disk"),
        format!("{long:<48}{:<8}comment", "Disk")
    );
    let capabilities = macos::capabilities();
    assert!(!capabilities.browse);
    assert!(capabilities.disconnect);
    assert!(capabilities
        .reason
        .as_deref()
        .unwrap()
        .contains("known share"));
    for host in ["nas.local", "2001:db8::1"] {
        assert!(matches!(
            macos::browse(host, &SmbRequest::default()),
            Err(SmbNetworkError::Unsupported { .. })
        ));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn review_regression_gvfs_aborted_password_dialog_is_cancelled() {
    assert_eq!(
        linux::map_mount_error(
            glib::Error::new(
                gio::IOErrorEnum::FailedHandled,
                "Other operation already reported its error"
            ),
            false
        ),
        SmbNetworkError::Failed
    );
    assert_eq!(
        linux::map_mount_error(
            glib::Error::new(gio::IOErrorEnum::FailedHandled, "Password dialog cancelled"),
            true
        ),
        SmbNetworkError::Cancelled
    );
}

#[test]
fn review_regression_ipv6_uri_uses_raw_endpoint_host() {
    assert_eq!(
        identity_from_uri("2001:db8::1", "smb://[2001:db8::1]/Public"),
        validated_identity("2001:db8::1", "Public")
    );
    assert_eq!(
        identity_from_uri("2001:db8::1", "smb://[2001:0db8:0:0:0:0:0:1]/Public/"),
        validated_identity("2001:db8::1", "Public")
    );
    for uri in [
        "smb://[2001:db8::2]/Public",
        "smb://[2001:db8::1]:445/Public",
        "smb://[nas.local]/Public",
    ] {
        assert_eq!(
            identity_from_uri("2001:db8::1", uri),
            Err(SmbNetworkError::InvalidData)
        );
    }
}
