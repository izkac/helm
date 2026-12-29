use super::*;

#[test]
fn command_refused_parser_retains_typed_payload_and_normal_settling() {
    let command = Command::ConfirmTransfer {
        options: Default::default(),
        capture: 42,
        destination: "@archive".into(),
        interpretation: quickthorn_api::TransferInterpretation::Directory,
        alias_expectation: None,
    };
    let json = serde_json::to_string(&command).expect("typed command");
    assert_eq!(
        parse_directive(&format!("command-refused {json}")).expect("refusal directive"),
        Directive::CommandRefused {
            command: command.clone()
        }
    );
    for (keyword, settle) in [("command", true), ("command-nowait", false)] {
        assert_eq!(
            parse_directive(&format!("{keyword} {json}")).expect("normal directive"),
            Directive::Command {
                command: command.clone(),
                settle
            }
        );
    }
    for invalid in [
        "",
        "{}",
        "null",
        "{broken",
        "\"Jobs\"",
        "\"SessionFlush\" trailing",
    ] {
        assert!(
            parse_directive(&format!("command-refused {invalid}")).is_err(),
            "{invalid}"
        );
    }
}
