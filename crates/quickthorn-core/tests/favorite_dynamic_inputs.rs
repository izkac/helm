//! favorite-dynamic-targets 3.3: retained inputs and cache-only folder queries.
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;

use quickthorn_api::{FolderSearchArgs, FolderSearchSource, NativeVariablePolicy};
use quickthorn_core::{
    prepare_dynamic_template_input, EnvLookup, FavoriteStore, KnownFolders, LocalCalendar,
    LocalDate, LocalDateError, NativeKnownFolder, TemplateScope, Workspace,
};
use quickthorn_testkit::{FakeEnvLookup, FakeKnownFolders, FakeLocalCalendar, FakeVfs};
use quickthorn_vfs::{MountTable, VPath};
use serde_json::json;

#[allow(clippy::expect_used)]
fn workspace() -> Workspace {
    let vfs = Arc::new(FakeVfs::builder().dir("/left").dir("/right").build());
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs);
    Workspace::new(
        mounts,
        VPath::parse("/left").expect("left"),
        VPath::parse("/right").expect("right"),
    )
    .expect("workspace")
}

#[test]
fn workspace_retains_injected_inputs_without_reading_them_and_observes_mutations() {
    let mut workspace = workspace();
    // Merely obtaining the lazy native defaults must not resolve anything.
    let _native = (
        workspace.env_lookup(),
        workspace.known_folders(),
        workspace.local_calendar(),
    );
    let environment = Arc::new(FakeEnvLookup::default());
    let folders = Arc::new(FakeKnownFolders::default());
    let first_date = LocalDate::new(2026, 12, 31).expect("date");
    let calendar = Arc::new(FakeLocalCalendar::new(Ok(first_date)));
    environment.set(
        "QUICKTHORN_INJECTED_ONLY",
        Some(OsString::from("configured")),
    );
    let folder = PathBuf::from("configured-documents");
    folders.set(NativeKnownFolder::Documents, Ok(folder.clone()));
    workspace.set_env_lookup(environment.clone());
    workspace.set_known_folders(folders.clone());
    workspace.set_local_calendar(calendar.clone());
    let retained_env = workspace.env_lookup();
    let retained_folders = workspace.known_folders();
    let retained_calendar = workspace.local_calendar();
    assert!(Arc::ptr_eq(
        &retained_env,
        &(environment.clone() as Arc<dyn EnvLookup>)
    ));
    assert!(Arc::ptr_eq(
        &retained_folders,
        &(folders.clone() as Arc<dyn KnownFolders>)
    ));
    assert!(Arc::ptr_eq(
        &retained_calendar,
        &(calendar.clone() as Arc<dyn LocalCalendar>)
    ));
    assert!(environment.calls().is_empty());
    assert!(folders.calls().is_empty());
    assert_eq!(calendar.calls(), 0);
    // These are the services owned by Workspace, usable after releasing its lock.
    drop(workspace);
    assert_eq!(
        retained_env.var_os("QUICKTHORN_INJECTED_ONLY"),
        Some("configured".into())
    );
    assert_eq!(
        retained_folders.resolve(NativeKnownFolder::Documents),
        Ok(folder)
    );
    assert_eq!(retained_calendar.snapshot(), Ok(first_date));
    environment.set("QUICKTHORN_INJECTED_ONLY", None);
    let changed_folder = PathBuf::from("redirected-documents");
    folders.set(NativeKnownFolder::Documents, Ok(changed_folder.clone()));
    let next_date = LocalDate::new(2027, 1, 1).expect("next date");
    calendar.set(Ok(next_date));
    assert_eq!(retained_env.var_os("QUICKTHORN_INJECTED_ONLY"), None);
    assert_eq!(
        retained_folders.resolve(NativeKnownFolder::Documents),
        Ok(changed_folder)
    );
    assert_eq!(retained_calendar.snapshot(), Ok(next_date));
    calendar.set(Err(LocalDateError::Unavailable));
    assert_eq!(
        retained_calendar.snapshot(),
        Err(LocalDateError::Unavailable)
    );
    assert_eq!(
        environment.calls(),
        ["QUICKTHORN_INJECTED_ONLY", "QUICKTHORN_INJECTED_ONLY"]
    );
    assert_eq!(folders.calls(), [NativeKnownFolder::Documents; 2]);
    assert_eq!(calendar.calls(), 3);
}

