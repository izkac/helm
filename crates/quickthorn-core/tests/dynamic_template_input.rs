use std::ffi::OsString;
use std::sync::Mutex;

use quickthorn_api::{
    DynamicDraftWarning, DynamicTargetError, NativeVariablePolicy, TemplateProblem,
};
use quickthorn_core::{prepare_dynamic_template_input, EnvLookup, TemplateScope};

#[derive(Default)]
struct Environment {
    defined: Vec<(String, OsString)>,
    calls: Mutex<Vec<String>>,
}

impl EnvLookup for Environment {
    #[allow(clippy::unwrap_used)] // Test fixture; a poisoned call log fails the test.
    fn var_os(&self, name: &str) -> Option<OsString> {
        self.calls.lock().unwrap().push(name.into());
        self.defined
            .iter()
            .find(|(key, _)| quickthorn_platform::environment::names_equal(key, name))
            .map(|(_, value)| value.clone())
    }
}

#[test]
fn undefined_warning_is_name_only_deduplicated_and_does_not_prevent_valid_input() {
    let env = Environment {
        defined: vec![("EMPTY".into(), OsString::new())],
        ..Environment::default()
    };
    let input = "{env:MISSING}/x/{env:MISSING}/{env:EMPTY}";
    let prepared = prepare_dynamic_template_input(
        input,
        TemplateScope::Local,
        NativeVariablePolicy::default(),
        &env,
    )
    .unwrap();
    assert_eq!(prepared.template.canonical_text(), input);
    assert_eq!(
        prepared.warnings,
        vec![DynamicDraftWarning::UndefinedVariable {
            name: "MISSING".into()
        }]
    );
    assert_eq!(*env.calls.lock().unwrap(), vec!["MISSING", "EMPTY"]);
    assert_eq!(
        serde_json::to_value(&prepared.warnings).unwrap(),
        serde_json::json!([{"kind":"undefined_variable", "name":"MISSING"}])
    );
}

#[test]
fn explicit_literal_choice_keeps_native_text_without_environment_lookup() {
    let env = Environment::default();
    for input in ["/srv/$data/{yyyy}", "/srv/%data%/{yyyy}"] {
        let prepared = prepare_dynamic_template_input(
            input,
            TemplateScope::Local,
            NativeVariablePolicy::Literal,
            &env,
        )
        .unwrap();
        assert_eq!(prepared.template.canonical_text(), input);
        assert!(prepared.warnings.is_empty());
    }
    assert!(env.calls.lock().unwrap().is_empty());
    assert_eq!(
        serde_json::from_str::<NativeVariablePolicy>("\"literal\"").unwrap(),
        NativeVariablePolicy::Literal
    );
    assert_eq!(
        serde_json::to_string(&NativeVariablePolicy::default()).unwrap(),
        "\"convert\""
    );
}

#[test]
fn invalid_input_fails_before_lookup_and_remote_editor_input_is_canonicalized() {
    let env = Environment::default();
    let prepared = prepare_dynamic_template_input(
        "/var/log/{yyyy-mm-dd}",
        TemplateScope::Remote,
        NativeVariablePolicy::default(),
        &env,
    )
    .unwrap();
    assert_eq!(prepared.template.canonical_text(), "var/log/{yyyy-mm-dd}");
    for input in [
        "//var/log/{yyyy}",
        "sftp://server/logs",
        "/var/../logs",
        "C:/logs",
    ] {
        assert!(prepare_dynamic_template_input(
            input,
            TemplateScope::Remote,
            NativeVariablePolicy::default(),
            &env
        )
        .is_err());
    }
    assert!(prepare_dynamic_template_input(
        "{env:WORK}/{week}",
        TemplateScope::Local,
        NativeVariablePolicy::default(),
        &env
    )
    .is_err());
    assert!(env.calls.lock().unwrap().is_empty());
}

