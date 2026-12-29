use proptest::prelude::*;
use quickthorn_platform::name_index::{
    find_name_matches, translate, BackendId, NameMode, BATCH_SIZE, CANDIDATE_LIMIT,
};

const BACKENDS: [BackendId; 4] = [
    BackendId::Everything,
    BackendId::Spotlight,
    BackendId::Plocate,
    BackendId::Mlocate,
];

proptest! {
    #![proptest_config(ProptestConfig { failure_persistence: None, ..ProptestConfig::with_cases(512) })]

    #[test]
    fn name_index_translation_never_narrows(
        name in r#"[a-zA-Z0-9 .!*?\[\]\\\"&:|KİẞΣé]{1,16}"#,
        other in "[a-zA-Z*?; ]{0,14}",
        independent in r#"[a-zA-Z0-9 .!*?\[\]\\\"&:|KİıẞΣé]{1,16}"#,
        fold in prop_oneof![Just(("k", "K")), Just(("K", "k")), Just(("i", "İ")), Just(("I", "i")), Just(("ı", "ı"))],
        mode in prop_oneof![Just(NameMode::Text), Just(NameMode::Wildcard), Just(NameMode::Exact)],
        prefix in 0usize..16,
        suffix in 0usize..16,
        case_sensitive in any::<bool>(),
    ) {
        let chars: Vec<_> = name.chars().collect();
        let start = prefix % chars.len();
        let end = (start + 1 + suffix % chars.len()).min(chars.len());
        let part = match mode {
            NameMode::Text => chars[start..end].iter().collect(),
            NameMode::Exact => name.clone(),
            NameMode::Wildcard => format!("{}?*{}", chars[..start].iter().collect::<String>(),
                chars[end..].iter().collect::<String>()),
        };
        let criterion = format!(" ; {other} ; {part} ; ");
        // Use both independently drawn basenames and pairs likely to match.
        for (criterion, candidate, case_sensitive) in [
            (criterion.as_str(), name.as_str(), case_sensitive),
            (criterion.as_str(), independent.as_str(), case_sensitive),
            (other.as_str(), independent.as_str(), case_sensitive),
            (fold.0, fold.1, false),
        ] {
            for backend in BACKENDS {
                if let Ok(queries) = translate(backend, criterion, mode) {
                    if find_name_matches(criterion, mode, case_sensitive, candidate) {
                        prop_assert!(queries.iter().any(|query| query.matches(candidate)),
                            "{backend:?}: {criterion:?} ({mode:?}) excluded {candidate:?}");
                    }
                }
            }
        }
    }
}

#[test]
fn name_index_translation_keeps_alternatives_and_widens_case_edges() {
    for backend in BACKENDS {
        let queries = translate(backend, " *.rs ; ; K?*", NameMode::Text).unwrap();
        assert_eq!(queries.len(), ["*.rs", "K?*"].len());
        assert!(queries[0].matches("module.RS"));
        assert!(!queries[0].matches("module.rst"));
        assert!(queries[1].matches("Kİ.rs"));
        assert!(translate(backend, " ; ", NameMode::Text).is_err());
        assert!(translate(backend, "safe; bad\0name", NameMode::Exact).is_err());

        let text = translate(backend, "a b", NameMode::Text).unwrap();
        assert!(text[0].matches("foo A B bar"));
        let exact = translate(backend, "a b", NameMode::Exact).unwrap();
        assert!(exact[0].matches("A B"));
        assert_eq!(
            exact[0].matches("foo A B bar"),
            backend == BackendId::Everything
        );
    }
    assert!(find_name_matches("i?", NameMode::Text, false, "İ"));
    assert!(!find_name_matches("i?", NameMode::Text, true, "İ"));
    assert!(find_name_matches("a*b", NameMode::Exact, false, "A*B"));
    assert!(!find_name_matches("a*b", NameMode::Exact, false, "axxb"));
    assert_eq!(BATCH_SIZE, 1_024);
    assert_eq!(CANDIDATE_LIMIT, 100_000);
}

#[test]
fn name_index_translation_fold_wildcard_consumes_one_character() {
    for backend in BACKENDS {
        for (pattern, variant) in [("aka", "aKa"), ("aia", "aıa")] {
            let query = &translate(backend, pattern, NameMode::Exact).unwrap()[0];
            assert!(query.matches(variant), "{backend:?}: {query:?}");
            assert!(!query.matches("abaaba"), "{backend:?}: {query:?}");
            assert!(!query.matches("aa"), "{backend:?}: {query:?}");
        }
        assert!(translate(backend, "aİa", NameMode::Exact).is_err());
        assert!(translate(backend, "ai\u{0307}a", NameMode::Exact).is_err());
    }
}
