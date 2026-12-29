use quickthorn_api::{Query, QueryResult};
use serde_json::json;

#[test]
fn multi_rename_presets_and_editor_notes_round_trip() {
    let query = json!("MultiRenamePresets");
    let decoded: Query = serde_json::from_value(query.clone()).expect("preset query");
    assert_eq!(serde_json::to_value(decoded).unwrap(), query);

    let presets = json!({"MultiRenamePresets": {"presets": [{
        "name": "photo dates",
        "rules": {
            "mask": "[YMD]_[N].[E]", "search": "", "replace": "", "regex": false,
            "counter_start": 3, "counter_step": 2, "counter_width": 2, "case": "title"
        }
    }]}});
    let decoded: QueryResult = serde_json::from_value(presets.clone()).expect("preset snapshot");
    assert_eq!(serde_json::to_value(decoded).unwrap(), presets);

    let preview = json!({"MultiRenamePreview": {
        "undo_slot_armed": false, "apply_job_completed": false,
        "metadata_pending": false, "editor_ready": true, "editor_import_failed": false,
        "explicit_names": ["_photo.jpg"],
        "rows": [{
            "source": "photo.jpg", "destination": "_photo.jpg", "status": "ok",
            "note": "Original capture date is unavailable"
        }]
    }});
    let decoded: QueryResult = serde_json::from_value(preview.clone()).expect("rename preview");
    assert_eq!(serde_json::to_value(decoded).unwrap(), preview);
}
