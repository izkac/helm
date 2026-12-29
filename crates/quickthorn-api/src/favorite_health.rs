//! Closed causes for recorded favorite failures, separate from generic API errors.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Evidence from an actual failed saved-favorite activation, never a live probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FavoriteFailureCause {
    NotFound,
    NotAFolder,
    AccessDenied,
    VolumeUnavailable,
    IoError,
    UnsupportedTarget,
    ConnectionMissing,
    Unreachable,
    AuthenticationFailed,
    HostKeyRejected,
}

/// Local calendar days from durably recorded events, never a live availability check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "FavoriteHealthObservationFields")]
pub struct FavoriteHealthObservation {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_success: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_failure: Option<String>,
    /// Always paired with last_failure by the validated state producer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_failure_cause: Option<FavoriteFailureCause>,
    pub last_outcome: FavoriteHealthOutcome,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct FavoriteHealthObservationFields {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "local_day_schema")]
    last_success: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "local_day_schema")]
    last_failure: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "FavoriteFailureCause")]
    last_failure_cause: Option<FavoriteFailureCause>,
    last_outcome: FavoriteHealthOutcome,
}

fn local_day_schema(generator: &mut schemars::gen::SchemaGenerator) -> schemars::schema::Schema {
    let mut schema = String::json_schema(generator).into_object();
    schema.format = Some("date".into());
    schema.string().pattern = Some(r"^[0-9]{4}-[0-9]{2}-[0-9]{2}$".into());
    schema.into()
}
impl TryFrom<FavoriteHealthObservationFields> for FavoriteHealthObservation {
    type Error = &'static str;
    fn try_from(fields: FavoriteHealthObservationFields) -> Result<Self, Self::Error> {
        if fields.last_success.is_none() && fields.last_failure.is_none() {
            return Err("recorded health requires a success or failure event");
        }
        if fields.last_failure.is_some() != fields.last_failure_cause.is_some() {
            return Err("last_failure and last_failure_cause must be paired");
        }
        Ok(Self {
            last_success: fields.last_success,
            last_failure: fields.last_failure,
            last_failure_cause: fields.last_failure_cause,
            last_outcome: fields.last_outcome,
        })
    }
}
impl JsonSchema for FavoriteHealthObservation {
    fn schema_name() -> String {
        "FavoriteHealthObservation".into()
    }
    fn json_schema(generator: &mut schemars::gen::SchemaGenerator) -> schemars::schema::Schema {
        use schemars::schema::{ObjectValidation, SchemaObject};
        let mut schema = FavoriteHealthObservationFields::json_schema(generator).into_object();
        schema.subschemas().any_of = Some(
            ["last_success", "last_failure"]
                .map(|field| {
                    SchemaObject {
                        object: Some(Box::new(ObjectValidation {
                            required: [field.to_owned()].into_iter().collect(),
                            ..Default::default()
                        })),
                        ..Default::default()
                    }
                    .into()
                })
                .into(),
        );
        schema.extensions.insert(
            "dependencies".into(),
            serde_json::json!({
                "last_failure": ["last_failure_cause"],
                "last_failure_cause": ["last_failure"]
            }),
        );
        schema.into()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FavoriteHealthOutcome {
    Success,
    Failure,
}

/// Historical capture support for the current target, never a live probe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum FavoriteIdentityStatus {
    Recorded {},
    Unsupported {
        reason: FavoriteIdentityUnsupportedReason,
    },
    NotYetRecorded {},
    NotApplicable {},
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FavoriteIdentityUnsupportedReason {
    FileSystem,
    NetworkVolume,
    NoVolumeKey,
    NoReuseGuard,
    NotAFolder,
    AccessDenied,
    NonLocalRoute,
    ForeignPlatform,
}
