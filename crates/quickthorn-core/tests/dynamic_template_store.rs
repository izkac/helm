//! favorite-dynamic-targets task 2.3: canonical store variants and validation.
#![allow(clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use quickthorn_api::{
    ApiError, FavoriteMutation, FavoriteMutationArgs, FavoriteRecord, FavoriteTarget,
};
use quickthorn_core::{favorite_local_target, CoreError, FavoriteError, FavoriteStore, Workspace};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, ProviderKind, VPath};
use serde_json::{json, Value};

fn record(id: &str, target: Value) -> FavoriteRecord {
    serde_json::from_value(json!({"id": id, "name": format!("Label {id}"), "target": target}))
        .expect("dynamic record is a supported wire variant")
}

fn template(id: &str, text: &str) -> FavoriteRecord {
    record(id, json!({"kind": "template", "template": text}))
}

fn remote(id: &str, text: &str) -> FavoriteRecord {
    record(
        id,
        json!({"kind": "remote_template", "connection_id": "server-a", "template": text}),
    )
}

fn local(id: &str) -> FavoriteRecord {
    FavoriteRecord::folder(
        id,
        "Literal",
        favorite_local_target(&VPath::parse("/literal").expect("path")),
    )
}

fn encoded(records: &[FavoriteRecord], version: u32) -> String {
    #[derive(serde::Serialize)]
    struct Document<'a> {
        version: u32,
        revision: u64,
        favorite: &'a [FavoriteRecord],
    }
    toml::to_string_pretty(&Document {
        version,
        revision: 7,
        favorite: records,
    })
    .expect("encode store")
}

fn api(error: FavoriteError) -> Value {
    serde_json::to_value(ApiError::from(CoreError::from(error))).expect("typed error")
}

fn invalid(error: FavoriteError, id: &str, text: &str, token: &str, problem: &str) {
    let value = api(error);
    let detail = &value["kind"]["DynamicTarget"]["error"];
    assert_eq!(detail["kind"], "invalid_template", "{value}");
    assert_eq!(detail["record_id"], id, "{value}");
    assert_eq!(
        detail["offset"],
        text.find(token).expect("token fixture") as u32,
        "{value}"
    );
    assert_eq!(detail["problem"], problem, "{value}");
}

fn fixture() -> (tempfile::TempDir, FavoriteStore) {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    (dir, store)
}

fn workspace(store: &FavoriteStore) -> Workspace {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/literal")
            .build()
            .with_kind(ProviderKind::Local),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs);
    let mut workspace = Workspace::new(mounts, VPath::root(), VPath::root()).expect("workspace");
    workspace
        .attach_hotlist_store(store.clone())
        .expect("attach store");
    workspace
}

#[test]
fn dynamic_variants_keep_exact_text_and_pair_side_presets() {
    let value = json!({"id":"pair", "name":"Pair", "kind":"pair",
        "left":{"kind":"template", "template":"{documents}/{{Reports}}/{yyyy}", "view":{"hidden":"show"}},
        "right":{"kind":"remote_template", "connection_id":"server-a", "template":"logs/{yyyy-mm-dd}", "view":{"filter":"*.log"}}});
    let pair: FavoriteRecord = serde_json::from_value(value.clone()).expect("dynamic pair wire");
    assert_eq!(serde_json::to_value(&pair).expect("pair wire"), value);
    let body = encoded(std::slice::from_ref(&pair), 4);
    let decoded: quickthorn_core::FavoriteSnapshot =
        toml::from_str(&body).expect("dynamic stored wire");
    assert_eq!(decoded.entries(), &[pair]);
}

#[test]
fn rejected_add_names_record_and_offset_without_writing() {
    let (_dir, store) = fixture();
    let before = store
        .mutate(
            None,
            FavoriteMutation::Add {
                record: local("kept"),
            },
        )
        .expect("literal")
        .0;
    let bytes = std::fs::read(store.path()).expect("before");
    let text = "{documents}/Rapports/é/{month}";
    let error = store
        .mutate(
            Some(&before.revision()),
            FavoriteMutation::Add {
                record: template("bad-month", text),
            },
        )
        .expect_err("unknown token refused");
    invalid(error, "bad-month", text, "{month}", "unknown_token");
    assert_eq!(std::fs::read(store.path()).expect("after"), bytes);
    assert_eq!(store.load().expect("prior store"), before);
}