#[cfg(windows)]
#[test]
fn windows_native_forms_convert_to_exact_stored_canonical_syntax() {
    let env = Environment {
        defined: vec![("USERPROFILE".into(), OsString::from("C:\\Users\\test"))],
        ..Environment::default()
    };
    let prepared = prepare_dynamic_template_input(
        r"%USERPROFILE%\Projects\{yyyy}",
        TemplateScope::Local,
        NativeVariablePolicy::default(),
        &env,
    )
    .unwrap();
    assert_eq!(
        prepared.template.canonical_text(),
        r"{env:USERPROFILE}\Projects\{yyyy}"
    );
    assert!(prepared.warnings.is_empty());
    let prepared = prepare_dynamic_template_input(
        "{home}/$data/100%/%%/%MISSING%/{env:MANUAL}",
        TemplateScope::Local,
        NativeVariablePolicy::default(),
        &env,
    )
    .unwrap();
    assert_eq!(
        prepared.template.canonical_text(),
        "{home}/$data/100%/%%/{env:MISSING}/{env:MANUAL}"
    );
    assert_eq!(prepared.warnings.len(), 2);
}

#[cfg(windows)]
#[test]
fn windows_undefined_warnings_follow_case_insensitive_names() {
    let env = Environment::default();
    let prepared = prepare_dynamic_template_input(
        "%Missing%/%MISSING%",
        TemplateScope::Local,
        NativeVariablePolicy::Convert,
        &env,
    )
    .unwrap();
    assert_eq!(
        prepared.warnings,
        vec![DynamicDraftWarning::UndefinedVariable {
            name: "Missing".into()
        }]
    );
    assert_eq!(*env.calls.lock().unwrap(), vec!["Missing"]);
}

#[cfg(windows)]
#[test]
fn windows_unicode_uppercase_collision_does_not_hide_an_undefined_variable() {
    // These names are distinct to native Windows environment lookup, even
    // though full Unicode uppercase expands the sharp s into the second name.
    let defined = "QUICKTHORN_DYNAMIC_CASE_\u{df}";
    let missing = "QUICKTHORN_DYNAMIC_CASE_SS";
    assert_eq!(defined.to_uppercase(), missing.to_uppercase());
    let names = [
        defined.to_owned(),
        defined.to_ascii_lowercase(),
        missing.to_owned(),
        missing.to_ascii_lowercase(),
    ];
    let env = Environment {
        defined: vec![(defined.into(), OsString::from("fixture"))],
        ..Environment::default()
    };
    let input = names
        .iter()
        .map(|name| format!("%{name}%"))
        .collect::<Vec<_>>()
        .join("/");
    let canonical = names
        .iter()
        .map(|name| format!("{{env:{name}}}"))
        .collect::<Vec<_>>()
        .join("/");
    let prepared = prepare_dynamic_template_input(
        &input,
        TemplateScope::Local,
        NativeVariablePolicy::Convert,
        &env,
    )
    .unwrap();
    assert_eq!(prepared.template.canonical_text(), canonical);
    assert_eq!(
        prepared.warnings,
        vec![DynamicDraftWarning::UndefinedVariable {
            name: missing.into()
        }]
    );
    assert_eq!(*env.calls.lock().unwrap(), vec![defined, missing]);
}

#[cfg(windows)]
#[test]
fn windows_equivalent_non_ascii_names_share_one_lookup_and_warning() {
    let names = [
        "QUICKTHORN_DYNAMIC_CASE_\u{fc}",
        "quickthorn_dynamic_case_\u{dc}",
    ];
    let env = Environment::default();
    let input = names
        .iter()
        .map(|name| format!("%{name}%"))
        .collect::<Vec<_>>()
        .join("/");
    let prepared = prepare_dynamic_template_input(
        &input,
        TemplateScope::Local,
        NativeVariablePolicy::Convert,
        &env,
    )
    .unwrap();
    assert_eq!(
        prepared.warnings,
        vec![DynamicDraftWarning::UndefinedVariable {
            name: names[0].into()
        }]
    );
    assert_eq!(*env.calls.lock().unwrap(), vec![names[0]]);
}

