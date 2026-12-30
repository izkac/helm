//! Task 6.4: entered Draft diagnostics use entered UTF-8 bytes, canonical surfaces do not.
#![allow(clippy::expect_used, clippy::panic)] // Test fixtures and discriminating failure assertions.
use std::ffi::OsString;
use std::sync::Arc;

use quickthorn_api::{
    DynamicTargetError, FavoriteMutation, FavoriteMutationArgs, FavoriteRecord, FavoriteTarget,
    NativeVariablePolicy, Query,
};
use quickthorn_core::{
    parse_dynamic_template, prepare_dynamic_template_input, CoreError, EnvLookup, FavoriteStore,
    TemplateScope, Workspace,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, ProviderKind, VPath};
use serde_json::{json, Value};

struct NoLookup;
impl EnvLookup for NoLookup {
    fn var_os(&self, _: &str) -> Option<OsString> {
        panic!("Invalid syntax must fail before environment lookup")
    }
}
fn reference(name: &str) -> String {
    if cfg!(windows) {
        format!("%{name}%")
    } else {
        format!("${{{name}}}")
    }
}
fn offset(error: DynamicTargetError) -> u32 {
    match error {
        DynamicTargetError::InvalidTemplate { offset, .. }
        | DynamicTargetError::LocalOnlyToken { offset, .. } => offset,
        other => panic!("Expected positional validation error, got {other:?}"),
    }
}
fn entered(text: &str, scope: TemplateScope, policy: NativeVariablePolicy) -> DynamicTargetError {
    prepare_dynamic_template_input(text, scope, policy, &NoLookup)
        .expect_err("invalid entered text")
}
/// Read literally, a Unix `${NAME}` holds an unknown `{NAME}` token itself.
fn literal_offset(input: &str, token: &str) -> u32 {
    let at = match input.find("${") {
        Some(dollar) => dollar + 1,
        None => input.find(token).expect("fixture token"),
    };
    at as u32
}
fn local_cases() -> Vec<String> {
    vec![
        format!("/é/😀/{}/{{YYYY}}", reference("ROOT")),
        format!(
            "/é/{}/{}/{{{{escaped}}}}/{{week}}",
            reference("FIRST"),
            reference("SECOND")
        ),
    ]
}
#[test]
fn entered_offsets_after_native_references_multiple_references_escapes_and_unicode() {
    for input in local_cases() {
        let token = if input.contains("{YYYY}") {
            "{YYYY}"
        } else {
            "{week}"
        };
        let expected = input.find(token).expect("fixture token") as u32;
        let failure = entered(&input, TemplateScope::Local, NativeVariablePolicy::Convert);
        assert_eq!(offset(failure.clone()), expected, "{input}: {failure:?}");
        if token == "{YYYY}" {
            assert!(
                matches!(failure, DynamicTargetError::InvalidTemplate { suggestion: Some(ref suggestion), .. } if suggestion == "{yyyy}")
            );
        }
        assert_eq!(
            offset(entered(
                &input,
                TemplateScope::Local,
                NativeVariablePolicy::Literal
            )),
            literal_offset(&input, token)
        );
    }
}
#[test]
fn entered_remote_slash_offsets_preserve_local_only_cause() {
    let input = "/é/😀/{home}";
    for policy in [NativeVariablePolicy::Convert, NativeVariablePolicy::Literal] {
        let failure = entered(input, TemplateScope::Remote, policy);
        assert_eq!(
            offset(failure.clone()),
            input.find("{home}").expect("token") as u32
        );
        assert!(
            matches!(failure, DynamicTargetError::LocalOnlyToken { ref token, record_id: None, .. } if token == "home")
        );
    }
}
#[test]
fn error_in_a_generated_replacement_points_to_its_originating_native_reference() {
    let first = reference("FIRST");
    let invalid = reference(&"N".repeat(129));
    let input = format!("/é/{first}/😀/{invalid}/tail");
    assert_eq!(
        offset(entered(
            &input,
            TemplateScope::Local,
            NativeVariablePolicy::Convert
        )),
        input.find(&invalid).expect("native reference") as u32
    );
}
fn workspace() -> Workspace {
    let vfs = Arc::new(FakeVfs::builder().build().with_kind(ProviderKind::Local));
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs);
    Workspace::new(mounts, VPath::root(), VPath::root()).expect("workspace")
}
fn query(ws: &mut Workspace, request: Value) -> Value {
    let request: Query = serde_json::from_value(request).expect("query shape");
    let registry = quickthorn_core::build_registry().expect("registry");
    let keymap = quickthorn_core::default_keymap().expect("keymap");
    serde_json::to_value(
        quickthorn_core::handle_query(Some(ws), &registry, &keymap, request).expect("query result"),
    )
    .expect("wire")["FavoriteTargetResolution"]
        .clone()
}
#[test]
fn workspace_draft_begin_and_exact_status_publish_original_offsets_and_source() {
    let mut ws = workspace();
    let capture = ws.capture_folder_context(None);
    for (index, input) in local_cases()
        .into_iter()
        .chain(["/é/😀/{home}".into()])
        .enumerate()
    {
        let remote = input.ends_with("{home}");
        let target = if remote {
            json!({"kind":"remote_template","connection_id":"server","template":input})
        } else {
            json!({"kind":"template","template":input})
        };
        let intent = format!("draft-offset-{index}");
        let begun = query(
            &mut ws,
            json!({"ResolveFavoriteTarget":{"query":{"source":{"kind":"draft","target":target},"context":capture,"intent":intent,"generation":1}}}),
        );
        let token = if remote {
            "{home}"
        } else if input.contains("{YYYY}") {
            "{YYYY}"
        } else {
            "{week}"
        };
        assert_eq!(
            begun["outcome"]["error"]["kind"]["DynamicTarget"]["error"]["offset"],
            input.find(token).expect("token") as u32,
            "{begun}"
        );
        assert_eq!(begun["source"]["target"], target);
        assert!(begun["canonical_target"].is_null());
        assert_eq!(begun["status"], "complete");
        assert_eq!(
            query(
                &mut ws,
                json!({"FavoriteTargetResolution":{"intent":intent,"generation":1}})
            ),
            begun
        );
        assert_eq!(ws.capture_folder_context(None), capture);
    }
}
fn canonical_failure(error: CoreError) -> Value {
    serde_json::to_value(quickthorn_api::ApiError::from(error)).expect("typed error")["kind"]
        ["DynamicTarget"]["error"]
        .clone()
}
#[test]
fn canonical_parser_store_and_save_offsets_and_successful_parsed_offsets_are_unchanged() {
    let input = format!("/é/{}/{{YYYY}}", reference("ROOT"));
    let canonical = "/é/{env:ROOT}/{YYYY}";
    assert_eq!(
        offset(
            parse_dynamic_template(canonical, TemplateScope::Local).expect_err("invalid canonical")
        ),
        canonical.find("{YYYY}").expect("token") as u32
    );
    let dir = tempfile::tempdir().expect("tempdir");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    let invalid = FavoriteRecord::folder(
        "invalid",
        "Invalid",
        FavoriteTarget::Template {
            template: input.clone(),
        },
    );
    let failure = store
        .mutate(
            None,
            FavoriteMutation::Add {
                record: invalid.clone(),
            },
        )
        .expect_err("store parses canonical bytes");
    let stored = canonical_failure(CoreError::from(failure));
    assert_eq!(stored["offset"], literal_offset(&input, "{YYYY}"));
    assert_eq!(stored["record_id"], "invalid");
    assert!(!store.path().exists());
    let mut ws = workspace();
    ws.attach_hotlist_store(store.clone()).expect("store");
    let revision = ws.hotlist_window(0, 1, None).expect("revision").revision;
    let failure = ws
        .hotlist_mutate(FavoriteMutationArgs {
            expected_revision: revision,
            native_variables: NativeVariablePolicy::Convert,
            mutation: FavoriteMutation::Add { record: invalid },
        })
        .expect_err("canonical Save error");
    assert_eq!(
        canonical_failure(failure)["offset"],
        canonical.find("{YYYY}").expect("Save token") as u32
    );
    assert!(!store.path().exists());
    let valid = format!("/é/{}/{{yyyy}}", reference("ROOT"));
    struct Defined;
    impl EnvLookup for Defined {
        fn var_os(&self, _: &str) -> Option<OsString> {
            Some("/root".into())
        }
    }
    let prepared = prepare_dynamic_template_input(
        &valid,
        TemplateScope::Local,
        NativeVariablePolicy::Convert,
        &Defined,
    )
    .expect("valid conversion");
    let canonical = "/é/{env:ROOT}/{yyyy}";
    assert_eq!(prepared.template.canonical_text(), canonical);
    let last = prepared.template.segments().last().expect("year segment");
    assert_eq!(
        last.parts[0].offset,
        canonical.find("{yyyy}").expect("canonical parsed offset") as u32
    );
}