#[test]
fn rejected_edit_keeps_live_state_and_mutations_available() {
    let (_dir, store) = fixture();
    store
        .mutate(
            None,
            FavoriteMutation::Add {
                record: local("kept"),
            },
        )
        .expect("literal");
    let mut workspace = workspace(&store);
    let before = workspace.hotlist_window(0, 10, None).expect("before");
    let bytes = std::fs::read(store.path()).expect("before bytes");
    let text = "{home}/Reports/{YYYY}";
    let error = workspace
        .hotlist_mutate(FavoriteMutationArgs {
            native_variables: Default::default(),
            expected_revision: before.revision.clone(),
            mutation: FavoriteMutation::Edit {
                record: template("kept", text),
            },
        })
        .expect_err("wrong case refused");
    let value = serde_json::to_value(ApiError::from(error)).expect("error");
    let detail = &value["kind"]["DynamicTarget"]["error"];
    assert_eq!(detail["record_id"], "kept", "{value}");
    assert_eq!(
        detail["offset"],
        text.find("{YYYY}").expect("token offset") as u32
    );
    assert_eq!(detail["suggestion"], "{yyyy}");
    assert_eq!(
        workspace.hotlist_window(0, 10, None).expect("after"),
        before
    );
    assert!(before.mutations_available);
    assert_eq!(std::fs::read(store.path()).expect("after bytes"), bytes);
}

#[test]
fn remote_templates_reject_every_local_only_token_without_writing() {
    let (_dir, store) = fixture();
    for token in [
        "home",
        "desktop",
        "documents",
        "downloads",
        "repo",
        "env:USER",
        "newest:*",
    ] {
        let text = format!("logs/{{{token}}}");
        let value = api(store
            .mutate(
                None,
                FavoriteMutation::Add {
                    record: remote("remote", &text),
                },
            )
            .expect_err("local-only token"));
        let detail = &value["kind"]["DynamicTarget"]["error"];
        assert_eq!(detail["kind"], "local_only_token", "{value}");
        assert_eq!(detail["record_id"], "remote", "{value}");
        assert_eq!(detail["token"], token, "{value}");
        assert_eq!(detail["offset"], text.find('{').expect("offset") as u32);
        assert!(!store.path().exists());
    }
}

#[test]
fn save_uses_shared_parser_for_placement_traversal_and_bounds() {
    let (_dir, store) = fixture();
    let cases = [
        (
            "{home}/x/{documents}".to_owned(),
            "{documents}".to_owned(),
            "repeated_base",
        ),
        (
            "{env:ROOT}/{newest:*}/x".to_owned(),
            "{newest:*}".to_owned(),
            "misplaced_token",
        ),
        ("{home}/../x".to_owned(), "..".to_owned(), "traversal"),
        (
            format!("{{env:{}}}/x", "E".repeat(129)),
            "{env:".to_owned(),
            "limit_exceeded",
        ),
        (
            format!("{{home}}/{{newest:{}}}", "p".repeat(256)),
            "{newest:".to_owned(),
            "limit_exceeded",
        ),
    ];
    for (text, token, problem) in cases {
        invalid(
            store
                .mutate(
                    None,
                    FavoriteMutation::Add {
                        record: template("invalid", &text),
                    },
                )
                .expect_err("bad syntax"),
            "invalid",
            &text,
            &token,
            problem,
        );
        assert!(!store.path().exists());
    }
}

