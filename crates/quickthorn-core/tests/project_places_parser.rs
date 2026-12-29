//! Strict parser contract for project-places task 3.1.
//!
//! These tests call the public parser used by discovery and the explicit CLI check.

use std::process::Command;

use quickthorn_api::{
    ProjectPlacesDiagnostic, ProjectPlacesField, PROJECT_PLACES_MAX_DIAGNOSTICS,
    PROJECT_PLACES_MAX_DIAGNOSTIC_BYTES, PROJECT_PLACES_MAX_ENTRIES, PROJECT_PLACES_MAX_FILE_BYTES,
    PROJECT_PLACES_MAX_GROUPS, PROJECT_PLACES_MAX_GROUP_BYTES, PROJECT_PLACES_MAX_LABEL_BYTES,
    PROJECT_PLACES_MAX_SEGMENT_BYTES, PROJECT_PLACES_MAX_TARGET_BYTES,
    PROJECT_PLACES_MAX_TARGET_SEGMENTS, PROJECT_PLACES_VERSION,
};
use quickthorn_core::project_places::parse_places;

fn quoted(value: &str) -> String {
    toml::Value::String(value.to_owned()).to_string()
}

fn entry(label: &str, target: &str, group: Option<&str>) -> String {
    let mut text = format!(
        "\n[[place]]\nlabel = {}\ntarget = {}\n",
        quoted(label),
        quoted(target)
    );
    if let Some(group) = group {
        text.push_str(&format!("group = {}\n", quoted(group)));
    }
    text
}

fn document(label: &str, target: &str, group: Option<&str>) -> String {
    format!(
        "version = {PROJECT_PLACES_VERSION}\n{}",
        entry(label, target, group)
    )
}

fn unsafe_display_character(ch: char) -> bool {
    ch.is_control()
        || matches!(ch, '\u{061c}' | '\u{200e}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

#[allow(clippy::expect_used)] // Test helper must fail when invalid input is accepted.
fn invalid(bytes: &[u8]) -> Vec<ProjectPlacesDiagnostic> {
    let diagnostics = parse_places(bytes).expect_err("whole document must be refused");
    assert!(!diagnostics.is_empty(), "invalid input needs a reason");
    assert!(diagnostics.len() <= PROJECT_PLACES_MAX_DIAGNOSTICS);
    for diagnostic in &diagnostics {
        assert!(!diagnostic.message.is_empty());
        assert!(diagnostic.message.len() <= PROJECT_PLACES_MAX_DIAGNOSTIC_BYTES);
        assert!(
            !diagnostic.message.chars().any(unsafe_display_character),
            "diagnostic must be safe to render: {diagnostic:?}"
        );
        assert!(diagnostic.line.is_none_or(|line| line > 0));
    }
    diagnostics
}

fn invalid_field(text: &str, index: Option<u32>, field: ProjectPlacesField) {
    let diagnostics = invalid(text.as_bytes());
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic.index == index && diagnostic.field == field),
        "expected {index:?}/{field:?}, got {diagnostics:?}"
    );
}

#[test]
fn required_version_is_integer_one_and_empty_places_are_valid() {
    for text in [
        format!("version = {PROJECT_PLACES_VERSION}\n"),
        format!("version = {PROJECT_PLACES_VERSION}\nplace = []\n"),
    ] {
        let parsed = parse_places(text.as_bytes()).unwrap();
        assert_eq!(parsed.version, PROJECT_PLACES_VERSION);
        assert!(parsed.place.is_empty());
    }
    for text in [
        String::new(),
        "place = []".to_owned(),
        "version = 0".to_owned(),
        format!("version = {}", PROJECT_PLACES_VERSION + 1),
        "version = -1".to_owned(),
        "version = 1.0".to_owned(),
        "version = true".to_owned(),
        "version = '1'".to_owned(),
        "version = []".to_owned(),
        "version = {}".to_owned(),
    ] {
        invalid_field(&text, None, ProjectPlacesField::Version);
    }
}

