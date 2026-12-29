use proptest::prelude::*;
use quickthorn_api::{DynamicTargetClass, DynamicTargetError, TemplateProblem};
use quickthorn_core::{parse_dynamic_template, TemplatePartKind, TemplateScope, TemplateToken};

#[allow(clippy::expect_used)] // Shared assertion helper, outside a #[test] body.
fn problem(text: &str, scope: TemplateScope, expected: TemplateProblem, offset: usize) {
    let error = parse_dynamic_template(text, scope).expect_err(text);
    assert!(
        matches!(error, DynamicTargetError::InvalidTemplate {
        problem, offset: actual, record_id: None, ..
    } if problem == expected && actual as usize == offset),
        "{text:?}: {error:?}"
    );
}

#[test]
fn every_token_and_escaped_literal_retains_canonical_text_and_offsets() {
    for base in ["home", "desktop", "documents", "downloads", "repo"] {
        let text = format!("{{{base}}}/{{{{archive}}}}/{{yyyy}}-{{mm}}-{{dd}}/{{yyyy-mm}}/{{yyyy-mm-dd}}/{{env:BUILD_ROOT}}/{{newest:release-*}}");
        let parsed = parse_dynamic_template(&text, TemplateScope::Local).expect(&text);
        assert_eq!(parsed.canonical_text(), text);
        assert_eq!(parsed.class(), DynamicTargetClass::FileSystem);
        let parts = parsed.segments();
        assert!(
            matches!(&parts[1].parts[0].kind, TemplatePartKind::Literal(value) if value == "{archive}")
        );
        for part in parts.iter().flat_map(|segment| &segment.parts) {
            if let TemplatePartKind::Token(token) = &part.kind {
                assert_eq!(text.as_bytes()[part.offset as usize], b'{');
                assert!(!token.canonical_name().is_empty());
            }
        }
    }
    assert_eq!(
        parse_dynamic_template("{env:WORK}/a{yyyy}z", TemplateScope::Local)
            .unwrap()
            .class(),
        DynamicTargetClass::NoIo
    );
    assert!(matches!(
        parse_dynamic_template("{repo}", TemplateScope::Local)
            .unwrap()
            .segments()[0]
            .parts[0]
            .kind,
        TemplatePartKind::Token(TemplateToken::Repo)
    ));
}

#[test]
fn grammar_errors_are_typed_with_utf8_byte_offsets_and_case_suggestions() {
    for (text, expected, offset) in [
        (
            "{home}/é/{week}",
            TemplateProblem::UnknownToken,
            "{home}/é/".len(),
        ),
        ("{home}/{}", TemplateProblem::EmptyToken, "{home}/".len()),
        (
            "{home}/{yyyy",
            TemplateProblem::UnclosedToken,
            "{home}/".len(),
        ),
        (
            "{home}/x}",
            TemplateProblem::UnescapedBrace,
            "{home}/x".len(),
        ),
        (
            "{home}/x{",
            TemplateProblem::UnclosedToken,
            "{home}/x".len(),
        ),
    ] {
        problem(text, TemplateScope::Local, expected, offset);
    }
    for (token, suggestion) in [
        ("YYYY", "yyyy"),
        ("MM", "mm"),
        ("Home", "home"),
        ("ENV:Name", "env:Name"),
        ("NEWEST:*", "newest:*"),
    ] {
        let text = format!("{home}/{{{token}}}", home = "{home}");
        let error = parse_dynamic_template(&text, TemplateScope::Local).unwrap_err();
        assert!(
            matches!(error, DynamicTargetError::InvalidTemplate { problem: TemplateProblem::WrongCase, token: Some(actual), suggestion: Some(actual_suggestion), .. } if actual == token && actual_suggestion == format!("{{{suggestion}}}"))
        );
    }
}

