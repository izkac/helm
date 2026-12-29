use super::*;
use crate::svn;
use std::time::Duration;

#[test]
fn svn_workspace_rejects_an_old_completion_delivered_after_the_new_scan() {
    let root = Path::new("working-copy");
    let earlier_url = "file:///earlier";
    let current_url = "file:///current";
    let mut scans = Scans::new(|root, _| {
        Ok(svn::Status {
            working_copy_root: root.to_owned(),
            repository_url: "file:///current".into(),
            revision_range: 1..=1,
            changes: Vec::new(),
            partial: false,
        })
    });
    let receive_timeout = Duration::from_secs(5);
    scans.request(root, false);
    let (path, generation, result) = scans.receive.recv_timeout(receive_timeout).unwrap();
    let mut earlier = result.unwrap();
    earlier.repository_url = earlier_url.into();
    scans.request(root, true);
    scans.complete((path.clone(), generation, Ok(earlier)));
    scans.state(root);
    let current = scans.receive.recv_timeout(receive_timeout).unwrap();
    scans.complete(current);

    scans.complete((
        path,
        generation,
        Ok(svn::Status {
            working_copy_root: root.to_owned(),
            repository_url: earlier_url.into(),
            revision_range: 0..=0,
            changes: Vec::new(),
            partial: false,
        }),
    ));
    assert!(matches!(
        scans.state(root),
        ScanState::Ready { status, refreshing: false, .. }
            if status.repository_url == current_url
    ));
}