#[test]
fn review_r1_local_only_load_errors_keep_record_identity_and_last_valid_state() {
    let local_target =
        "kind = \"local\"\nsegments = [{ kind = \"text\", value = \"pair-other\" }]\n";
    for token in [
        "home",
        "desktop",
        "documents",
        "downloads",
        "repo",
        "env:USER",
        "newest:*",
    ] {
        for side in ["folder", "left", "right"] {
            let (_dir, store) = fixture();
            store
                .mutate(
                    None,
                    FavoriteMutation::Add {
                        record: local("kept"),
                    },
                )
                .expect("last valid store");
            let prior = std::fs::read(store.path()).expect("valid bytes");
            let mut workspace = workspace(&store);
            let before = workspace
                .hotlist_window(0, 10, None)
                .expect("valid observation");
            let text = format!("logs/{{{token}}}");
            let remote_target = format!(
                "kind = \"remote_template\"\nconnection_id = \"server-a\"\ntemplate = \"{text}\"\n"
            );
            let invalid_record = match side {
                "folder" => format!("[favorite.target]\n{remote_target}"),
                "left" => format!(
                    "kind = \"pair\"\n[favorite.left]\n{remote_target}[favorite.right]\n{local_target}"
                ),
                "right" => format!(
                    "kind = \"pair\"\n[favorite.left]\n{local_target}[favorite.right]\n{remote_target}"
                ),
                _ => unreachable!("fixture side"),
            };
            // A valid but different first record exposes accidental partial adoption.
            let corrupt = format!(
                "version = 4\nrevision = 7\n\n[[favorite]]\nid = \"good\"\nname = \"Good\"\n[favorite.target]\nkind = \"local\"\nsegments = [{{ kind = \"text\", value = \"good\" }}]\n\n[[favorite]]\nid = \"remote-bad\"\nname = \"Remote bad\"\n{invalid_record}"
            );
            std::fs::write(store.path(), &corrupt).expect("hand-edited v4 document");
            let check_error = |value: Value| {
                let detail = &value["kind"]["DynamicTarget"]["error"];
                assert_eq!(
                    detail["kind"], "local_only_token",
                    "{side}/{token}: {value}"
                );
                assert_eq!(detail["record_id"], "remote-bad", "{side}/{token}: {value}");
                assert_eq!(detail["token"], token, "{side}/{token}: {value}");
                assert_eq!(
                    detail["offset"],
                    text.find('{').expect("fixture token") as u32
                );
                assert!(value["reason"]
                    .as_str()
                    .expect("diagnostic")
                    .contains("remote-bad"));
            };
            check_error(api(store.load().expect_err("invalid remote template")));
            let error = workspace
                .hotlist_refresh()
                .expect_err("refresh refuses corruption");
            check_error(serde_json::to_value(ApiError::from(error)).expect("typed refresh error"));
            let after = workspace
                .hotlist_window(0, 10, None)
                .expect("last valid cache");
            assert_eq!(after.entries, before.entries, "{side}/{token}");
            assert_eq!(after.revision, before.revision, "{side}/{token}");
            assert!(!after.mutations_available, "{side}/{token}");
            assert!(after
                .diagnostic
                .expect("load diagnostic")
                .contains("remote-bad"));
            assert!(
                workspace.hotlist_add().is_err(),
                "invalid store must refuse mutation"
            );
            assert_eq!(
                std::fs::read_to_string(store.path()).expect("corrupt bytes"),
                corrupt
            );
            std::fs::write(store.path(), &prior).expect("repair original document");
            workspace.hotlist_refresh().expect("repair refresh");
            assert_eq!(
                workspace.hotlist_window(0, 10, None).expect("recovered"),
                before
            );
        }
    }
}

#[test]
fn review_r1_local_only_record_context_is_an_additive_wire_field() {
    let old = json!({"kind": "local_only_token", "token": "home", "offset": 5});
    let decoded: quickthorn_api::DynamicTargetError =
        serde_json::from_value(old.clone()).expect("earlier context-free error remains valid");
    assert_eq!(
        serde_json::to_value(decoded).expect("context-free wire"),
        old
    );
    let contextual = json!({
        "kind": "local_only_token", "record_id": "remote-bad", "token": "home", "offset": 5
    });
    let decoded: quickthorn_api::DynamicTargetError =
        serde_json::from_value(contextual.clone()).expect("loaded-record context is retained");
    assert_eq!(
        serde_json::to_value(decoded).expect("contextual wire"),
        contextual
    );
}

#[test]
fn oversized_dynamic_text_keeps_typed_record_and_offset() {
    let (_dir, store) = fixture();
    let text = format!(
        "{{home}}/{}",
        "x".repeat(quickthorn_core::MAX_FAVORITE_TARGET_BYTES)
    );
    let value = api(store
        .mutate(
            None,
            FavoriteMutation::Add {
                record: template("oversized", &text),
            },
        )
        .expect_err("template byte bound"));
    let detail = &value["kind"]["DynamicTarget"]["error"];
    assert_eq!(detail["kind"], "invalid_template", "{value}");
    assert_eq!(detail["record_id"], "oversized");
    assert_eq!(detail["problem"], "limit_exceeded");
    assert_eq!(detail["offset"], quickthorn_core::MAX_TEMPLATE_BYTES as u32);
    assert!(!store.path().exists());
}

#[test]
fn canonical_store_templates_are_not_native_variable_input() {
    let (_dir, store) = fixture();
    let records = [
        template("canonical", "{home}/$DATA/%DATA%/{yyyy}"),
        remote("remote", "logs/$DATA/%DATA%/{yyyy}"),
    ];
    std::fs::write(store.path(), encoded(&records, 4)).expect("seed v4");
    let loaded = store
        .load()
        .expect("canonical templates load without conversion");
    assert_eq!(loaded.entries(), records);
}

