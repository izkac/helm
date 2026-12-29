use super::*;
use quickthorn_api::{UndoInfo, UndoStackEntry};

fn stack_entry(job: u64, label: &str, reason: Option<&str>) -> UndoStackEntry {
    UndoStackEntry {
        source_job_id: JobId::new(job),
        operation_label: label.to_owned(),
        available: reason.is_none(),
        reason: reason.map(str::to_owned),
    }
}

#[test]
fn undo_list_reads_newest_first_with_reasons_and_the_hidden_rest() {
    let info = UndoInfo {
        undo_depth: 25,
        redo_depth: 1,
        undo_stack: vec![
            stack_entry(12, "mkdir", None),
            stack_entry(
                9,
                "permanent-delete",
                Some("C:\\old.txt was permanently deleted"),
            ),
            stack_entry(7, "copy", None),
        ],
        redo_stack: vec![stack_entry(14, "rename", None)],
        ..UndoInfo::default()
    };

    let rendered = undo_cli::format_undo_list(&info);
    let hidden = info.undo_depth as usize - info.undo_stack.len();
    assert!(rendered.contains(&format!("  … and {hidden} more\n")));
    let barrier = &info.undo_stack[1];
    assert!(rendered.contains(&format!(
        "{} (job {}): cannot be undone: {}",
        barrier.operation_label,
        barrier.source_job_id.get(),
        barrier.reason.as_deref().unwrap_or_default()
    )));
    insta::assert_snapshot!("undo_list_mixed", rendered);
}

#[test]
fn undo_list_says_plainly_when_both_stacks_are_empty() {
    let rendered = undo_cli::format_undo_list(&UndoInfo::default());
    assert_eq!(rendered.lines().count(), 2, "one line per stack");
    insta::assert_snapshot!("undo_list_empty", rendered);
}
