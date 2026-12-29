use super::*;

fn action(args: &[&str]) -> SuggestionsAction {
    let cli = Cli::try_parse_from(args).expect("suggestions grammar");
    let Commands::Suggestions { action } = cli.command else {
        panic!("suggestions command");
    };
    action
}

#[test]
fn suggestions_cli_grammar() {
    for args in [
        vec![
            "quickthorn-cli",
            "suggestions",
            "list",
            "--offset",
            "2",
            "--len",
            "4",
        ],
        vec![
            "quickthorn-cli",
            "suggestions",
            "forget",
            "/missing",
            "--exclude",
        ],
        vec![
            "quickthorn-cli",
            "suggestions",
            "clear",
            "--store",
            "learned.toml",
        ],
    ] {
        let _ = action(&args);
    }
    assert!(Cli::try_parse_from([
        "quickthorn-cli",
        "settings",
        "--suggestions-store",
        "learned.toml",
        "set",
        "navigation.folder_suggestions",
        "false"
    ])
    .is_ok());
    assert!(Cli::try_parse_from([
        "quickthorn-cli",
        "workspace",
        "--root",
        ".",
        "--suggestions-store",
        "learned.toml"
    ])
    .is_ok());
}

#[test]
fn suggestions_cli_window_limit_is_typed() {
    let root = tempfile::tempdir().unwrap();
    let store = root.path().join("folder-suggestions.toml");
    let settings = root.path().join("settings.toml");
    let action = action(&[
        "quickthorn-cli",
        "suggestions",
        "list",
        "--store",
        store.to_str().unwrap(),
        "--settings-store",
        settings.to_str().unwrap(),
        "--len",
        "201",
    ]);
    let error = suggestions::run(action).unwrap_err().to_string();
    assert!(error.contains("WindowLenExceeded"), "{error}");
    assert!(error.contains("200"), "{error}");
    assert!(!store.exists());
}

#[test]
fn suggestions_cli_inactive_failure_is_typed() {
    let root = tempfile::tempdir().unwrap();
    let store = root.path().join("folder-suggestions.toml");
    let settings = root.path().join("settings.toml");
    let action = action(&[
        "quickthorn-cli",
        "suggestions",
        "clear",
        "--store",
        store.to_str().unwrap(),
        "--settings-store",
        settings.to_str().unwrap(),
    ]);
    let error = suggestions::run(action).unwrap_err().to_string();
    assert!(
        error.contains("CommandUnavailable") || error.contains("SuggestionsStoreInactive"),
        "{error}"
    );
    assert!(!store.exists());
}

#[test]
fn suggestions_cli_directive_grammar() {
    assert!(parse_directive("query folder-suggestions").is_ok());
    assert!(parse_directive("query folder-suggestions 3 12").is_ok());
    assert!(parse_directive("query folder-suggestions bad").is_err());
    assert!(parse_directive("query folder-suggestions 0 50 extra").is_err());
    assert!(matches!(parse_directive("quit"), Ok(Directive::Quit)));
    assert!(parse_directive("quit extra").is_err());
}

#[test]
fn suggestions_cli_default_store_resolution() {
    use quickthorn_core::suggestions::{ENV_FILE, FILE_NAME};
    let expected = std::env::var_os(ENV_FILE)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            quickthorn_platform::paths::data_dir()
                .unwrap()
                .join(FILE_NAME)
        });
    assert_eq!(suggestions::store_path(None).unwrap(), expected);
    let explicit = PathBuf::from("explicit.toml");
    assert_eq!(
        suggestions::store_path(Some(explicit.clone())).unwrap(),
        explicit
    );
}

#[test]
fn suggestions_cli_invalid_path_failure_is_typed() {
    let action = action(&["quickthorn-cli", "suggestions", "forget", "relative"]);
    let error = suggestions::run(action).unwrap_err().to_string();
    assert!(error.contains("SuggestionsInvalidPath"), "{error}");
}

