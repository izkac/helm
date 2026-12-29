//! F164: moving through independently full restored stacks must retain the bound.
use quickthorn_api::PaneRoute;
use quickthorn_core::{PaneSide, Session, SessionStore, Workspace};
use quickthorn_vfs::{MountTable, VPath};
use std::sync::Arc;

#[test]
fn f164_restored_full_history_stacks_stay_bounded_in_both_directions() {
    for backwards in [true, false] {
        let dir = tempfile::tempdir().expect("store directory");
        let store = SessionStore::at(dir.path().join("session.toml"));
        let mut saved = Session::default();
        let stack = vec![PaneRoute::file("/"); 100];
        saved.left.tabs[0].history_back = stack.clone();
        saved.left.tabs[0].history_forward = stack.clone();
        store.save(&saved).expect("save fixture");
        let mut mounts = MountTable::new();
        mounts.mount(
            VPath::root(),
            Arc::new(quickthorn_testkit::FakeVfs::builder().dir("/").build()),
        );
        let mut ws = Workspace::open_from_session(mounts, store, VPath::root()).expect("restore");
        if backwards {
            ws.history_back().expect("back");
        } else {
            ws.history_forward().expect("forward");
        }
        let history = ws.column(PaneSide::Left).active().history();
        let destination = if backwards {
            history.forward()
        } else {
            history.back()
        };
        assert_eq!(
            destination.len(),
            stack.len(),
            "destination stack remains bounded"
        );
    }
}