#[test]
fn base_and_newest_tokens_obey_whole_segment_and_single_use_rules() {
    for (text, expected, offset) in [
        ("/x/{documents}", TemplateProblem::MisplacedToken, 3),
        ("x{home}", TemplateProblem::MisplacedToken, 1),
        ("{home}x", TemplateProblem::MisplacedToken, 0),
        ("{home}/{documents}", TemplateProblem::RepeatedBase, 7),
        ("{home}/{newest:*}/x", TemplateProblem::MisplacedToken, 7),
        ("{home}/x{newest:*}", TemplateProblem::MisplacedToken, 8),
        ("{home}/{newest:*}x", TemplateProblem::MisplacedToken, 7),
        (
            "{home}/{newest:*}/{newest:*}",
            TemplateProblem::RepeatedNewest,
            18,
        ),
    ] {
        problem(text, TemplateScope::Local, expected, offset);
    }
}

#[test]
fn relative_and_literal_traversal_are_rejected_but_alias_and_native_marks_are_inert() {
    for text in [
        "",
        "relative/{yyyy}",
        "@alias/{yyyy}",
        "prefix{env:WORK}/x",
        "{yyyy}/x",
    ] {
        problem(
            text,
            TemplateScope::Local,
            TemplateProblem::RelativeTemplate,
            0,
        );
    }
    for segment in [".", ".."] {
        let text = format!("{{home}}/{segment}/x");
        problem(
            &text,
            TemplateScope::Local,
            TemplateProblem::Traversal,
            "{home}/".len(),
        );
    }
    let text = "/srv/@alias/$data/%DATA%/{{GUID}}/{yyyy}";
    assert_eq!(
        parse_dynamic_template(text, TemplateScope::Local)
            .unwrap()
            .canonical_text(),
        text
    );
}

#[test]
fn utf8_byte_and_token_bounds_accept_the_boundary_and_reject_one_more() {
    let prefix = "{home}/";
    let text = format!("{prefix}{}", "é".repeat((4096 - prefix.len()) / "é".len()));
    assert!(parse_dynamic_template(&text, TemplateScope::Local).is_ok());
    let exact = format!("{text}x");
    assert_eq!(exact.len(), 4096);
    assert!(parse_dynamic_template(&exact, TemplateScope::Local).is_ok());
    problem(
        &format!("{exact}x"),
        TemplateScope::Local,
        TemplateProblem::LimitExceeded,
        4096,
    );
    let tokens = format!("{{home}}/{}", "{yyyy}".repeat(31));
    assert!(parse_dynamic_template(&tokens, TemplateScope::Local).is_ok());
    problem(
        &format!("{tokens}{{mm}}"),
        TemplateScope::Local,
        TemplateProblem::LimitExceeded,
        tokens.len(),
    );
}

#[test]
fn environment_name_and_newest_pattern_bounds_and_forbidden_characters_are_checked() {
    for (prefix, suffix, length, invalid) in [
        ("{env:", "}/x", 128, TemplateProblem::InvalidName),
        ("{home}/{newest:", "}", 255, TemplateProblem::InvalidPattern),
    ] {
        assert!(parse_dynamic_template(
            &format!("{prefix}{}{suffix}", "x".repeat(length)),
            TemplateScope::Local
        )
        .is_ok());
        let offset = prefix.rfind('{').unwrap();
        problem(
            &format!("{prefix}{}{suffix}", "x".repeat(length + 1)),
            TemplateScope::Local,
            TemplateProblem::LimitExceeded,
            offset,
        );
        problem(
            &format!("{prefix}{suffix}"),
            TemplateScope::Local,
            invalid,
            offset,
        );
        for bad in ["a/b", "a\\b", "a{b"] {
            problem(
                &format!("{prefix}{bad}{suffix}"),
                TemplateScope::Local,
                invalid,
                offset,
            );
        }
    }
    for name in ["a=b", "a\nb", "a\0b"] {
        problem(
            &format!("{{env:{name}}}"),
            TemplateScope::Local,
            TemplateProblem::InvalidName,
            0,
        );
    }
    let utf8 = "é".repeat(64);
    assert!(parse_dynamic_template(&format!("{{env:{utf8}}}"), TemplateScope::Local).is_ok());
    problem(
        &format!("{{env:{utf8}x}}"),
        TemplateScope::Local,
        TemplateProblem::LimitExceeded,
        0,
    );
}