#[test]
fn dynamic_store_roundtrips_through_fresh_handle() {
    let (_dir, store) = fixture();
    let records = [
        template("reports", "{documents}/Reports/{yyyy}"),
        remote("logs", "var/log/{yyyy-mm-dd}"),
    ];
    for record in &records {
        store
            .mutate(
                None,
                FavoriteMutation::Add {
                    record: record.clone(),
                },
            )
            .expect("save dynamic target safely");
    }
    let bytes = std::fs::read(store.path()).expect("store bytes");
    let document: toml::Value =
        toml::from_str(std::str::from_utf8(&bytes).expect("utf8")).expect("document");
    assert_eq!(document["version"].as_integer(), Some(4));
    let loaded = FavoriteStore::at(store.path())
        .load()
        .expect("fresh handle");
    assert_eq!(loaded.entries(), records);
    assert_eq!(std::fs::read(store.path()).expect("read is pure"), bytes);
}

#[test]
fn add_current_keeps_template_and_literal_identity_distinct() {
    let (_dir, store) = fixture();
    let dynamic = template("dynamic", "{home}/Reports/{yyyy}");
    store
        .mutate(
            None,
            FavoriteMutation::Add {
                record: dynamic.clone(),
            },
        )
        .expect("save template");
    let literal = FavoriteRecord::folder(
        "literal",
        "Current",
        favorite_local_target(
            &VPath::parse("/home/me/Reports/2026").expect("concrete destination"),
        ),
    );
    let (snapshot, result) = store
        .mutate(
            None,
            FavoriteMutation::Add {
                record: literal.clone(),
            },
        )
        .expect("Add current");
    assert!(result.changed);
    assert_eq!(result.record_id.as_deref(), Some("literal"));
    assert_eq!(snapshot.entries(), &[dynamic, literal]);
}

#[test]
fn hand_edited_invalid_template_preserves_live_data_until_repaired() {
    let (_dir, store) = fixture();
    store
        .mutate(
            None,
            FavoriteMutation::Add {
                record: local("kept"),
            },
        )
        .expect("literal");
    let mut workspace = workspace(&store);
    let before = workspace.hotlist_window(0, 10, None).expect("before");
    let prior = std::fs::read(store.path()).expect("prior bytes");
    let text = "{documents}/Reports/{month}";
    let corrupt = encoded(&[template("bad-month", text)], 4);
    std::fs::write(store.path(), &corrupt).expect("hand edit");
    let error = workspace
        .hotlist_refresh()
        .expect_err("bad template load fails");
    let value = serde_json::to_value(ApiError::from(error)).expect("error");
    assert_eq!(
        value["kind"]["DynamicTarget"]["error"]["record_id"], "bad-month",
        "{value}"
    );
    assert_eq!(
        value["kind"]["DynamicTarget"]["error"]["offset"],
        text.find("{month}").expect("offset") as u32
    );
    let after = workspace
        .hotlist_window(0, 10, None)
        .expect("last valid observation");
    assert_eq!(after.entries, before.entries);
    assert_eq!(after.revision, before.revision);
    assert!(!after.mutations_available);
    assert!(after
        .diagnostic
        .expect("load diagnostic")
        .contains("bad-month"));
    assert!(workspace.hotlist_add().is_err());
    assert_eq!(
        std::fs::read_to_string(store.path()).expect("unchanged bad file"),
        corrupt
    );
    std::fs::write(store.path(), prior).expect("repair");
    workspace.hotlist_refresh().expect("repair refresh");
    assert_eq!(
        workspace.hotlist_window(0, 10, None).expect("recovered"),
        before
    );
}

#[test]
fn template_and_literal_variants_have_different_typed_identity() {
    let dynamic = template("dynamic", "{home}/Reports/{yyyy}");
    let literal = FavoriteTarget::Local {
        segments: vec![quickthorn_api::FavoritePathSegment::Text {
            value: "{home}".into(),
        }],
    };
    assert_ne!(dynamic.folder_target(), Some(&literal));
}

#[test]
fn earlier_documents_cannot_smuggle_dynamic_variants() {
    let (_dir, store) = fixture();
    for record in [
        template("local", "{home}/Reports/{yyyy}"),
        remote("remote", "logs/{dd}"),
    ] {
        for version in [2, 3] {
            let body = encoded(std::slice::from_ref(&record), version);
            std::fs::write(store.path(), &body).expect("earlier document");
            assert!(
                matches!(store.load(), Err(FavoriteError::Syntax { .. })),
                "version {version} accepted dynamic content"
            );
            assert_eq!(
                std::fs::read_to_string(store.path()).expect("no rewrite"),
                body
            );
        }
    }
}

