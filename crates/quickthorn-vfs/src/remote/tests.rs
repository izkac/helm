use super::*;

#[test]
fn ftp_legacy_and_machine_names_keep_spaces_and_unknown_dates() {
    for (line, machine, dir) in [
        ("type=file;size=42;modify=bogus; Résumé 1", true, false),
        ("-rw-r--r-- 1 a b 42 Jan 12 12:45 Résumé 1", false, false),
        ("12-31-23  05:42PM       <DIR> Résumé 1", false, true),
    ] {
        let row = ftp::entry(line, machine).unwrap().unwrap();
        assert_eq!(row.name.display(), "Résumé 1");
        assert_eq!(row.metadata.is_dir(), dir);
        assert!(row.metadata.mtime.is_none());
        if !dir {
            assert_eq!(row.metadata.size, 42);
        }
    }
    assert!(ftp::entry("type=file;size=10; ../outside", true).is_err());
    assert!(ftp::entry("not a listing", false).is_err());
}

#[test]
fn webdav_xml_rejects_doctypes_wrong_paths_and_bad_documents() {
    let url = reqwest::Url::parse("https://example.test/a/").unwrap();
    for doc in [
        "<bad>",
        "<!DOCTYPE a [<!ENTITY x 'boom'>]><a>&x;</a>",
        "<multistatus/>",
    ] {
        assert!(webdav::parse(doc, &url).is_err());
    }
    for prefix in ["D", "d", "dav"] {
        let xml=format!("<{prefix}:multistatus xmlns:{prefix}='DAV:'><{prefix}:response><{prefix}:href>/a/</{prefix}:href><{prefix}:propstat><{prefix}:prop><{prefix}:resourcetype><{prefix}:collection/></{prefix}:resourcetype></{prefix}:prop><{prefix}:status>HTTP/1.1 200 OK</{prefix}:status></{prefix}:propstat></{prefix}:response></{prefix}:multistatus>");
        assert!(webdav::parse(&xml, &url).unwrap().0.is_dir());
        for path in [
            "/other/",
            "https://elsewhere.test/a/",
            "/a/%2F",
            "/a/%2e%2e",
        ] {
            assert!(webdav::parse(&xml.replace("/a/", path), &url).is_err());
        }
    }
}

#[test]
fn webdav_status_refusals_are_typed() {
    for status in [401, 403, 404, 405, 409, 412] {
        let err = webdav::refusal(status, "/a", "server", 443);
        assert!(matches!(
            (status, err),
            (401, VfsError::AuthenticationFailed { .. })
                | (403, VfsError::AccessDenied { .. })
                | (404, VfsError::NotFound { .. })
                | (405, VfsError::Unsupported { .. })
                | (409, VfsError::InvalidInput { .. })
                | (412, VfsError::AlreadyExists { .. })
        ));
    }
}

#[test]
fn ftp_symlinks_are_listed_without_following_them() {
    for (line, machine) in [
        ("type=OS.unix=symlink;size=0; link", true),
        ("lrwxrwxrwx 1 a b 2 Jan 12 12:45 link -> /other", false),
    ] {
        let row = ftp::entry(line, machine).unwrap().unwrap();
        assert_eq!(row.name.display(), "link");
        assert!(matches!(
            row.metadata.file_type,
            FileType::Symlink { target: None }
        ));
    }
}
