//! What an installation left behind under the product's previous name, Helm.
//!
//! The first start under the new name takes Helm's data over: files move to the
//! new data folder, saved passwords move when they are first used, and Helm's
//! scheduled checks are removed so the new ones can replace them. After that
//! nothing is read under the old name again.
//!
//! `scripts/rename-product.py` skips this file.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::{fs, io};

use crate::credentials::{CredentialError, CredentialStore};

/// Written once the move is complete, or when there was nothing to move.
const DONE: &str = "previous-data-moved";

/// The data folder Helm used, beside the current one.
#[must_use]
pub fn data_dir(current: &Path) -> PathBuf {
    current.with_file_name("helm")
}

/// Whether the first start under the new name still has to happen.
#[must_use]
pub fn is_pending(current: &Path) -> bool {
    !current.join(DONE).exists()
}

/// Record that nothing is left to move.
///
/// # Errors
/// The data folder cannot be created or written.
pub fn finish(current: &Path) -> io::Result<()> {
    fs::create_dir_all(current)?;
    fs::write(current.join(DONE), b"")
}

/// Programs an installer put into the data folder. Its uninstaller removes them.
fn is_program(name: &OsStr) -> bool {
    let name = name.to_string_lossy().to_lowercase();
    name == "resources"
        || name == "license.txt"
        || [".exe", ".dll", ".lnk"]
            .iter()
            .any(|end| name.ends_with(end))
}

/// Move everything Helm stored from `old` to `new` and return whether there was
/// anything. Stopping halfway is safe: the next call moves the rest.
///
/// # Errors
/// A file cannot be moved. The queue goes first, because Windows refuses to
/// move it while Helm is running, and then nothing has changed yet.
pub fn move_data(old: &Path, new: &Path) -> io::Result<bool> {
    let entries = match fs::read_dir(old) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    let mut names = Vec::new();
    for entry in entries {
        let name = entry?.file_name();
        if !is_program(&name) {
            names.push(name);
        }
    }
    names.sort_by_key(|name| name != "queue");
    fs::create_dir_all(new)?;
    for name in &names {
        let to = new.join(name);
        if fs::symlink_metadata(&to).is_ok() {
            // Only a build that never finished its first start can have left
            // this here. Helm's data wins, but nothing is thrown away.
            let mut aside = name.clone();
            aside.push(".before-move");
            fs::rename(&to, new.join(aside))?;
        }
        fs::rename(old.join(name), &to)?;
    }
    rename_inside(new)?;
    // Fails while programs are still there, which is right.
    let _ = fs::remove_dir(old);
    // The web view's cache. It holds nothing Helm stored itself.
    let _ = fs::remove_dir_all(old.with_file_name("dev.helm.desktop"));
    Ok(!names.is_empty())
}