#[test]
fn validated_store_caches_parsed_forms_and_replaces_them_after_edit() {
    use quickthorn_api::DynamicTargetClass;
    use quickthorn_core::TemplateScope;
    let (_dir, store) = fixture();
    let initial = [
        template("local", "{repo}/builds/{newest:release-*}"),
        remote("remote", "logs/{yyyy-mm-dd}"),
    ];
    std::fs::write(store.path(), encoded(&initial, 4)).expect("seed v4");
    let before = store.load().expect("validate and cache");
    let local = initial[0].folder_target().expect("local template");
    let parsed = before.parsed_template(local).expect("cached local parse");
    assert_eq!(parsed.canonical_text(), "{repo}/builds/{newest:release-*}");
    assert_eq!(parsed.class(), DynamicTargetClass::FileSystem);
    assert_eq!(parsed.scope(), TemplateScope::Local);
    assert!(std::ptr::eq(
        parsed,
        before.parsed_template(local).expect("same cached form")
    ));
    let remote = initial[1].folder_target().expect("remote template");
    assert_eq!(
        before
            .parsed_template(remote)
            .expect("cached remote parse")
            .scope(),
        TemplateScope::Remote
    );
    assert_eq!(
        before
            .parsed_template(remote)
            .expect("cached remote parse")
            .class(),
        DynamicTargetClass::NoIo
    );
    let edited = template("local", "{home}/Reports/{yyyy}");
    let after = store
        .mutate(
            Some(&before.revision()),
            FavoriteMutation::Edit {
                record: edited.clone(),
            },
        )
        .expect("edit and rebuild")
        .0;
    assert!(
        after.parsed_template(local).is_none(),
        "old parse must not survive an edit"
    );
    assert_eq!(
        after
            .parsed_template(edited.folder_target().expect("edited target"))
            .expect("new parse")
            .canonical_text(),
        "{home}/Reports/{yyyy}"
    );
    let bytes = std::fs::read_to_string(store.path()).expect("stored text");
    assert!(!bytes.contains("parsed_templates"));
    assert!(!bytes.contains("FileSystem"));
    let after = store
        .mutate(
            Some(&after.revision()),
            FavoriteMutation::Remove {
                id: "remote".into(),
            },
        )
        .expect("remove and rebuild")
        .0;
    assert!(after.parsed_template(remote).is_none());
}

#[test]
fn undo_reload_of_invalid_template_disables_mutation_without_replacing_live_data() {
    let (_dir, store) = fixture();
    store
        .mutate(
            None,
            FavoriteMutation::Add {
                record: local("kept"),
            },
        )
        .expect("literal");
    let mut workspace = workspace(&store);
    let revision = workspace
        .hotlist_window(0, 10, None)
        .expect("revision")
        .revision;
    workspace
        .hotlist_mutate(FavoriteMutationArgs {
            native_variables: Default::default(),
            expected_revision: revision,
            mutation: FavoriteMutation::Add {
                record: local("second"),
            },
        })
        .expect("mutation with undo");
    // An Add of the same literal reveals its existing record, so use a label
    // edit for an actual metadata change and Undo receipt.
    let mut edited = local("kept");
    edited.name = "Edited".into();
    let revision = workspace
        .hotlist_window(0, 10, None)
        .expect("revision")
        .revision;
    workspace
        .hotlist_mutate(FavoriteMutationArgs {
            native_variables: Default::default(),
            expected_revision: revision,
            mutation: FavoriteMutation::Edit { record: edited },
        })
        .expect("edit with undo");
    let result = workspace
        .take_favorite_mutation_result()
        .expect("write result");
    let token = result.undo_token.expect("undo token");
    let before = workspace
        .hotlist_window(0, 10, None)
        .expect("live before invalid reload");
    std::fs::write(
        store.path(),
        encoded(&[template("invalid", "{home}/{month}")], 4),
    )
    .expect("corrupt store");
    let error = workspace
        .hotlist_mutate(FavoriteMutationArgs {
            native_variables: Default::default(),
            expected_revision: before.revision.clone(),
            mutation: FavoriteMutation::Undo { token },
        })
        .expect_err("undo must reload before publishing");
    let value = serde_json::to_value(ApiError::from(error)).expect("typed error");
    assert_eq!(
        value["kind"]["DynamicTarget"]["error"]["record_id"], "invalid",
        "{value}"
    );
    let after = workspace
        .hotlist_window(0, 10, None)
        .expect("last valid cache");
    assert_eq!(after.entries, before.entries);
    assert_eq!(after.revision, before.revision);
    assert!(
        !after.mutations_available,
        "loaded invalid templates must poison Undo as well as ordinary writes"
    );
}
