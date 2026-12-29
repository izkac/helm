//! favorite-dynamic-targets task 2.5: the separate v4 example uses the real loader.
#![allow(clippy::expect_used, clippy::panic)]

use quickthorn_api::{DynamicTargetClass, FavoritePlace, FavoriteTarget};
use quickthorn_core::{FavoriteStore, TemplatePartKind, TemplateScope};

const EXAMPLE: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/hotlist.toml.example"));

fn v4_document() -> String {
    let begin = EXAMPLE
        .lines()
        .position(|line| line.starts_with("# --- BEGIN v4 EXAMPLE"))
        .expect("the example has a separate BEGIN v4 marker");
    let end = EXAMPLE
        .lines()
        .position(|line| line.starts_with("# --- END v4 EXAMPLE"))
        .expect("the example has a separate END v4 marker");
    assert!(begin < end, "BEGIN precedes END");
    let mut body = String::new();
    for line in EXAMPLE.lines().skip(begin + 1).take(end - begin - 1) {
        body.push_str(
            line.strip_prefix("# ")
                .or_else(|| line.strip_prefix('#'))
                .expect("every v4 block line is commented"),
        );
        body.push('\n');
    }
    body
}

#[test]
fn v4_example_loads_every_dynamic_form_as_canonical_cached_syntax() {
    use DynamicTargetClass::{FileSystem, NoIo};
    let body = v4_document();
    assert!(body.lines().any(|line| line == "version = 4"));
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("hotlist.toml");
    std::fs::write(&path, &body).expect("write example");

    // No workspace, provider, calendar, environment lookup or input converter
    // is supplied: loading canonical data validates syntax, never resolves it.
    let snapshot = FavoriteStore::at(&path).load().expect("v4 example loads");
    let local_examples = [
        (
            "favorite-daily-reports",
            "Daily reports",
            "{documents}/Reports/{yyyy}/{mm}/{dd}",
            NoIo,
        ),
        (
            "favorite-monthly-reports",
            "Monthly reports",
            "{documents}/Reports/{yyyy-mm}",
            NoIo,
        ),
        (
            "favorite-dated-downloads",
            "Dated downloads",
            "{downloads}/Snapshots/{yyyy-mm-dd}",
            NoIo,
        ),
        ("favorite-home", "Home projects", "{home}/Projects", NoIo),
        ("favorite-desktop", "Desktop inbox", "{desktop}/Inbox", NoIo),
        (
            "favorite-environment",
            "Build output",
            "{env:QUICKTHORN_EXAMPLE_BUILD_ROOT}/out/{yyyy-mm-dd}",
            NoIo,
        ),
        (
            "favorite-newest",
            "Newest release",
            "{home}/builds/{newest:release-*}",
            FileSystem,
        ),
        (
            "favorite-repo",
            "Repository docs",
            "{repo}/docs",
            FileSystem,
        ),
        (
            "favorite-braces",
            "Literal braces",
            "{home}/{{archive}}/{yyyy}",
            NoIo,
        ),
        (
            "favorite-native-literals",
            "Literal native syntax",
            "{home}/%PROJECTS%/$PROJECTS/${{PROJECTS}}/@proj/{yyyy}",
            NoIo,
        ),
    ];
    for (id, name, template, class) in local_examples {
        let record = snapshot.get_id(id).expect("documented local record");
        assert_eq!(record.name, name);
        let FavoritePlace::Folder(place) = &record.place else {
            panic!("{id} is a single-folder favorite");
        };
        assert_eq!(
            place.target,
            FavoriteTarget::Template {
                template: template.into()
            }
        );
        let parsed = snapshot
            .parsed_template(&place.target)
            .expect("loader cached validated syntax");
        assert_eq!(parsed.canonical_text(), template);
        assert_eq!(parsed.scope(), TemplateScope::Local);
        assert_eq!(parsed.class(), class);
        let literals: Vec<_> = parsed
            .segments()
            .iter()
            .flat_map(|segment| &segment.parts)
            .filter_map(|part| match &part.kind {
                TemplatePartKind::Literal(text) => Some(text.as_str()),
                TemplatePartKind::Token(_) => None,
            })
            .collect();
        if id == "favorite-braces" {
            assert_eq!(literals, ["{archive}"]);
        } else if id == "favorite-native-literals" {
            assert_eq!(
                literals,
                ["%PROJECTS%", "$PROJECTS", "${PROJECTS}", "@proj"]
            );
        }
    }

    let remote = snapshot
        .get_id("favorite-remote-date")
        .expect("documented remote record");
    assert_eq!(remote.name, "Remote daily logs");
    let target = FavoriteTarget::RemoteTemplate {
        connection_id: "server-a".into(),
        template: "var/log/app/{yyyy-mm-dd}".into(),
    };
    let FavoritePlace::Folder(place) = &remote.place else {
        panic!("remote date example is a single-folder favorite");
    };
    assert_eq!(place.target, target, "keep the saved connection identity");
    let parsed = snapshot
        .parsed_template(&target)
        .expect("remote syntax is cached without connecting");
    assert_eq!(parsed.canonical_text(), "var/log/app/{yyyy-mm-dd}");
    assert_eq!(parsed.scope(), TemplateScope::Remote);
    assert_eq!(parsed.class(), NoIo);
    assert_eq!(snapshot.entries().len(), local_examples.len() + 1);
    assert_eq!(std::fs::read_to_string(&path).expect("read back"), body);
    assert_eq!(
        std::fs::read_dir(dir.path()).expect("store files").count(),
        1,
        "loading v4 creates no migration backup or lock file"
    );
}
