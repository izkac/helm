use quickthorn_platform::{drives::SmbIdentity, smb_network::*};
use std::{path::PathBuf, sync::Arc, time::Duration};

fn share(name: &str) -> SmbIdentity {
    SmbIdentity {
        host: "nas.local".into(),
        share: name.into(),
    }
}

#[test]
fn browse_caps_results_and_preserves_exact_names() {
    let rows = vec![share("Storage"), share("Team Files Čaj"), share("Public")];
    let fake = FakeSmbNetwork::new();
    fake.push_browse(Ok(SmbBrowseResult {
        shares: rows.clone(),
        truncated: false,
    }));
    let request = SmbRequest::new(Duration::from_secs(1), rows.len() - 1);
    let result = fake.browse("NAS.local.", &request).unwrap();
    assert_eq!(result.shares, rows[..rows.len() - 1]);
    assert!(result.truncated);
}

#[test]
fn browse_rejects_wrong_hosts_unsafe_names_and_credentials() {
    for row in [
        SmbIdentity {
            host: "other.local".into(),
            share: "Public".into(),
        },
        SmbIdentity {
            host: "nas.local".into(),
            share: "../Public".into(),
        },
        share(".."),
        SmbIdentity {
            host: "user:secret@nas.local".into(),
            share: "Public".into(),
        },
    ] {
        let fake = FakeSmbNetwork::new();
        fake.push_browse(Ok(SmbBrowseResult {
            shares: vec![row],
            truncated: false,
        }));
        assert!(matches!(
            fake.browse("nas.local", &SmbRequest::default()),
            Err(SmbNetworkError::InvalidData)
        ));
    }
}

#[test]
fn cancellation_and_zero_budget_cannot_deliver_success() {
    for cancelled in [true, false] {
        let fake = FakeSmbNetwork::new();
        fake.push_browse(Ok(SmbBrowseResult {
            shares: vec![share("Public")],
            truncated: false,
        }));
        let request = SmbRequest::new(
            if cancelled {
                Duration::from_secs(1)
            } else {
                Duration::ZERO
            },
            10,
        );
        if cancelled {
            request.cancel();
        }
        assert_eq!(
            fake.browse("nas.local", &request),
            Err(if cancelled {
                SmbNetworkError::Cancelled
            } else {
                SmbNetworkError::TimedOut
            })
        );
    }
}

#[test]
fn fake_disconnect_changes_only_exact_selected_mount() {
    let storage = SmbMountTarget {
        root: PathBuf::from("/mnt/storage"),
        identity: share("Storage"),
    };
    let public = SmbMountTarget {
        root: PathBuf::from("/mnt/public"),
        identity: share("Public"),
    };
    let mounted = Arc::new(std::sync::Mutex::new(vec![storage.clone(), public.clone()]));
    let fake = FakeSmbNetwork::new();
    let state = mounted.clone();
    fake.set_disconnect_handler(move |target| {
        state.lock().unwrap().retain(|row| row != target);
        Ok(())
    });
    fake.disconnect(&storage, &SmbRequest::default()).unwrap();
    assert_eq!(*mounted.lock().unwrap(), vec![public]);
    assert_eq!(fake.disconnects(), vec![storage]);
}

#[test]
fn typed_failures_are_preserved_without_empty_success() {
    for error in [
        SmbNetworkError::AuthenticationRequired,
        SmbNetworkError::PermissionDenied,
        SmbNetworkError::Busy,
        SmbNetworkError::Cancelled,
        SmbNetworkError::TimedOut,
        SmbNetworkError::Unsupported {
            reason: "Install the OS SMB facility or enter a known share".into(),
        },
    ] {
        let fake = FakeSmbNetwork::new();
        fake.push_browse(Err(error.clone()));
        assert_eq!(fake.browse("nas.local", &SmbRequest::default()), Err(error));
    }
}

#[test]
fn native_capabilities_refuse_ambiguous_or_privileged_mounts() {
    let os = OsSmbNetwork::new();
    let target = SmbMountTarget {
        root: PathBuf::from("/mnt/kernel-cifs"),
        identity: share("Storage"),
    };
    assert!(!os.disconnect_capability(&target).supported);
}