#[test]
fn workspace_input_replacement_does_not_keep_the_previous_services() {
    let mut workspace = workspace();
    let old_env = Arc::new(FakeEnvLookup::default());
    let old_folders = Arc::new(FakeKnownFolders::default());
    let old_calendar = Arc::new(FakeLocalCalendar::new(Err(LocalDateError::Unavailable)));
    workspace.set_env_lookup(old_env.clone());
    workspace.set_known_folders(old_folders.clone());
    workspace.set_local_calendar(old_calendar.clone());
    let env = Arc::new(FakeEnvLookup::default());
    env.set("NEW", Some("replacement".into()));
    let folders = Arc::new(FakeKnownFolders::default());
    folders.set(
        NativeKnownFolder::Home,
        Ok(PathBuf::from("replacement-home")),
    );
    let date = LocalDate::new(2000, 2, 29).expect("date");
    let calendar = Arc::new(FakeLocalCalendar::new(Ok(date)));
    workspace.set_env_lookup(env.clone());
    workspace.set_known_folders(folders.clone());
    workspace.set_local_calendar(calendar.clone());
    assert_eq!(
        workspace.env_lookup().var_os("NEW"),
        Some("replacement".into())
    );
    assert_eq!(
        workspace.known_folders().resolve(NativeKnownFolder::Home),
        Ok(PathBuf::from("replacement-home"))
    );
    assert_eq!(workspace.local_calendar().snapshot(), Ok(date));
    assert_eq!(env.calls(), ["NEW"]);
    assert_eq!(folders.calls(), [NativeKnownFolder::Home]);
    assert_eq!(calendar.calls(), 1);
    assert!(old_env.calls().is_empty());
    assert!(old_folders.calls().is_empty());
    assert_eq!(old_calendar.calls(), 0);
}

#[test]
fn cached_dynamic_folder_queries_never_read_injected_inputs() {
    let mut workspace = workspace();
    let env = Arc::new(FakeEnvLookup::default());
    let folders = Arc::new(FakeKnownFolders::default());
    let calendar = Arc::new(FakeLocalCalendar::new(Err(LocalDateError::Unavailable)));
    workspace.set_env_lookup(env.clone());
    workspace.set_known_folders(folders.clone());
    workspace.set_local_calendar(calendar.clone());
    let records: Vec<_> = (0..1000).map(|index| {
        let template = match index % 3 {
            0 => format!("{{env:NOT_ON_HOST}}/project-{index}"),
            1 => format!("{{documents}}/project-{index}/{{yyyy}}"),
            _ => format!("{{home}}/project-{index}/{{newest:*}}"),
        };
        json!({"id": format!("dynamic-{index}"), "name": format!("Project {index:04}"),
            "alias": format!("project{index}"), "target": {"kind": "template", "template": template}})
    }).collect();
    let dir = tempfile::tempdir().expect("store");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    std::fs::write(
        store.path(),
        toml::to_string(&json!({"version": 4, "revision": 1, "favorite": records}))
            .expect("document"),
    )
    .expect("seed");
    workspace.attach_hotlist_store(store.clone()).expect("load");
    std::fs::write(store.path(), "broken TOML [").expect("queries must use cache");
    let first = workspace
        .folder_search(FolderSearchArgs {
            source: FolderSearchSource::Favorites,
            ..Default::default()
        })
        .expect("open");
    assert_eq!(first.total, records.len() as u64);
    let last = workspace
        .folder_search(FolderSearchArgs {
            source: FolderSearchSource::Favorites,
            offset: 950,
            expected_revision: Some(first.revision),
            ..Default::default()
        })
        .expect("page");
    assert_eq!(last.rows.len(), 50);
    assert_eq!(
        last.rows.last().expect("last").favorite_id.as_deref(),
        Some("dynamic-999")
    );
    let found = workspace
        .folder_search(FolderSearchArgs {
            source: FolderSearchSource::Favorites,
            text: "project-999".into(),
            ..Default::default()
        })
        .expect("search");
    assert_eq!(found.total, 1);
    assert_eq!(found.rows[0].favorite_id.as_deref(), Some("dynamic-999"));
    assert!(
        env.calls().is_empty(),
        "cached queries must not read environment"
    );
    assert!(
        folders.calls().is_empty(),
        "cached queries must not read folders"
    );
    assert_eq!(
        calendar.calls(),
        0,
        "cached queries must not read the calendar"
    );
    // Calibrate each installed counter through the retained Workspace service.
    assert_eq!(workspace.env_lookup().var_os("NOT_ON_HOST"), None);
    assert!(workspace
        .known_folders()
        .resolve(NativeKnownFolder::Documents)
        .is_err());
    assert_eq!(
        workspace.local_calendar().snapshot(),
        Err(LocalDateError::Unavailable)
    );
    assert_eq!(env.calls(), ["NOT_ON_HOST"]);
    assert_eq!(folders.calls(), [NativeKnownFolder::Documents]);
    assert_eq!(calendar.calls(), 1);
}

