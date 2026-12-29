use std::collections::HashSet;
use std::fmt;

use quickthorn_api::FavoriteFailureCause;
use quickthorn_platform::folder_identity::{FolderIdentity, IdentityUnsupported};
use serde::{Deserialize, Serialize};

use super::{FavoriteStateDiagnostic, MAX_STATE_RECORDS};
use crate::favorite_identity::FavoriteTargetDigest;
use crate::LocalDate;

/// Checked local calendar date; lexical order is chronological order.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct FavoriteStateDay(String);

impl FavoriteStateDay {
    pub fn parse(value: &str) -> Result<Self, FavoriteStateDiagnostic> {
        let bytes = value.as_bytes();
        if bytes.len() != 10
            || bytes[4] != b'-'
            || bytes[7] != b'-'
            || bytes
                .iter()
                .enumerate()
                .any(|(i, b)| i != 4 && i != 7 && !b.is_ascii_digit())
        {
            return Err(invalid("invalid local calendar date"));
        }
        let year = value[..4].parse().map_err(|_| invalid("invalid year"))?;
        let month = value[5..7].parse().map_err(|_| invalid("invalid month"))?;
        let day = value[8..].parse().map_err(|_| invalid("invalid day"))?;
        LocalDate::new(year, month, day).map_err(|_| invalid("invalid local calendar date"))?;
        Ok(Self(value.into()))
    }
    pub fn from_local_date(date: LocalDate) -> Self {
        Self(format!(
            "{:04}-{:02}-{:02}",
            date.year(),
            date.month(),
            date.day()
        ))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl fmt::Display for FavoriteStateDay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl TryFrom<String> for FavoriteStateDay {
    type Error = FavoriteStateDiagnostic;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}
impl From<FavoriteStateDay> for String {
    fn from(value: FavoriteStateDay) -> Self {
        value.0
    }
}

/// Numeric Unix nanoseconds plus a secure, per-event 128-bit nonce.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "OrderWire", into = "OrderWire")]
pub struct StateObservationOrder {
    completed_unix_ns: u128,
    nonce: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct OrderWire {
    completed_unix_ns: String,
    nonce: String,
}
impl StateObservationOrder {
    pub fn new(completed_unix_ns: u128, nonce: [u8; 16]) -> Self {
        Self {
            completed_unix_ns,
            nonce: nonce.iter().map(|b| format!("{b:02x}")).collect(),
        }
    }
    pub fn completed_unix_ns(&self) -> u128 {
        self.completed_unix_ns
    }
    pub fn nonce(&self) -> &str {
        &self.nonce
    }
}
impl TryFrom<OrderWire> for StateObservationOrder {
    type Error = FavoriteStateDiagnostic;
    fn try_from(wire: OrderWire) -> Result<Self, Self::Error> {
        if wire.completed_unix_ns.is_empty()
            || wire.completed_unix_ns.len() > 39
            || (wire.completed_unix_ns.len() > 1 && wire.completed_unix_ns.starts_with('0'))
            || !wire.completed_unix_ns.bytes().all(|b| b.is_ascii_digit())
            || wire.nonce.len() != 32
            || !wire
                .nonce
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(invalid("invalid observation order"));
        }
        Ok(Self {
            completed_unix_ns: wire
                .completed_unix_ns
                .parse()
                .map_err(|_| invalid("observation order exceeds u128"))?,
            nonce: wire.nonce,
        })
    }
}
impl From<StateObservationOrder> for OrderWire {
    fn from(value: StateObservationOrder) -> Self {
        Self {
            completed_unix_ns: value.completed_unix_ns.to_string(),
            nonce: value.nonce,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FavoriteRecordedOutcome {
    Success,
    Failure,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FavoriteHealthState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_success: Option<FavoriteStateDay>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub success_order: Option<StateObservationOrder>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_failure: Option<FavoriteStateDay>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_order: Option<StateObservationOrder>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_failure_cause: Option<FavoriteFailureCause>,
    pub last_outcome: FavoriteRecordedOutcome,
}
impl FavoriteHealthState {
    pub(super) fn latest(&self) -> Result<FavoriteRecordedOutcome, FavoriteStateDiagnostic> {
        if self.last_success.is_some() != self.success_order.is_some()
            || self.last_failure.is_some() != self.failure_order.is_some()
            || self.last_failure.is_some() != self.last_failure_cause.is_some()
        {
            return Err(invalid("unpaired health event"));
        }
        match (
            self.last_success.as_ref().zip(self.success_order.as_ref()),
            self.last_failure.as_ref().zip(self.failure_order.as_ref()),
        ) {
            (Some(success), Some(failure)) => match success.cmp(&failure) {
                std::cmp::Ordering::Greater => Ok(FavoriteRecordedOutcome::Success),
                std::cmp::Ordering::Less => Ok(FavoriteRecordedOutcome::Failure),
                std::cmp::Ordering::Equal => Err(FavoriteStateDiagnostic::OrderCollision),
            },
            (Some(_), None) => Ok(FavoriteRecordedOutcome::Success),
            (None, Some(_)) => Ok(FavoriteRecordedOutcome::Failure),
            (None, None) => Err(invalid("empty health state")),
        }
    }
    pub(super) fn maximum_order(&self) -> u128 {
        self.success_order
            .iter()
            .chain(self.failure_order.iter())
            .map(StateObservationOrder::completed_unix_ns)
            .max()
            .unwrap_or(0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FavoriteStateRecord {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<FavoriteTargetDigest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub captured_order: Option<StateObservationOrder>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<FolderIdentity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_unsupported: Option<IdentityUnsupported>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health: Option<FavoriteHealthState>,
}
impl FavoriteStateRecord {
    pub(super) fn empty(id: String) -> Self {
        Self {
            id,
            target: None,
            captured_order: None,
            identity: None,
            identity_unsupported: None,
            health: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FavoriteStateDocument {
    pub version: u32,
    pub health_epoch: u64,
    pub health_enabled: bool,
    #[serde(default, deserialize_with = "bounded_records")]
    pub favorite: Vec<FavoriteStateRecord>,
}

fn bounded_records<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<FavoriteStateRecord>, D::Error> {
    struct Records;
    impl<'de> serde::de::Visitor<'de> for Records {
        type Value = Vec<FavoriteStateRecord>;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("at most 10000 favorite state records")
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> Result<Self::Value, A::Error> {
            if seq.size_hint().is_some_and(|len| len > MAX_STATE_RECORDS) {
                return Err(serde::de::Error::custom("too many favorite state records"));
            }
            let mut records = Vec::new();
            while let Some(record) = seq.next_element()? {
                if records.len() == MAX_STATE_RECORDS {
                    return Err(serde::de::Error::custom("too many favorite state records"));
                }
                records.push(record);
            }
            Ok(records)
        }
    }
    deserializer.deserialize_seq(Records)
}
impl Default for FavoriteStateDocument {
    fn default() -> Self {
        Self {
            version: 1,
            health_epoch: 0,
            health_enabled: true,
            favorite: Vec::new(),
        }
    }
}
impl FavoriteStateDocument {
    pub fn validate(&self) -> Result<(), FavoriteStateDiagnostic> {
        if self.version != 1 {
            return Err(FavoriteStateDiagnostic::UnsupportedVersion {
                found: u64::from(self.version),
            });
        }
        if self.health_epoch > i64::MAX as u64 {
            return Err(invalid("health epoch exceeds i64"));
        }
        if self.favorite.len() > MAX_STATE_RECORDS {
            return Err(FavoriteStateDiagnostic::Limit {
                field: "records",
                max: MAX_STATE_RECORDS,
            });
        }
        let mut ids = HashSet::new();
        for record in &self.favorite {
            crate::favorites::validate_id(&record.id).map_err(|e| invalid(e.to_string()))?;
            if !ids.insert(&record.id) {
                return Err(invalid("duplicate favorite ID"));
            }
            let captured = record.identity.is_some() || record.identity_unsupported.is_some();
            if (record.identity.is_some() && record.identity_unsupported.is_some())
                || captured != record.target.is_some()
                || captured != record.captured_order.is_some()
            {
                return Err(invalid("inconsistent identity capture group"));
            }
            if let Some(health) = &record.health {
                if !self.health_enabled {
                    return Err(invalid("health exists while disabled"));
                }
                if health.latest()? != health.last_outcome {
                    return Err(invalid("health outcome is inconsistent"));
                }
            }
        }
        Ok(())
    }
}

pub(super) fn invalid(reason: impl Into<String>) -> FavoriteStateDiagnostic {
    FavoriteStateDiagnostic::Invalid {
        reason: reason.into(),
    }
}
