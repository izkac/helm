//! The dialog wire values are rooted in the production binding schema.
use quickthorn_api::{Command, PublicApiSurface, Query, QueryResult};
use serde_json::{json, Value};
#[test]
fn transfer_commands_results_and_question_facts_roundtrip_without_internal_authority() {
    for value in [
        json!({"ConfirmTransfer":{"capture":7,"destination":"/out/typed","interpretation":"ExactPath"}}),
        json!({"ResolveConflictNamed":{"job":3,"name":"typed","expected_generation":9}}),
        json!({"ResolveFailure":{"job":3,"decision":"Retry","expected_generation":10}}),
        json!({"ResolveFailure":{"job":3,"decision":"SkipAll"}}),
    ] {
        let command: Command = serde_json::from_value(value.clone()).expect("command");
        let serialized = serde_json::to_value(&command).expect("serialize");
        assert_eq!(
            serde_json::from_value::<Command>(serialized).expect("roundtrip"),
            command
        );
    }
    assert!(serde_json::from_value::<Command>(
        json!({"ResolveConflictNamed":{"job":3,"name":"typed","apply_to_all":true}})
    )
    .is_err());
    for q in [
        json!({"PrepareTransfer":{"operation":"Move"}}),
        json!({"ValidateTransfer":{"capture":7,"destination":"/out"}}),
        json!({"ReleaseTransfer":{"capture":7}}),
    ] {
        let query: Query = serde_json::from_value(q).expect("query");
        assert_eq!(
            serde_json::from_value::<Query>(serde_json::to_value(&query).expect("serialize"))
                .expect("roundtrip"),
            query
        );
    }
    for result in [
        json!({"TransferDraft":{"capture":7,"operation":"Copy","count":1,"total_bytes":null,"destination":"/out","origin":{"kind":"pane","pane":"left"}}}),
        json!({"TransferValidation":{"capture":7,"destination":"/out/a","interpretation":"ExactPath","resolved_destination":"/out/a","refusal":null}}),
        json!({"TransferConfirmation":{"validation":{"capture":7,"destination":"/out/a","interpretation":"ExactPath","resolved_destination":"/out/a","refusal":null},"job":3}}),
    ] {
        let parsed: QueryResult = serde_json::from_value(result.clone()).expect("result");
        assert_eq!(serde_json::to_value(parsed).expect("serialize"), result);
    }
    let schema = serde_json::to_value(schemars::schema_for!(PublicApiSurface)).expect("schema");
    for name in [
        "TransferDraft",
        "TransferValidation",
        "TransferConfirmation",
        "TransferRefusal",
        "NamedConflictResolution",
        "FailureDecision",
        "ParkedDecisions",
        "DecisionAvailability",
        "JobFailure",
        "FailureOrigin",
    ] {
        assert!(
            schema["definitions"].get(name).is_some(),
            "binding root must reach {name}"
        );
    }
    let facts = &schema["definitions"]["JobFailure"]["properties"];
    for internal in [
        "effects",
        "retry_proof",
        "identity",
        "decisions",
        "retry_requested",
    ] {
        assert!(facts.get(internal).is_none());
    }
    let omitted: Command =
        serde_json::from_value(json!({"ResolveFailure":{"job":3,"decision":"Skip"}}))
            .expect("legacy current question omission");
    assert_eq!(
        serde_json::to_value(omitted).expect("serialize"),
        json!({"ResolveFailure":{"job":3,"decision":"Skip"}})
    );
    let _: Value = schema;
    let facts = quickthorn_api::JobFailure {
        elevation: None,
        kind: None,
        source: Some("/src/a".into()),
        target: "/out/a".into(),
        reason: "source read refused".into(),
        origin: quickthorn_api::FailureOrigin::Item,
    };
    assert_eq!(
        serde_json::from_value::<quickthorn_api::JobFailure>(
            serde_json::to_value(&facts).expect("facts serialize")
        )
        .expect("facts roundtrip"),
        facts
    );
    let choices = quickthorn_api::ParkedDecisions::Failure(quickthorn_api::FailureDecisions {
        retry_elevated: None,
        retry: quickthorn_api::DecisionAvailability::Unavailable {
            reason: "cleanup cannot safely repeat".into(),
        },
        skip: quickthorn_api::DecisionAvailability::Available,
        skip_all: quickthorn_api::DecisionAvailability::Available,
        abort: quickthorn_api::DecisionAvailability::Available,
    });
    assert_eq!(
        serde_json::from_value::<quickthorn_api::ParkedDecisions>(
            serde_json::to_value(&choices).expect("choices serialize")
        )
        .expect("choices roundtrip"),
        choices
    );
}