#[test]
fn definitions_preserve_literal_values_order_and_optional_groups() {
    let definitions = [
        ("Same label", ".", None),
        ("Same label", "target/release", Some("Build")),
        (" Docs ", "Docs/未作成", Some(" Build ")),
        ("Decomposed", "e\u{301}", Some("build")),
        ("Composed", "é", Some("Build")),
    ];
    let mut text = format!("version = {PROJECT_PLACES_VERSION}\n");
    for (label, target, group) in definitions {
        text.push_str(&entry(label, target, group));
    }
    let parsed = parse_places(text.as_bytes()).unwrap();
    assert_eq!(parsed.place.len(), definitions.len());
    for (actual, (label, target, group)) in parsed.place.iter().zip(definitions) {
        assert_eq!(actual.label, label);
        assert_eq!(actual.target, target);
        assert_eq!(actual.group.as_deref(), group);
    }
}

#[test]
fn required_fields_and_hostile_field_types_name_the_field() {
    for (body, field) in [
        ("target = '.'", ProjectPlacesField::Label),
        ("label = 'Docs'", ProjectPlacesField::Target),
        ("label = 1\ntarget = '.'", ProjectPlacesField::Label),
        ("label = []\ntarget = '.'", ProjectPlacesField::Label),
        ("label = {}\ntarget = '.'", ProjectPlacesField::Label),
        ("label = 'Docs'\ntarget = false", ProjectPlacesField::Target),
        ("label = 'Docs'\ntarget = []", ProjectPlacesField::Target),
        ("label = 'Docs'\ntarget = {}", ProjectPlacesField::Target),
        (
            "label = 'Docs'\ntarget = '.'\ngroup = 1",
            ProjectPlacesField::Group,
        ),
        (
            "label = 'Docs'\ntarget = '.'\ngroup = []",
            ProjectPlacesField::Group,
        ),
        (
            "label = 'Docs'\ntarget = '.'\ngroup = {}",
            ProjectPlacesField::Group,
        ),
    ] {
        invalid_field(
            &format!("version = {PROJECT_PLACES_VERSION}\n[[place]]\n{body}\n"),
            Some(0),
            field,
        );
    }
    for value in ["1", "true", "{}", "['Docs']"] {
        invalid_field(
            &format!("version = {PROJECT_PLACES_VERSION}\nplace = {value}"),
            None,
            ProjectPlacesField::Place,
        );
    }
}

#[test]
fn unknown_keys_anywhere_include_command_and_other_non_navigation_fields() {
    for key in ["name", "command", "script", "shell", "url", "view", "keys"] {
        for text in [
            format!("version = {PROJECT_PLACES_VERSION}\n{key} = 'payload'\n"),
            format!("{}{key} = 'payload'\n", document("Docs", "docs", None)),
        ] {
            let diagnostics = invalid(text.as_bytes());
            assert!(
                diagnostics.iter().any(|item| item.message.contains(key)),
                "unknown key {key:?} must be named: {diagnostics:?}"
            );
        }
    }
    for suffix in [
        "extra = { command = 'payload' }\n",
        "[place.extra]\ncommand = 'payload'\n",
        "[place.target]\ncommand = 'payload'\n",
    ] {
        invalid(format!("{}{suffix}", document("Docs", "docs", None)).as_bytes());
    }
}

#[test]
fn label_and_group_byte_boundaries_include_multibyte_values() {
    for (field, limit) in [
        (ProjectPlacesField::Label, PROJECT_PLACES_MAX_LABEL_BYTES),
        (ProjectPlacesField::Group, PROJECT_PLACES_MAX_GROUP_BYTES),
    ] {
        for value in ["x".to_owned(), "x".repeat(limit), "é".repeat(limit / 2)] {
            let text = match field {
                ProjectPlacesField::Label => document(&value, ".", None),
                _ => document("Docs", ".", Some(&value)),
            };
            let parsed = parse_places(text.as_bytes()).unwrap();
            let actual = match field {
                ProjectPlacesField::Label => parsed.place[0].label.as_str(),
                _ => parsed.place[0].group.as_deref().unwrap(),
            };
            assert_eq!(actual, value);
        }
        for value in [
            String::new(),
            " ".to_owned(),
            "\u{2003}".to_owned(),
            "x".repeat(limit + 1),
            format!("{}x", "é".repeat(limit / 2)),
        ] {
            let text = match field {
                ProjectPlacesField::Label => document(&value, ".", None),
                _ => document("Docs", ".", Some(&value)),
            };
            invalid_field(&text, Some(0), field);
        }
    }
}

