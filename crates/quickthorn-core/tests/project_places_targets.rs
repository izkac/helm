use proptest::prelude::*;
use quickthorn_api::{
    PROJECT_PLACES_MAX_SEGMENT_BYTES, PROJECT_PLACES_MAX_TARGET_BYTES,
    PROJECT_PLACES_MAX_TARGET_SEGMENTS,
};
use quickthorn_core::project_places::append_target;
use quickthorn_vfs::{VPath, VfsName};

fn root() -> VPath {
    VPath::from_segments(vec![
        VfsName::from("C"),
        VfsName::from("Work"),
        VfsName::from("Project"),
    ])
}

fn assert_appended(root: &VPath, target: &str, expected: &[&str]) {
    let mut segments = root.segments().to_vec();
    segments.extend(expected.iter().map(|segment| VfsName::from(*segment)));
    assert_eq!(
        append_target(root, target),
        Ok(VPath::from_segments(segments)),
        "literal target {target:?}"
    );
}

#[test]
fn untrusted_targets_reject_escape_expansion_and_nonportable_forms() {
    for target in [
        "",
        "/",
        "/etc",
        "//server/share",
        "C:/Windows",
        "C:\\Windows",
        "\\\\server\\share",
        "\\\\?\\C:\\Windows",
        "sftp://host/x",
        "file:///etc",
        "~/Downloads",
        "@work",
        "$HOME/x",
        "%APPDATA%/x",
        "~",
        "@",
        "$",
        "%",
        "docs//child",
        "docs/",
        "./docs",
        "docs/.",
        "..",
        "../secrets",
        "docs/../../etc",
        "docs/../child",
        "docs\\child",
        "docs:stream",
        "docs/<name",
        "docs/>name",
        "docs/\"name",
        "docs/|name",
        "docs/?name",
        "docs/*name",
        "logs.",
        "docs/logs.",
        "logs ",
        "docs/logs ",
        "docs/ /child",
    ] {
        assert!(append_target(&root(), target).is_err(), "{target:?}");
    }
}

#[test]
fn every_control_character_is_rejected_in_every_target_position() {
    for ch in (0..=0x9f)
        .filter_map(char::from_u32)
        .filter(|ch| ch.is_control())
    {
        for target in [
            format!("{ch}docs"),
            format!("docs/{ch}child"),
            format!("docs/ch{ch}ild"),
            format!("docs/child{ch}"),
        ] {
            assert!(append_target(&root(), &target).is_err(), "{target:?}");
        }
    }
}

#[test]
fn reserved_device_basenames_are_rejected_with_case_and_extensions() {
    let names = ["CON", "PRN", "AUX", "NUL"]
        .into_iter()
        .map(str::to_owned)
        .chain((1..=9).flat_map(|number| [format!("COM{number}"), format!("LPT{number}")]));
    for name in names {
        let mixed = format!("{}{}", &name[..1], name[1..].to_ascii_lowercase());
        for spelling in [name.clone(), name.to_ascii_lowercase(), mixed] {
            for extension in ["", ".txt", ".tar.gz"] {
                for target in [
                    format!("{spelling}{extension}"),
                    format!("docs/{spelling}{extension}/child"),
                ] {
                    assert!(append_target(&root(), &target).is_err(), "{target:?}");
                }
            }
        }
    }
}

#[test]
fn literal_counterparts_are_accepted_without_expansion_or_extra_restrictions() {
    for target in [
        "docs",
        "target/release",
        "DoCs/ReLease",
        ".config/..name",
        "two..dots/child",
        "CONsole/nulled/AUXiliary/PRNter",
        "COM0/COM10/LPT0/LPT10",
        "COM1x/LPT9x/CONx.txt",
        " con/aux .txt",
        "docs/~cache/@work/$HOME/%TEMP%",
        "prefix~@$%/child",
        "with space/ leading space",
        "docs/\u{202e}literal",
        "docs/a\u{ff0f}b",
        "caf\u{e9}/e\u{301}/\u{1f4c1}",
    ] {
        assert_appended(&root(), target, &target.split('/').collect::<Vec<_>>());
    }
}

#[test]
fn whole_dot_is_exactly_the_original_root() {
    for root in [VPath::root(), root()] {
        assert_eq!(append_target(&root, ".").unwrap(), root);
    }
}

#[test]
fn case_and_unicode_spelling_are_preserved_as_distinct_native_segments() {
    assert_appended(&root(), "DoCs/ReLease", &["DoCs", "ReLease"]);
    let composed = append_target(&root(), "\u{e9}").unwrap();
    let decomposed = append_target(&root(), "e\u{301}").unwrap();
    assert_ne!(composed, decomposed);
    assert_ne!(
        append_target(&root(), "Docs").unwrap(),
        append_target(&root(), "docs").unwrap()
    );
}

#[test]
fn segment_byte_limits_are_exact_for_ascii_and_multibyte_names() {
    for segment in [
        "x".repeat(PROJECT_PLACES_MAX_SEGMENT_BYTES),
        format!("{}x", "\u{e9}".repeat(PROJECT_PLACES_MAX_SEGMENT_BYTES / 2)),
        "\u{754c}".repeat(PROJECT_PLACES_MAX_SEGMENT_BYTES / 3),
    ] {
        assert_eq!(segment.len(), PROJECT_PLACES_MAX_SEGMENT_BYTES);
        assert_appended(&root(), &segment, &[&segment]);
        let too_long = format!("{segment}x");
        assert!(append_target(&root(), &too_long).is_err());
        assert!(append_target(&root(), &format!("docs/{too_long}")).is_err());
    }
}