#[test]
fn remote_templates_are_provider_relative_date_only_and_have_no_empty_components() {
    for text in ["", "var/log/{yyyy-mm-dd}", "{{archive}}/{mm}"] {
        assert_eq!(
            parse_dynamic_template(text, TemplateScope::Remote)
                .unwrap()
                .canonical_text(),
            text
        );
    }
    for text in [
        "/logs/{yyyy}",
        "logs/",
        "logs//x",
        "a\\b",
        "C:/x",
        "sftp://host/x",
        "//server/share",
    ] {
        assert!(
            matches!(
                parse_dynamic_template(text, TemplateScope::Remote),
                Err(DynamicTargetError::InvalidTemplate {
                    problem: TemplateProblem::InvalidRemotePath,
                    ..
                })
            ),
            "{text}"
        );
    }
    for token in [
        "home",
        "desktop",
        "documents",
        "downloads",
        "repo",
        "env:WORK",
        "newest:*",
    ] {
        let text = format!("logs/{{{token}}}");
        assert!(
            matches!(parse_dynamic_template(&text, TemplateScope::Remote), Err(DynamicTargetError::LocalOnlyToken { record_id: None, token: actual, offset: 5 }) if actual == token)
        );
    }
    problem(
        "logs/../{yyyy}",
        TemplateScope::Remote,
        TemplateProblem::Traversal,
        5,
    );
}

#[cfg(windows)]
#[test]
fn windows_accepts_drive_roots_and_preserves_native_separators() {
    for text in [
        r"C:\Reports\{yyyy}",
        r"{home}\Reports\{yyyy}",
        "C:/Reports/{yyyy}",
    ] {
        assert_eq!(
            parse_dynamic_template(text, TemplateScope::Local)
                .unwrap()
                .canonical_text(),
            text
        );
    }
    for text in [r"C:Reports\{yyyy}", r"\Reports\{yyyy}"] {
        problem(
            text,
            TemplateScope::Local,
            TemplateProblem::RelativeTemplate,
            0,
        );
    }
    problem(
        r"{home}\..\x",
        TemplateScope::Local,
        TemplateProblem::Traversal,
        7,
    );
}

#[cfg(unix)]
#[test]
fn posix_requires_a_posix_root_and_keeps_backslash_in_literal_names() {
    problem(
        r"C:\Reports\{yyyy}",
        TemplateScope::Local,
        TemplateProblem::RelativeTemplate,
        0,
    );
    assert_eq!(
        parse_dynamic_template(r"/srv/a\b/{yyyy}", TemplateScope::Local)
            .unwrap()
            .segments()
            .len(),
        3
    );
}

proptest! {
    #[test]
    fn valid_templates_round_trip_without_changing_canonical_text(
        base in prop::sample::select(vec!["home", "desktop", "documents", "downloads", "repo"]),
        segments in prop::collection::vec("[a-zA-Z0-9_-]{1,20}", 0..12),
        date in prop::sample::select(vec!["yyyy", "mm", "dd", "yyyy-mm", "yyyy-mm-dd"]),
    ) {
        let mut text = format!("{{{base}}}");
        for segment in segments { text.push_str(&format!("/{segment}{{{{braces}}}}")); }
        text.push_str(&format!("/{{{date}}}"));
        let parsed = parse_dynamic_template(&text, TemplateScope::Local).expect("valid generated template");
        let reparsed = parse_dynamic_template(parsed.canonical_text(), TemplateScope::Local).expect("valid canonical template");
        prop_assert_eq!(&parsed, &reparsed);
        prop_assert_eq!(text, reparsed.canonical_text());
    }
}