/// Update the few old names stored inside the files.
fn rename_inside(new: &Path) -> io::Result<()> {
    let settings = new.join("settings.toml");
    match fs::read_to_string(&settings) {
        Ok(before) => {
            let mut after = before.clone();
            for (was, now) in [
                ("night-helm", "night-quickthorn"),
                ("helm-default", "quickthorn-default"),
                ("helm", "quickthorn"), // context_menu
            ] {
                for quote in ['"', '\''] {
                    after = after.replace(
                        &format!("{quote}{was}{quote}"),
                        &format!("{quote}{now}{quote}"),
                    );
                }
            }
            if after != before {
                let staged = new.join("settings.toml.new");
                fs::write(&staged, after)?;
                fs::rename(&staged, &settings)?;
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let sessions = match fs::read_dir(new.join("edit-sessions")) {
        Ok(sessions) => sessions,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    for session in sessions {
        let session = session?.path();
        let manifest = session.join(".helm-edit-session.json");
        if manifest.exists() {
            fs::rename(&manifest, session.join(crate::edit_temp::MANIFEST))?;
        }
    }
    Ok(())
}

/// Rename the note Helm left in a managed folder, if the folder has no new one.
/// Returns false when an old note is there and has to be used where it is.
#[must_use]
pub fn move_folder_note(folder: &Path, name: &str) -> bool {
    let old = folder.join(FOLDER_NOTE);
    fs::symlink_metadata(folder.join(name)).is_ok()
        || fs::symlink_metadata(&old).is_err()
        || crate::rename_no_replace(&old, &folder.join(name)).is_ok()
}

/// The name of the note Helm left in managed folders.
pub const FOLDER_NOTE: &str = ".helm-lease.json";

/// Take a password over from Helm's entry: save it under the new name, check
/// it, then delete the old one.
///
/// # Errors
/// [`CredentialError::NotFound`] for the new name when Helm had none either.
pub(crate) fn move_secret(
    store: &dyn CredentialStore,
    service: &str,
    account: &str,
) -> Result<String, CredentialError> {
    let missing = || CredentialError::NotFound {
        service: service.to_owned(),
        account: account.to_owned(),
    };
    let old = old_service(service).ok_or_else(missing)?;
    let secret = store.get(&old, account).map_err(|error| match error {
        CredentialError::NotFound { .. } => missing(),
        other => other,
    })?;
    store.set(service, account, &secret)?;
    if store.get(service, account)? == secret {
        // Left behind is harmless: the new entry is always asked first.
        let _ = store.delete(&old, account);
    }
    Ok(secret)
}

/// `<product>.sftp` as Helm called it.
pub(crate) fn old_service(service: &str) -> Option<String> {
    let kind = service.strip_prefix("quickthorn.")?;
    Some(format!("helm.{kind}"))
}

/// Remove Helm's daily check and return whether it was installed. Its storage
/// check is removed too, when it belongs to the data folder `old`.
// ponytail: Windows only. Helm 0.9 for macOS and Linux were previews; there the
// old timer calls a program that is gone and does nothing.
#[must_use]
pub fn remove_scheduled_checks(old: &Path) -> bool {
    #[cfg(windows)]
    {
        use crate::scheduler::{OsSchedulerWriter, SchedulerWriter as _};
        let run = |args: &[&str]| OsSchedulerWriter.run_command("schtasks", args, None).ok();
        let storage = "HelmDeveloperStorage";
        let folder = old.to_string_lossy().to_lowercase();
        if run(&["/Query", "/TN", storage, "/XML"])
            .is_some_and(|out| out.success() && out.stdout.to_lowercase().contains(&folder))
        {
            let _ = run(&["/Delete", "/TN", storage, "/F"]);
        }
        run(&["/Delete", "/TN", "HelmManagedFoldersCheck", "/F"]).is_some_and(|out| out.success())
    }
    #[cfg(not(windows))]
    {
        let _ = old;
        false
    }
}

/// Show a start-up problem in a window; the desktop program has no console.
#[cfg(windows)]
pub fn show_problem(message: &str) {
    use windows::core::HSTRING;
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONWARNING, MB_OK};
    // SAFETY: both strings outlive the call, and no owner window is passed.
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(message),
            &HSTRING::from("Quickthorn"),
            MB_OK | MB_ICONWARNING,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::credentials::FakeCredentialStore;

    #[test]
    fn data_moves_once_and_programs_stay() {
        let base = tempfile::tempdir().unwrap();
        let new = base.path().join("quickthorn");
        let old = data_dir(&new);
        fs::create_dir_all(old.join("queue")).unwrap();
        fs::create_dir_all(old.join("edit-sessions/one")).unwrap();
        fs::write(old.join("queue/queue.jsonl"), "jobs").unwrap();
        fs::write(old.join("edit-sessions/one/.helm-edit-session.json"), "{}").unwrap();
        fs::write(old.join("helm-cli.exe"), "program").unwrap();
        fs::create_dir_all(base.path().join("dev.helm.desktop/EBWebView")).unwrap();
        fs::write(
            old.join("settings.toml"),
            "[ui]\ntheme = \"night-helm\"\nstart = 'S:/Projects/helm'\ncontext_menu = \"helm\"\n[keymap]\npreset = 'helm-default'\n",
        )
        .unwrap();
        // Left by a build that never finished a first start.
        fs::create_dir_all(&new).unwrap();
        fs::write(new.join("settings.toml"), "unused").unwrap();

        assert!(is_pending(&new));
        assert!(move_data(&old, &new).unwrap());
        finish(&new).unwrap();
        assert!(!is_pending(&new));

        assert_eq!(
            fs::read_to_string(new.join("queue/queue.jsonl")).unwrap(),
            "jobs"
        );
        assert_eq!(
            fs::read_to_string(new.join("settings.toml")).unwrap(),
            "[ui]\ntheme = \"night-quickthorn\"\nstart = 'S:/Projects/helm'\ncontext_menu = \"quickthorn\"\n[keymap]\npreset = 'quickthorn-default'\n"
        );
        assert_eq!(
            fs::read_to_string(new.join("settings.toml.before-move")).unwrap(),
            "unused"
        );
        assert!(new
            .join("edit-sessions/one")
            .join(crate::edit_temp::MANIFEST)
            .is_file());
        let left: Vec<_> = fs::read_dir(&old)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left, ["helm-cli.exe"]);
        assert!(!base.path().join("dev.helm.desktop").exists());
    }

    #[test]
    fn nothing_to_move_is_not_an_error() {
        let base = tempfile::tempdir().unwrap();
        let new = base.path().join("quickthorn");
        assert!(!move_data(&data_dir(&new), &new).unwrap());
    }

    #[cfg(windows)]
    #[test]
    fn a_running_helm_stops_the_move_before_anything_changes() {
        let base = tempfile::tempdir().unwrap();
        let new = base.path().join("quickthorn");
        let old = data_dir(&new);
        fs::create_dir_all(old.join("queue")).unwrap();
        fs::write(old.join("settings.toml"), "kept").unwrap();
        let _open = fs::File::create(old.join("queue/queue.jsonl")).unwrap();
        assert!(move_data(&old, &new).is_err());
        assert!(old.join("settings.toml").is_file() && !new.join("settings.toml").exists());
    }

    #[test]
    fn a_password_moves_on_first_use() {
        let store = FakeCredentialStore::new();
        store
            .set("helm.sftp", "someone@host:22", "example")
            .unwrap();
        let moved = move_secret(&store, "quickthorn.sftp", "someone@host:22").unwrap();
        assert_eq!(moved, "example");
        assert_eq!(
            store.get("quickthorn.sftp", "someone@host:22").unwrap(),
            "example"
        );
        assert!(!store.has("helm.sftp", "someone@host:22").unwrap());
        assert!(matches!(
            move_secret(&store, "quickthorn.ftp", "nobody"),
            Err(CredentialError::NotFound { service, .. }) if service == "quickthorn.ftp"
        ));
    }

    #[test]
    fn a_folder_note_is_renamed_unless_a_new_one_exists() {
        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join(FOLDER_NOTE), "old").unwrap();
        assert!(move_folder_note(folder.path(), "new.json"));
        assert_eq!(
            fs::read_to_string(folder.path().join("new.json")).unwrap(),
            "old"
        );
        fs::write(folder.path().join(FOLDER_NOTE), "older").unwrap();
        assert!(move_folder_note(folder.path(), "new.json"));
        assert_eq!(
            fs::read_to_string(folder.path().join("new.json")).unwrap(),
            "old"
        );
    }
}