#[test]
fn suggestions_cli_lock_and_exclusion_failures_are_distinct() {
    use quickthorn_core::suggestions::{LOCK_FILE_NAME, MAX_EXCLUSION_PATTERNS};
    let root = tempfile::tempdir().unwrap();
    let store = root.path().join("folder-suggestions.toml");
    let settings_path = root.path().join("settings.toml");
    let settings_store = quickthorn_core::SettingsStore::at(&settings_path);
    let mut settings = settings_store.load().unwrap();
    settings.navigation.folder_suggestions = Some(true);
    settings.navigation.suggestion_exclusions = (0..MAX_EXCLUSION_PATTERNS)
        .map(|i| format!("/excluded-{i}"))
        .collect();
    settings_store.save(&settings).unwrap();
    let args = [
        "quickthorn-cli",
        "suggestions",
        "clear",
        "--store",
        store.to_str().unwrap(),
        "--settings-store",
        settings_path.to_str().unwrap(),
    ];
    // Opening an empty store takes no lock; Clear takes the real process lock.
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.path().join(LOCK_FILE_NAME))
        .unwrap();
    lock.try_lock().unwrap();
    let busy = suggestions::run(action(&args)).unwrap_err().to_string();
    assert!(busy.contains("SuggestionsLockBusy"), "{busy}");
    drop(lock);
    let path = root.path().join("a-folder");
    let excluded = suggestions::run(action(&[
        "quickthorn-cli",
        "suggestions",
        "forget",
        path.to_str().unwrap(),
        "--exclude",
        "--store",
        store.to_str().unwrap(),
        "--settings-store",
        settings_path.to_str().unwrap(),
    ]))
    .unwrap_err()
    .to_string();
    assert!(excluded.contains("SuggestionsExclusionLimit"), "{excluded}");
    assert_ne!(busy, excluded);
    assert!(!store.exists());
}

#[cfg(feature = "dev-fixtures")]
#[test]
fn suggestions_cli_today_validates_calendar_dates() {
    assert!(Cli::try_parse_from([
        "quickthorn-cli",
        "workspace",
        "--root",
        ".",
        "--today",
        "2026-11-04"
    ])
    .is_ok());
    for day in ["2026-02-30", "2026-13-01", "2026-1-1", "junk"] {
        assert!(Cli::try_parse_from([
            "quickthorn-cli",
            "workspace",
            "--root",
            ".",
            "--today",
            day
        ])
        .is_err());
    }
}

#[cfg(not(feature = "dev-fixtures"))]
#[test]
fn suggestions_cli_today_is_unavailable_without_dev_fixtures() {
    assert!(Cli::try_parse_from([
        "quickthorn-cli",
        "workspace",
        "--root",
        ".",
        "--today",
        "2026-11-04"
    ])
    .is_err());
    assert!(Cli::try_parse_from([
        "quickthorn-cli",
        "suggestions",
        "list",
        "--today",
        "2026-11-04"
    ])
    .is_err());
}

#[test]
fn suggestions_cli_failed_reenable_keeps_settings_off() {
    let root = tempfile::tempdir().unwrap();
    let settings = root.path().join("settings.toml");
    let store = root.path().join("folder-suggestions.toml");
    let settings_store = quickthorn_core::SettingsStore::at(&settings);
    let mut snapshot = settings_store.load().unwrap();
    snapshot.navigation.folder_suggestions = Some(false);
    settings_store.save(&snapshot).unwrap();
    // A directory at the file path refuses publishing the fresh store.
    std::fs::create_dir(&store).unwrap();
    assert!(run_settings_set_with_suggestions(
        "navigation.folder_suggestions",
        "true",
        Some(settings.clone()),
        None,
        Some(store.clone())
    )
    .is_err());
    assert_eq!(settings_store.load().unwrap(), snapshot);
    assert!(store.is_dir());

    std::fs::remove_dir(&store).unwrap();
    std::fs::create_dir(root.path().join("settings.toml.tmp")).unwrap();
    let error = run_settings_set_with_suggestions(
        "navigation.folder_suggestions",
        "true",
        Some(settings),
        None,
        Some(store.clone()),
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("SettingsIo"), "{error}");
    assert_eq!(settings_store.load().unwrap(), snapshot);
    assert!(
        !store.exists(),
        "failed save rolls back the prepared enable"
    );
}