#[test]
fn every_control_and_bidi_formatting_character_is_refused_in_labels_and_groups() {
    let controls = (0..=0x9f)
        .filter_map(char::from_u32)
        .filter(|ch| ch.is_control());
    let bidi = [
        '\u{061c}', '\u{200e}', '\u{200f}', '\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}',
        '\u{202e}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    ];
    for ch in controls.chain(bidi) {
        let value = format!("before{ch}after");
        invalid_field(
            &document(&value, ".", None),
            Some(0),
            ProjectPlacesField::Label,
        );
        invalid_field(
            &document("Docs", ".", Some(&value)),
            Some(0),
            ProjectPlacesField::Group,
        );
    }
}

#[test]
fn entry_and_distinct_group_limits_reject_whole_documents_without_truncation() {
    let mut text = format!("version = {PROJECT_PLACES_VERSION}\n");
    for index in 0..PROJECT_PLACES_MAX_ENTRIES {
        text.push_str(&entry(
            "Same label",
            &format!("dir{index}"),
            Some("Same group"),
        ));
    }
    assert_eq!(
        parse_places(text.as_bytes()).unwrap().place.len(),
        PROJECT_PLACES_MAX_ENTRIES
    );
    text.push_str(&entry("Extra", "extra", None));
    invalid_field(&text, None, ProjectPlacesField::Place);

    let mut text = format!("version = {PROJECT_PLACES_VERSION}\n");
    for index in 0..PROJECT_PLACES_MAX_GROUPS {
        text.push_str(&entry(
            "Grouped",
            &format!("dir{index}"),
            Some(&format!("group{index}")),
        ));
    }
    text.push_str(&entry("Repeated group", "repeat", Some("group0")));
    assert_eq!(
        parse_places(text.as_bytes()).unwrap().place.len(),
        PROJECT_PLACES_MAX_GROUPS + 1
    );
    text.push_str(&entry("New exact group", "extra", Some("Group0")));
    invalid_field(
        &text,
        Some((PROJECT_PLACES_MAX_GROUPS + 1) as u32),
        ProjectPlacesField::Group,
    );
}

#[test]
fn duplicate_targets_are_invalid_while_case_and_unicode_spelling_stay_distinct() {
    let mut text = format!("version = {PROJECT_PLACES_VERSION}\n");
    for target in ["docs", "Docs", "é", "e\u{301}"] {
        text.push_str(&entry("Same label", target, None));
    }
    let parsed = parse_places(text.as_bytes()).unwrap();
    assert_eq!(parsed.place.len(), 4);
    text.push_str(&entry("Different label", "docs", None));
    invalid_field(
        &text,
        Some(parsed.place.len() as u32),
        ProjectPlacesField::Target,
    );
    invalid_field(
        &format!(
            "{}{}",
            document("Root", ".", None),
            entry("Root again", ".", None)
        ),
        Some(1),
        ProjectPlacesField::Target,
    );
}

#[test]
fn targets_reject_every_escape_expansion_and_nonportable_form() {
    for target in [
        "",
        "/etc",
        "C:\\Windows",
        "\\\\server\\share",
        "sftp://host/x",
        "~/Downloads",
        "@work",
        "$HOME/x",
        "%APPDATA%/x",
        "docs//child",
        "docs/",
        "./docs",
        "docs/.",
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
    ] {
        invalid_field(
            &document("Destination", target, None),
            Some(0),
            ProjectPlacesField::Target,
        );
    }
    for ch in (0..=0x9f)
        .filter_map(char::from_u32)
        .filter(|ch| ch.is_control())
    {
        invalid_field(
            &document("Destination", &format!("before{ch}after"), None),
            Some(0),
            ProjectPlacesField::Target,
        );
    }
    for target in [
        ".",
        "docs",
        "target/release",
        "a~b",
        "nested/@literal",
        "space name",
        "COM0",
        "COM10",
        "LPT0",
        "console",
        "é",
        "e\u{301}",
    ] {
        let parsed = parse_places(document("Destination", target, None).as_bytes()).unwrap();
        assert_eq!(parsed.place[0].target, target);
    }
}

#[test]
fn reserved_device_basenames_are_rejected_in_any_segment_and_case_with_extensions() {
    let mut names = vec![
        "CON".to_owned(),
        "PRN".to_owned(),
        "AUX".to_owned(),
        "NUL".to_owned(),
    ];
    for number in 1..=9 {
        names.push(format!("COM{number}"));
        names.push(format!("LPT{number}"));
    }
    for name in names {
        for name in [name.clone(), name.to_ascii_lowercase()] {
            for target in [
                name.clone(),
                format!("{name}.txt"),
                format!("docs/{name}.tar.gz/child"),
            ] {
                invalid_field(
                    &document("Device", &target, None),
                    Some(0),
                    ProjectPlacesField::Target,
                );
            }
        }
    }
}

#[test]
fn target_total_segment_and_segment_byte_limits_are_exact_and_multibyte() {
    let max_segment = "x".repeat(PROJECT_PLACES_MAX_SEGMENT_BYTES);
    let unicode_segment = format!("{}x", "é".repeat(PROJECT_PLACES_MAX_SEGMENT_BYTES / 2));
    assert_eq!(unicode_segment.len(), PROJECT_PLACES_MAX_SEGMENT_BYTES);
    for target in [
        max_segment.clone(),
        unicode_segment.clone(),
        vec!["x"; PROJECT_PLACES_MAX_TARGET_SEGMENTS].join("/"),
    ] {
        assert_eq!(
            parse_places(document("Boundary", &target, None).as_bytes())
                .unwrap()
                .place[0]
                .target,
            target
        );
    }
    let max_target = [
        unicode_segment,
        max_segment.clone(),
        max_segment.clone(),
        "y".repeat(PROJECT_PLACES_MAX_SEGMENT_BYTES - 1),
        "z".to_owned(),
    ]
    .join("/");
    assert_eq!(max_target.len(), PROJECT_PLACES_MAX_TARGET_BYTES);
    assert_eq!(
        parse_places(document("Boundary", &max_target, None).as_bytes())
            .unwrap()
            .place[0]
            .target,
        max_target
    );
    for target in [
        format!("{max_segment}x"),
        "é".repeat(PROJECT_PLACES_MAX_SEGMENT_BYTES / 2 + 1),
        vec!["x"; PROJECT_PLACES_MAX_TARGET_SEGMENTS + 1].join("/"),
        format!("{max_target}x"),
    ] {
        invalid_field(
            &document("Boundary", &target, None),
            Some(0),
            ProjectPlacesField::Target,
        );
    }
}

#[test]
fn file_byte_limit_is_checked_before_parsing_and_invalid_utf8_is_bounded() {
    let mut text = format!("version = {PROJECT_PLACES_VERSION}\n#");
    text.push_str(&"x".repeat(PROJECT_PLACES_MAX_FILE_BYTES - text.len()));
    assert_eq!(text.len(), PROJECT_PLACES_MAX_FILE_BYTES);
    assert!(parse_places(text.as_bytes()).unwrap().place.is_empty());
    let mut bytes = text.into_bytes();
    bytes.push(0xff);
    let diagnostics = invalid(&bytes);
    let limit = PROJECT_PLACES_MAX_FILE_BYTES.to_string();
    assert!(diagnostics
        .iter()
        .any(|item| item.field == ProjectPlacesField::File && item.message.contains(&limit)));
    invalid(&[0xff]);
    invalid(b"version = 1\n# \xf0\x28\x8c\x28");
}

#[test]
fn semantic_diagnostics_identify_entry_field_and_known_source_line() {
    let text = "version = 1\n[[place]]\nlabel = 'Good'\ntarget = 'docs'\n[[place]]\nlabel = 'Bad'\ntarget = '../escape'\n";
    let target_line = text
        .lines()
        .position(|line| line == "target = '../escape'")
        .unwrap()
        + 1;
    let diagnostics = invalid(text.as_bytes());
    assert!(diagnostics.iter().any(|item| item.index == Some(1)
        && item.field == ProjectPlacesField::Target
        && item.line == Some(target_line as u32)));
    assert!(diagnostics.iter().any(|item| item.message.contains("..")));
}

#[test]
fn many_invalid_entries_return_bounded_diagnostics_and_never_partial_success() {
    let mut text = document("Valid entry", "docs", None);
    for index in 0..PROJECT_PLACES_MAX_DIAGNOSTICS + 1 {
        text.push_str(&entry("", &format!("bad{index}/.."), Some("")));
    }
    let diagnostics = invalid(text.as_bytes());
    assert_eq!(diagnostics.len(), PROJECT_PLACES_MAX_DIAGNOSTICS);
    assert!(diagnostics
        .iter()
        .all(|item| item.index.is_some_and(|index| index > 0)));
}

#[test]
fn diagnostic_safety_escapes_short_unknown_keys_and_truncates_multibyte_keys() {
    for key in [
        "payload\u{1b}[31m\u{202e}".to_owned(),
        format!(
            "\u{1b}\u{202e}{}",
            "é".repeat(PROJECT_PLACES_MAX_DIAGNOSTIC_BYTES)
        ),
    ] {
        let text = format!("version = 1\n{} = 0\n", quoted(&key));
        let diagnostics = invalid(text.as_bytes());
        let diagnostic = &diagnostics[0];
        assert_eq!(diagnostic.field, ProjectPlacesField::File);
        assert_eq!(diagnostic.index, None);
        assert_eq!(diagnostic.line, Some(2));
        assert!(diagnostic.message.contains("\\u{1b}"));
        assert!(diagnostic.message.contains("\\u{202e}"));
    }
}

#[test]
fn deep_values_on_both_sides_of_toml_nesting_limit_are_ordinary_errors() {
    for depth in [1, 8, 64, 79, 80, 81, 512, 10_000] {
        let value = format!("{}0{}", "[".repeat(depth), "]".repeat(depth));
        invalid(format!("version = 1\nplace = {value}\n").as_bytes());
    }
    for depth in [1, 8, 64, 79, 80, 81, 512] {
        let value = format!("{}0{}", "{ a = ".repeat(depth), " }".repeat(depth));
        invalid(format!("version = 1\nplace = {value}\n").as_bytes());
        invalid(format!("version = 1\n{} = 0\n", vec!["x"; depth].join(".")).as_bytes());
    }
}

#[test]
fn datetime_field_types_and_duplicate_toml_keys_are_rejected_safely() {
    invalid_field("version = 2026-11-07", None, ProjectPlacesField::Version);
    for (key, field) in [
        ("label", ProjectPlacesField::Label),
        ("target", ProjectPlacesField::Target),
        ("group", ProjectPlacesField::Group),
    ] {
        let mut text = "version = 1\n[[place]]\n".to_owned();
        if key != "label" {
            text.push_str("label = 'Docs'\n");
        }
        if key != "target" {
            text.push_str("target = '.'\n");
        }
        text.push_str(&format!("{key} = 2026-11-07T10:11:12Z\n"));
        invalid_field(&text, Some(0), field);
    }
    for text in [
        "version = 1\nversion = 1\n".to_owned(),
        format!("{}target = 'other'\n", document("Docs", "docs", None)),
    ] {
        invalid(text.as_bytes());
    }
}

#[test]
fn malformed_hostile_and_huge_inputs_return_safe_bounded_errors() {
    let depth = PROJECT_PLACES_MAX_TARGET_SEGMENTS * 16;
    for value in [
        format!("{}0{}", "[".repeat(depth), "]".repeat(depth)),
        format!("{}0{}", "{ a = ".repeat(depth), " }".repeat(depth)),
    ] {
        invalid(format!("version = 1\nplace = {value}\n").as_bytes());
    }
    invalid(format!("version = 1\n{} = 0\n", vec!["x"; depth].join(".")).as_bytes());
    invalid(document(&"é".repeat(PROJECT_PLACES_MAX_LABEL_BYTES * 100), ".", None).as_bytes());
    for text in [
        "version = [\u{1b}[31m\u{202e}".to_owned(),
        format!(
            "version = 1\n{} = [\n",
            quoted(&format!("{}\u{1b}\u{202e}", "é".repeat(10_000)))
        ),
        format!(
            "version = 1\n{} = 0\n",
            quoted(&format!("{}\u{1b}\u{202e}", "é".repeat(10_000)))
        ),
        "version = 1\n[[place]]\nlabel = 'safe'\ntarget = 'docs'\ncommand = '\u{1b}[31m\u{202e}'"
            .to_owned(),
    ] {
        invalid(text.as_bytes());
    }
}

/// `toml_edit` 0.22.27 `RecursionCheck::LIMIT`. Inline containers and dotted-key
/// length use separate counters; neither one is the expanded tree depth.
const TOML_AXIS_LIMIT: usize = 80;

fn nesting_class(text: &str) -> &'static str {
    assert!(
        text.len() <= PROJECT_PLACES_MAX_FILE_BYTES,
        "fixture must reach the parser's nesting check"
    );
    match parse_places(text.as_bytes()) {
        // A bound applied before the TOML parser has no syntax span. A later
        // parser or type error keeps the source line and does not count.
        Err(items)
            if items.iter().any(|item| {
                item.field == ProjectPlacesField::File
                    && item.line.is_none()
                    && item.message.contains("nesting limit")
            }) =>
        {
            "nesting"
        }
        Err(_) => "other",
        Ok(_) => "accepted",
    }
}