#[cfg(unix)]
#[test]
fn posix_bare_and_braced_forms_convert_and_preserve_other_platform_syntax() {
    let env = Environment {
        defined: vec![("HOME".into(), OsString::from("/home/test"))],
        ..Environment::default()
    };
    let prepared = prepare_dynamic_template_input(
        "$HOME/Projects/${BUILD_ROOT}/{yyyy}",
        TemplateScope::Local,
        NativeVariablePolicy::default(),
        &env,
    )
    .unwrap();
    assert_eq!(
        prepared.template.canonical_text(),
        "{env:HOME}/Projects/{env:BUILD_ROOT}/{yyyy}"
    );
    assert_eq!(
        prepared.warnings,
        vec![DynamicDraftWarning::UndefinedVariable {
            name: "BUILD_ROOT".into()
        }]
    );
    let prepared = prepare_dynamic_template_input(
        "{home}/%data%/$/$$/{env:MANUAL}",
        TemplateScope::Local,
        NativeVariablePolicy::Convert,
        &env,
    )
    .unwrap();
    assert_eq!(
        prepared.template.canonical_text(),
        "{home}/%data%/$/$$/{env:MANUAL}"
    );
}

#[cfg(unix)]
#[test]
fn posix_variable_names_remain_case_sensitive_and_bare_names_stop_at_punctuation() {
    let env = Environment::default();
    let prepared = prepare_dynamic_template_input(
        "$Name/$NAME/$Name.tar",
        TemplateScope::Local,
        NativeVariablePolicy::Convert,
        &env,
    )
    .unwrap();
    assert_eq!(
        prepared.template.canonical_text(),
        "{env:Name}/{env:NAME}/{env:Name}.tar"
    );
    assert_eq!(*env.calls.lock().unwrap(), vec!["Name", "NAME"]);
}

#[test]
fn native_conversion_does_not_rewrite_canonical_token_contents_or_execute_shell_text() {
    let env = Environment {
        defined: vec![("X".into(), OsString::from("$(rm -rf ~)`ignored`"))],
        ..Environment::default()
    };
    let input = "{env:X}/{{archive}}/{newest:$build%NAME%}";
    let prepared = prepare_dynamic_template_input(
        input,
        TemplateScope::Local,
        NativeVariablePolicy::Convert,
        &env,
    )
    .unwrap();
    assert_eq!(prepared.template.canonical_text(), input);
    assert!(prepared.warnings.is_empty());
    assert_eq!(*env.calls.lock().unwrap(), vec!["X"]);
}

#[test]
fn converted_names_and_expanded_canonical_size_have_the_same_parser_bounds() {
    let env = Environment::default();
    let native = if cfg!(windows) {
        format!("%{}%", "x".repeat(129))
    } else {
        format!("${{{}}}", "x".repeat(129))
    };
    assert!(matches!(
        prepare_dynamic_template_input(
            &native,
            TemplateScope::Local,
            NativeVariablePolicy::Convert,
            &env
        ),
        Err(DynamicTargetError::InvalidTemplate {
            problem: TemplateProblem::LimitExceeded,
            ..
        })
    ));
    let native = if cfg!(windows) { "/srv/%X%" } else { "/srv/$X" };
    let input = format!("{native}{}", "a".repeat(4096 - native.len()));
    assert!(matches!(
        prepare_dynamic_template_input(
            &input,
            TemplateScope::Local,
            NativeVariablePolicy::Convert,
            &env
        ),
        Err(DynamicTargetError::InvalidTemplate {
            problem: TemplateProblem::LimitExceeded,
            ..
        })
    ));
    assert!(env.calls.lock().unwrap().is_empty());
}
