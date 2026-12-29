use quickthorn_api::{TreeCursorArgs, TreeNodeArgs, TreeOpenArgs};
use schemars::JsonSchema;

use super::{Category, CommandId, CommandMeta, NoArgs};

pub(super) fn metadata() -> [CommandMeta; 9] {
    fn tree<A: JsonSchema>(id: &'static str, title: &'static str) -> CommandMeta {
        CommandMeta::new::<A>(CommandId::new(id), title, Category::Navigation, None)
    }

    [
        tree::<NoArgs>("tree.panel_cycle", "Cycle Folder Tree Layout"),
        tree::<NoArgs>("tree.pane_toggle", "Toggle In-Pane Folder Tree"),
        tree::<NoArgs>("tree.focus", "Focus Folder Tree"),
        tree::<NoArgs>("tree.unfocus", "Return Focus to Pane"),
        tree::<TreeCursorArgs>("tree.cursor", "Move Folder Tree Cursor"),
        tree::<Option<TreeNodeArgs>>("tree.expand", "Expand Folder Tree Node"),
        tree::<Option<TreeNodeArgs>>("tree.collapse", "Collapse Folder Tree Node"),
        tree::<Option<TreeOpenArgs>>("tree.open", "Open Folder Tree Node"),
        tree::<Option<TreeNodeArgs>>("tree.reload", "Reload Folder Tree Node"),
    ]
}