#[test]
fn target_byte_and_segment_count_limits_are_independent_and_exact() {
    let segments = vec!["a"; PROJECT_PLACES_MAX_TARGET_SEGMENTS];
    assert_appended(&root(), &segments.join("/"), &segments);
    assert!(append_target(&root(), &format!("{}/a", segments.join("/"))).is_err());

    for full_segment in [
        "x".repeat(PROJECT_PLACES_MAX_SEGMENT_BYTES),
        format!("{}x", "\u{e9}".repeat(PROJECT_PLACES_MAX_SEGMENT_BYTES / 2)),
    ] {
        let short_segment = &full_segment[..full_segment.len() - 1];
        let segments = [
            full_segment.as_str(),
            full_segment.as_str(),
            full_segment.as_str(),
            short_segment,
            "x",
        ];
        let target = segments.join("/");
        assert_eq!(target.len(), PROJECT_PLACES_MAX_TARGET_BYTES);
        assert_appended(&root(), &target, &segments);
        assert!(append_target(&root(), &format!("{target}x")).is_err());
    }
}

#[test]
fn missing_target_is_lexically_valid_without_any_provider() {
    let root = VPath::from_segments(vec![VfsName::from("nonexistent-project")]);
    assert_appended(
        &root,
        "not-built-yet/release",
        &["not-built-yet", "release"],
    );
}

#[cfg(windows)]
#[test]
fn windows_unpaired_utf16_root_is_preserved_without_display_reparsing() {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};

    let units = [b'P' as u16, 0xd800, b'R' as u16];
    let root = VPath::from_segments(vec![
        VfsName::from("C"),
        VfsName::from(OsString::from_wide(&units)),
    ]);
    assert_ne!(VPath::parse(&root.display()).unwrap(), root);
    assert_eq!(append_target(&root, ".").unwrap(), root);
    let appended = append_target(&root, "DoCs/Release").unwrap();
    assert_eq!(
        &appended.segments()[..root.segments().len()],
        root.segments()
    );
    assert_eq!(
        appended.segments()[1]
            .as_os_str()
            .encode_wide()
            .collect::<Vec<_>>(),
        units
    );
    assert_appended(&root, "DoCs/Release", &["DoCs", "Release"]);
}

#[cfg(unix)]
#[test]
fn unix_non_utf8_root_is_preserved_without_display_reparsing() {
    use std::ffi::OsString;
    use std::os::unix::ffi::{OsStrExt, OsStringExt};

    let bytes = [b'P', 0xff, b'R'];
    let root = VPath::from_segments(vec![VfsName::from(OsString::from_vec(bytes.to_vec()))]);
    assert_ne!(VPath::parse(&root.display()).unwrap(), root);
    assert_eq!(append_target(&root, ".").unwrap(), root);
    let appended = append_target(&root, "DoCs/Release").unwrap();
    assert_eq!(
        &appended.segments()[..root.segments().len()],
        root.segments()
    );
    assert_eq!(appended.segments()[0].as_os_str().as_bytes(), bytes);
    assert_appended(&root, "DoCs/Release", &["DoCs", "Release"]);
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 256, ..ProptestConfig::default() })]

    #[test]
    fn arbitrary_accepted_input_keeps_the_exact_root_and_adds_only_literal_segments(
        target in prop_oneof![
            any::<String>(),
            prop::collection::vec(any::<char>(), 0..1100)
                .prop_map(|chars| chars.into_iter().collect::<String>()),
        ]
    ) {
        let root = root();
        if let Ok(appended) = append_target(&root, &target) {
            prop_assert_eq!(&appended.segments()[..root.segments().len()], root.segments());
            let added = &appended.segments()[root.segments().len()..];
            if target == "." {
                prop_assert!(added.is_empty());
            } else {
                prop_assert!(target.len() <= PROJECT_PLACES_MAX_TARGET_BYTES);
                prop_assert!(!target.starts_with(['/', '~', '@', '$', '%']));
                prop_assert!((1..=PROJECT_PLACES_MAX_TARGET_SEGMENTS).contains(&added.len()));
                let expected: Vec<_> = target.split('/').map(VfsName::from).collect();
                prop_assert_eq!(added, expected.as_slice());
                for name in added {
                    let segment = name.as_os_str().to_str().unwrap();
                    prop_assert!((1..=PROJECT_PLACES_MAX_SEGMENT_BYTES).contains(&segment.len()));
                    prop_assert!(!matches!(segment, "." | ".."));
                    prop_assert!(!segment.ends_with([' ', '.']));
                    prop_assert!(!segment.chars().any(|ch| ch.is_control()
                        || "\\:<>\"|?*".contains(ch)));
                    let basename = segment.split('.').next().unwrap().to_ascii_uppercase();
                    prop_assert!(!["CON", "PRN", "AUX", "NUL"].contains(&basename.as_str()));
                    for number in 1..=9 {
                        prop_assert_ne!(&basename, &format!("COM{number}"));
                        prop_assert_ne!(&basename, &format!("LPT{number}"));
                    }
                }
            }
        }
    }

    #[test]
    fn generated_accepted_paths_append_every_segment_without_vacuous_success(
        segments in prop::collection::vec("seg-[A-Za-z0-9 _.-]{0,24}[A-Za-z0-9_-]", 1..=32)
    ) {
        let target = segments.join("/");
        let root = root();
        let appended = append_target(&root, &target).unwrap();
        let mut expected = root.segments().to_vec();
        expected.extend(segments.into_iter().map(VfsName::from));
        prop_assert_eq!(appended.segments(), expected.as_slice());
    }
}
