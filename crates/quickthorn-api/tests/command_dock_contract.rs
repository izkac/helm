//! Serialized contract for command-dock task 3.1.
#![allow(clippy::expect_used)]

use quickthorn_api::{ApiError, Command, Event, Query, QueryResult};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};

fn decode<T: DeserializeOwned>(wire: &Value) -> T {
    serde_json::from_value(wire.clone()).expect("wire fixture decodes")
}

fn round_trip<T: DeserializeOwned + Serialize>(wire: Value) {
    assert_eq!(
        serde_json::to_value(decode::<T>(&wire)).expect("wire result encodes"),
        wire
    );
}

#[test]
fn dock_commands_round_trip_and_default_confirmation_to_false() {
    for name in ["CmdlineSubmit", "CmdlineRunInTerminal"] {
        let wire = json!({ (name): {"pane": "right", "line": "git status"} });
        let explicit = json!({
            (name): {"pane": "right", "line": "git status", "confirmed": false}
        });
        assert_eq!(decode::<Command>(&wire), decode::<Command>(&explicit));
        round_trip::<Command>(json!({
            (name): {"pane": "right", "line": "git status", "confirmed": true}
        }));
    }
    for wire in [
        json!({"CmdlineStop": {"run": 71}}),
        json!({"CmdlineHistoryForget": {"line": "git status"}}),
        json!("CmdlineHistoryClear"),
    ] {
        round_trip::<Command>(wire);
    }
}

#[test]
fn dock_queries_round_trip() {
    for wire in [
        json!({"CmdlineDockState": {"pane": "left", "line": "cd .."}}),
        json!({"CmdlineDockState": {"pane": "left"}}),
        json!({"CmdlineInsertText": {"pane": "right", "source": "name"}}),
        json!({"CmdlineInsertText": {"pane": "right", "source": "path"}}),
        json!({"CmdlineInsertText": {"pane": "right", "source": "directory"}}),
        json!("CmdlineRuns"),
        json!({"CmdlineOutputWindow": {"run": 71, "offset": 319, "limit": 50}}),
        json!({"CmdlineHistory": {"pane": "left", "prefix": "git", "limit": 12}}),
        json!({"CmdlineHistory": {"pane": "left", "limit": 12}}),
        json!({"CmdlineCompletion": {"pane": "right", "line": "type rep", "caret": 8}}),
    ] {
        round_trip::<Query>(wire);
    }
}

#[test]
fn dock_outcomes_and_refusals_are_typed_on_the_wire() {
    for wire in [
        json!({"CmdlineSubmitted": {"kind": "run_started", "run": 71}}),
        json!({"CmdlineSubmitted": {"kind": "navigated", "path": "local:/work"}}),
        json!({"CmdlineSubmitted": {"kind": "palette_handoff", "query": "copy path"}}),
        json!({"CmdlineSubmitted": {"kind": "empty"}}),
        json!({"CmdlineTerminal": "command_passed"}),
        json!({"CmdlineTerminal": "opened_without_command"}),
    ] {
        round_trip::<QueryResult>(wire);
    }

    for (kind, target, reason, action) in [
        (
            json!({"CmdlineConfirmationRequired": {"pattern": "rm -rf"}}),
            Some("rm -rf build"),
            "This command runs outside Quickthorn Undo.",
            Some("Confirm to run it."),
        ),
        (
            json!("CmdlineNoLocalFolder"),
            Some("sftp://server/work"),
            "The pane folder has no local path.",
            Some("Use a local Location."),
        ),
        (
            json!("CmdlineShellNotFound"),
            Some("missing-shell"),
            "The configured shell could not be found.",
            Some("Check [tools] shell or QUICKTHORN_SHELL."),
        ),
        (
            json!("CmdlineTooManyRuns"),
            None,
            "Five runs are active.",
            None,
        ),
        (
            json!("CmdlineNotFound"),
            Some("missing-folder"),
            "The navigation target does not exist.",
            None,
        ),
        (
            json!({"CmdlineRunNotFound": {"run": 71}}),
            None,
            "The run is no longer retained.",
            None,
        ),
        (
            json!({"CmdlineInsertUnavailable": {"cause": "parent_row"}}),
            Some(".."),
            "The parent row cannot supply an insert path.",
            None,
        ),
    ] {
        round_trip::<ApiError>(json!({
            "kind": kind, "target": target, "reason": reason, "action": action
        }));
    }
}

#[test]
fn dock_observations_carry_data_and_events_carry_only_the_address() {
    let run = json!({
        "run": 71,
        "generation": 13,
        "pane": "right",
        "tab": 24,
        "line": "get-content report.txt",
        "cwd": "local:/work",
        "started_at_unix_ms": 1796240000000_u64,
        "state": {"kind": "exited", "code": 3},
        "output_lines": 2
    });

    for (state, mode, shell) in [
        (
            run["state"].clone(),
            "shell",
            json!({
                "kind": "resolved", "program": "pwsh.exe", "grammar": "power_shell"
            }),
        ),
        (
            json!({"kind": "running"}),
            "navigate",
            json!({
                "kind": "unavailable",
                "error": {
                    "kind": "CmdlineShellNotFound",
                    "target": "missing-shell",
                    "reason": "Shell could not be found.",
                    "action": "Check [tools] shell or QUICKTHORN_SHELL."
                }
            }),
        ),
        (
            json!({"kind": "stopped"}),
            "empty",
            json!({
                "kind": "resolved", "program": "/bin/sh", "grammar": "posix"
            }),
        ),
        (
            json!({
                "kind": "failed_to_start",
                "error": {
                    "kind": "CmdlineShellStartFailed",
                    "target": "cmd.exe",
                    "reason": "Access denied.",
                    "action": "Check [tools] shell or QUICKTHORN_SHELL."
                }
            }),
            "palette",
            json!({
                "kind": "resolved", "program": "cmd.exe", "grammar": "cmd"
            }),
        ),
    ] {
        let mut current_run = run.clone();
        current_run["state"] = state;
        round_trip::<QueryResult>(json!({"CmdlineDockState": {
            "tab": 24, "folder_display": "/work", "is_local": true,
            "shell": shell, "mode": mode, "current_run": current_run
        }}));
    }

    for wire in [
        json!({"CmdlineRuns": {"runs": [run]}}),
        json!({"CmdlineInsertText": "'report final.csv'"}),
        json!({"CmdlineOutputWindow": {
            "run": 71, "generation": 13, "offset": 319, "first_retained_offset": 318,
            "completed_until": 320, "total": 3, "dropped_earlier": true,
            "lines": [{"stream": "stdout", "text": "ok"}, {"stream": "stderr", "text": "warn"}]
        }}),
        json!({"CmdlineHistory": {
            "entries": [{
                "line": "git status", "cwd": "local:/work", "last_exit_code": 3,
                "last_run_at_unix_ms": 1796240000000_u64, "use_count": 5
            }], "warning": null
        }}),
        json!({"CmdlineHistory": {"entries": [], "warning": "malformed_store"}}),
        json!({"CmdlineHistory": {"entries": [], "warning": "store_unavailable"}}),
        json!({"CmdlineCompletion": {
            "replace_start": 5, "replace_end": 8,
            "candidates": [{
                "text": "'report final.csv'", "label": "report final.csv", "is_directory": false
            }, {
                "text": "'reports'", "label": "reports", "is_directory": true
            }]
        }}),
    ] {
        round_trip::<QueryResult>(wire);
    }
    round_trip::<Event>(json!({"CmdlineRunUpdated": {"run": 71, "generation": 13}}));
}
