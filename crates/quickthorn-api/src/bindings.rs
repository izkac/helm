//! Read-only keybinding observations; favorite records remain unchanged.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CommandBindingDetail {
    pub chord: String,
    pub args: Value,
    pub target: Option<FavoriteBindingTarget>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FavoriteBindingTarget {
    Favorite {
        id: String,
        name: String,
    },
    Missing {
        id: String,
    },
    NeedsRepair {
        id: String,
        name: String,
        reason: String,
    },
    Unavailable {
        id: String,
        diagnostic: String,
    },
    Unsupported {
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DisplacedCommandBinding {
    pub command: String,
    pub binding: CommandBindingDetail,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BindingPreviewComposition {
    Desktop,
    Terminal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BindingPreviewHost {
    Windows,
    Macos,
    Linux,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BindingPreview {
    pub chord: String,
    pub command: String,
    pub args: Value,
    pub target: Option<FavoriteBindingTarget>,
    #[schemars(length(min = 2, max = 2))]
    pub compositions: Vec<BindingPreviewMap>,
    pub host_warnings: Vec<BindingHostWarning>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BindingPreviewMap {
    pub composition: BindingPreviewComposition,
    pub displaced_bindings: Vec<DisplacedCommandBinding>,
    pub shadowing_prefix: Option<DisplacedCommandBinding>,
    pub quick_key_overlap: Option<BindingQuickKeyOverlap>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BindingQuickKeyOverlap {
    #[schemars(range(min = 1, max = 9))]
    pub slot: u8,
    pub chord: String,
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BindingHostWarning {
    pub host: BindingPreviewHost,
    pub chord: String,
    pub reason: String,
    pub documentation: String,
}
