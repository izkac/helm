#![allow(clippy::expect_used, clippy::unwrap_used)]

use quickthorn_platform::fresh_env::{
    decode_probe_output, parse_probe_output, FileFreshEnvProbe, FreshEnvProbe, OsFreshEnvProbe,
};
use quickthorn_platform::user_env::{FileUserEnvStore, UserEnvStore, UserEnvValue};

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn sandbox_probe_reads_the_sandbox_user_environment() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("user-env.json");
    FileUserEnvStore::new(&file)
        .set("SCCACHE_DIR", &UserEnvValue::plain("S:/m/caches/sccache"))
        .unwrap();
    let report = FileFreshEnvProbe::new(&file)
        .probe(&names(&["SCCACHE_DIR", "QUICKTHORN_UNSET_X"]))
        .unwrap();
    assert_eq!(
        report.values["SCCACHE_DIR"].as_deref(),
        Some("S:/m/caches/sccache")
    );
    assert_eq!(report.values["QUICKTHORN_UNSET_X"], None);
}

#[test]
fn probe_output_parsing_treats_null_and_empty_as_unset() {
    let parsed = parse_probe_output(
        &names(&["A", "B", "C"]),
        "{\"A\":\"x\",\"B\":null,\"C\":\"\"}",
    )
    .unwrap();
    assert_eq!(parsed["A"].as_deref(), Some("x"));
    assert_eq!(parsed["B"], None);
    assert_eq!(parsed["C"], None);
    assert!(parse_probe_output(&names(&["A"]), "not json").is_err());
}

#[test]
fn probe_output_is_decoded_from_utf8_hex() {
    assert_eq!(decode_probe_output("7B7DC5BD\r\n").unwrap(), "{}Ž");
    assert_eq!(decode_probe_output("").unwrap(), "");
    assert!(decode_probe_output("7B7").is_err());
    assert!(decode_probe_output("ZZ").is_err());
    assert!(decode_probe_output("FF").is_err(), "not UTF-8");
}

#[cfg(windows)]
#[test]
fn windows_probe_sees_the_fresh_user_environment() {
    let report = OsFreshEnvProbe
        .probe(&names(&["USERPROFILE", "QUICKTHORN_SURELY_UNSET_VAR_123"]))
        .unwrap();
    let profile = report.values["USERPROFILE"]
        .clone()
        .expect("USERPROFILE set");
    assert!(std::path::Path::new(&profile).is_absolute());
    assert_eq!(report.values["QUICKTHORN_SURELY_UNSET_VAR_123"], None);
    assert!(report.method.contains("-NoProfile"));
}

#[cfg(not(windows))]
#[test]
fn native_probe_is_unsupported_off_windows() {
    assert!(OsFreshEnvProbe.probe(&names(&["HOME"])).is_err());
}

/// Review 01: values outside ASCII must survive the PowerShell round trip.
#[cfg(windows)]
#[test]
fn windows_probe_keeps_non_ascii_values() {
    let system_root = std::env::var("SystemRoot").unwrap();
    let value = "C:/Uporabniki/Žaba Čopič/日本/caché";
    let env = vec![
        ("SystemRoot".to_owned(), system_root),
        ("QUICKTHORN_T_UNICODE".to_owned(), value.to_owned()),
    ];
    let report =
        quickthorn_platform::fresh_env::probe_with_env(&env, &names(&["QUICKTHORN_T_UNICODE"]))
            .unwrap();
    assert_eq!(
        report.values["QUICKTHORN_T_UNICODE"].as_deref(),
        Some(value)
    );
}
