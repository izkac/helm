use super::*;

#[cfg(target_os = "linux")]
mod xdg {
    use super::*;
    use std::ffi::OsStr;

    fn resolve(
        folder: KnownFolder,
        home: Option<&OsStr>,
        config: Option<&OsStr>,
    ) -> Result<PathBuf, KnownFolderError> {
        resolve_linux(folder, home, config)
    }

    #[test]
    fn parsed_quoted_home_and_absolute_paths_do_not_need_to_exist() {
        let config = tempfile::tempdir().unwrap();
        let home = config.path().join("absent-home");
        let absolute = config.path().join("absent-transfers");
        std::fs::write(config.path().join("user-dirs.dirs"), format!(
            "# user directories\nXDG_DESKTOP_DIR=\"$HOME/Work desk\"\nXDG_DOCUMENTS_DIR=\"$HOME/Papers\"\nXDG_DOWNLOAD_DIR=\"{}\"\n", absolute.display()
        )).unwrap();
        for (folder, expected) in [
            (KnownFolder::Home, home.clone()),
            (KnownFolder::Desktop, home.join("Work desk")),
            (KnownFolder::Documents, home.join("Papers")),
            (KnownFolder::Downloads, absolute),
        ] {
            assert_eq!(
                resolve(
                    folder,
                    Some(home.as_os_str()),
                    Some(config.path().as_os_str())
                )
                .unwrap(),
                expected
            );
        }
        assert!(!home.exists(), "lookup must never create the target");
    }

    #[test]
    fn repeated_separator_after_home_cannot_replace_the_home_prefix() {
        use std::os::unix::ffi::OsStrExt;
        let config = tempfile::tempdir().unwrap();
        std::fs::write(
            config.path().join("user-dirs.dirs"),
            b"XDG_DOWNLOAD_DIR=\"$HOME//Transfers\"\n",
        )
        .unwrap();
        let result = resolve(
            KnownFolder::Downloads,
            Some(config.path().as_os_str()),
            Some(config.path().as_os_str()),
        )
        .unwrap();
        let mut expected = config.path().as_os_str().as_bytes().to_vec();
        expected.extend_from_slice(b"//Transfers");
        assert_eq!(result.as_os_str().as_bytes(), expected);
    }

    #[test]
    fn missing_config_uses_fixed_home_subfolders() {
        let temp = tempfile::tempdir().unwrap();
        for (folder, name) in [
            (KnownFolder::Desktop, "Desktop"),
            (KnownFolder::Documents, "Documents"),
            (KnownFolder::Downloads, "Downloads"),
        ] {
            assert_eq!(
                resolve(
                    folder,
                    Some(temp.path().as_os_str()),
                    Some(temp.path().as_os_str())
                )
                .unwrap(),
                temp.path().join(name)
            );
        }
    }

    #[test]
    fn default_config_location_and_home_itself_are_supported() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir(home.path().join(".config")).unwrap();
        std::fs::write(
            home.path().join(".config/user-dirs.dirs"),
            b"XDG_DOCUMENTS_DIR=\"$HOME\"\n",
        )
        .unwrap();
        for config in [None, Some(OsStr::new("")), Some(OsStr::new("relative"))] {
            assert_eq!(
                resolve(
                    KnownFolder::Documents,
                    Some(home.path().as_os_str()),
                    config
                )
                .unwrap(),
                home.path()
            );
        }
    }

    #[test]
    fn missing_empty_or_relative_home_is_typed_for_every_token() {
        for home in [None, Some(OsStr::new("")), Some(OsStr::new("relative"))] {
            for folder in [
                KnownFolder::Home,
                KnownFolder::Desktop,
                KnownFolder::Documents,
                KnownFolder::Downloads,
            ] {
                assert_eq!(
                    resolve(folder, home, None),
                    Err(KnownFolderError::Unavailable { folder })
                );
                assert!(KnownFolderError::Unavailable { folder }
                    .to_string()
                    .contains(folder.token()));
            }
        }
    }

    #[test]
    fn oversized_config_falls_back_but_exact_cap_is_accepted() {
        let config = tempfile::tempdir().unwrap();
        let mut bytes = b"XDG_DOWNLOAD_DIR=\"$HOME/Transfers\"\n#".to_vec();
        bytes.resize(64 * 1024, b'x');
        let file = config.path().join("user-dirs.dirs");
        std::fs::write(&file, &bytes).unwrap();
        let resolve_downloads = || {
            resolve(
                KnownFolder::Downloads,
                Some(config.path().as_os_str()),
                Some(config.path().as_os_str()),
            )
            .unwrap()
        };
        assert_eq!(resolve_downloads(), config.path().join("Transfers"));
        bytes.push(b'x');
        std::fs::write(&file, bytes).unwrap();
        assert_eq!(resolve_downloads(), config.path().join("Downloads"));
    }

    #[test]
    fn malformed_or_executable_values_are_inert_and_fall_back() {
        let config = tempfile::tempdir().unwrap();
        for value in [
            "relative",
            "\"relative\"",
            "\"$OTHER/Papers\"",
            "\"$HOMEoops\"",
            "\"$(touch /bad)\"",
            "\"$HOME/Papers\"; echo bad",
            "\"$HOME/`command`\"",
            "\"$HOME/unterminated",
            "\"/bad\0path\"",
        ] {
            std::fs::write(
                config.path().join("user-dirs.dirs"),
                format!("XDG_DOCUMENTS_DIR={value}\n"),
            )
            .unwrap();
            assert_eq!(
                resolve(
                    KnownFolder::Documents,
                    Some(config.path().as_os_str()),
                    Some(config.path().as_os_str())
                )
                .unwrap(),
                config.path().join("Documents"),
                "{value}"
            );
        }
    }

    #[test]
    fn shell_quoted_escapes_and_native_bytes_are_preserved() {
        use std::os::unix::ffi::{OsStrExt, OsStringExt};
        let config = tempfile::tempdir().unwrap();
        let home = PathBuf::from(std::ffi::OsString::from_vec(b"/home/native-\xff".to_vec()));
        std::fs::write(config.path().join("user-dirs.dirs"), b" XDG_DESKTOP_DIR = \"$HOME/Desk \\\"quote\\\" \\$cash \\`literal\\` \\\\ \xff\" # comment\n").unwrap();
        let path = resolve(
            KnownFolder::Desktop,
            Some(home.as_os_str()),
            Some(config.path().as_os_str()),
        )
        .unwrap();
        assert_eq!(
            path.as_os_str().as_bytes(),
            b"/home/native-\xff/Desk \"quote\" $cash `literal` \\ \xff"
        );
    }

    #[test]
    fn parser_matches_exact_keys_and_skips_bad_lines() {
        let config = tempfile::tempdir().unwrap();
        std::fs::write(config.path().join("user-dirs.dirs"), b"broken\nXDG_DOWNLOAD_DIR_EXTRA=\"/wrong\"\nXDG_DOWNLOAD_DIR=\"relative\"\nXDG_DOWNLOAD_DIR=\"/right\"\n").unwrap();
        assert_eq!(
            resolve(
                KnownFolder::Downloads,
                Some(config.path().as_os_str()),
                Some(config.path().as_os_str())
            )
            .unwrap(),
            PathBuf::from("/right")
        );
    }
}