fn separate_axes_stay_legal(levels: usize, components: usize) -> String {
    assert!(levels < TOML_AXIS_LIMIT && components < TOML_AXIS_LIMIT);
    assert!(levels.saturating_mul(components) >= TOML_AXIS_LIMIT);
    let key = vec!["x"; components].join(".");
    let prefix = format!("{{ {key} = ");
    format!(
        "version = 1\nplace = {}0{}\n",
        prefix.repeat(levels),
        " }".repeat(levels)
    )
}

#[test]
fn combined_dotted_keys_and_inline_nesting_are_rejected_before_recursive_parse() {
    let parsed =
        parse_places(b"version = 1\n[[place]]\nlabel = \"a{b[c.d]}\"\ntarget = \"docs\"\n")
            .expect("quoted braces and dots stay inside the string");
    assert_eq!(parsed.place.len(), 1);

    let shallow = format!("{}0{}", "{ a = ".repeat(40), " }".repeat(40));
    let diagnostics = invalid(format!("version = 1\nplace = {shallow}\n").as_bytes());
    assert!(diagnostics
        .iter()
        .all(|item| !item.message.contains("nesting limit")));

    if std::env::var_os("QUICKTHORN_PLACES_NESTING_CHILD").is_some() {
        use std::io::Write;
        let mut out = std::io::stdout();
        writeln!(
            out,
            "composition={}",
            nesting_class(&separate_axes_stay_legal(
                TOML_AXIS_LIMIT - 1,
                TOML_AXIS_LIMIT - 1
            ))
        )
        .expect("report composition");
        writeln!(
            out,
            "wide={}",
            nesting_class(&separate_axes_stay_legal(40, 40))
        )
        .expect("report wide composition");
        out.flush().expect("flush isolated parser report");
        std::process::exit(0);
    }

    let output = Command::new(std::env::current_exe().expect("test executable"))
        .args([
            "--exact",
            "project_places_parser::combined_dotted_keys_and_inline_nesting_are_rejected_before_recursive_parse",
            "--test-threads=1",
        ])
        .env("QUICKTHORN_PLACES_NESTING_CHILD", "1")
        .output()
        .expect("spawn isolated parser process");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "isolated parser exited {:?}\nstdout:\n{stdout}\nstderr:\n{stderr}",
        output.status.code()
    );
    assert!(stdout.contains("composition=nesting"), "{stdout}");
    assert!(stdout.contains("wide=nesting"), "{stdout}");
}