#[test]
fn explicit_input_preparation_uses_the_workspace_environment_and_native_name_rules() {
    let mut workspace = workspace();
    let env = Arc::new(FakeEnvLookup::default());
    env.set("CASE_ß", Some("sharp-s".into()));
    env.set("CASE_SS", Some("double-s".into()));
    env.set("Case", Some("mixed".into()));
    env.set("case", Some("lower".into()));
    workspace.set_env_lookup(env.clone());
    assert_eq!(
        workspace.env_lookup().var_os("CASE_ß"),
        Some("sharp-s".into())
    );
    assert_eq!(
        workspace.env_lookup().var_os("CASE_SS"),
        Some("double-s".into())
    );
    assert_eq!(
        workspace.env_lookup().var_os("Case"),
        Some(if cfg!(windows) { "lower" } else { "mixed" }.into())
    );
    assert_eq!(workspace.env_lookup().var_os("case"), Some("lower".into()));
    let prepared = prepare_dynamic_template_input(
        "{env:CASE_ß}/{env:CASE_SS}/{env:MISSING}",
        TemplateScope::Local,
        NativeVariablePolicy::Literal,
        workspace.env_lookup().as_ref(),
    )
    .expect("prepare");
    assert_eq!(prepared.warnings.len(), 1);
    assert_eq!(
        serde_json::to_value(&prepared.warnings[0]).expect("warning"),
        json!({"kind": "undefined_variable", "name": "MISSING"})
    );
    assert_eq!(
        env.calls(),
        ["CASE_ß", "CASE_SS", "Case", "case", "CASE_ß", "CASE_SS", "MISSING"]
    );
}

#[cfg(unix)]
#[test]
fn injected_native_values_preserve_non_utf8_bytes() {
    use std::os::unix::ffi::OsStringExt;
    assert_native_values(OsString::from_vec(vec![b'/', b'x', 0xff]));
}

#[cfg(windows)]
#[test]
fn injected_native_values_preserve_unpaired_utf16() {
    use std::os::windows::ffi::OsStringExt;
    assert_native_values(OsString::from_wide(&[
        b'C' as u16,
        b':' as u16,
        b'\\' as u16,
        0xd800,
    ]));
}

fn assert_native_values(native: OsString) {
    let mut workspace = workspace();
    let env = Arc::new(FakeEnvLookup::default());
    let folders = Arc::new(FakeKnownFolders::default());
    env.set("NATIVE", Some(native.clone()));
    folders.set(NativeKnownFolder::Downloads, Ok(PathBuf::from(&native)));
    workspace.set_env_lookup(env.clone());
    workspace.set_known_folders(folders.clone());
    assert_eq!(
        workspace.env_lookup().var_os("NATIVE"),
        Some(native.clone())
    );
    assert_eq!(
        workspace
            .known_folders()
            .resolve(NativeKnownFolder::Downloads),
        Ok(PathBuf::from(native))
    );
    assert_eq!(env.calls(), ["NATIVE"]);
    assert_eq!(folders.calls(), [NativeKnownFolder::Downloads]);
}
