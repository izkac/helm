#![allow(clippy::expect_used)]

use quickthorn_api::ProviderKind;

#[test]
fn every_provider_kind_has_its_exact_versioned_wire_spelling() {
    let cases = [
        (ProviderKind::Unknown, "\"Unknown\""),
        (ProviderKind::System, "\"System\""),
        (ProviderKind::Local, "\"Local\""),
        (ProviderKind::Network, "\"Network\""),
        (ProviderKind::Sftp, "\"Sftp\""),
        (ProviderKind::Archive, "\"Archive\""),
        (ProviderKind::Virtual, "\"Virtual\""),
    ];

    for (kind, spelling) in cases {
        assert_eq!(serde_json::to_string(&kind).expect("serialize"), spelling);
        assert_eq!(
            serde_json::from_str::<ProviderKind>(spelling).expect("deserialize"),
            kind
        );
    }
    assert!(serde_json::from_str::<ProviderKind>("\"Future\"").is_err());
}
