use super::{
    macos::{hidden_from_spotlight, mdfind_command, parse_mdutil},
    translate, Availability, BackendId, CoverageReason, Freshness, IndexProbe, NameMode,
    RootCoverage, UnavailableReason,
};
use std::path::Path;

#[test]
fn spotlight_status_requires_a_recognized_status_for_the_requested_volume() {
    let volumes = include_str!("fixtures/mdutil-status.txt");
    assert_eq!(parse_mdutil(volumes, Path::new("/")), RootCoverage::Covered);
    assert_eq!(
        parse_mdutil(volumes, Path::new("/Volumes/Archive Files")),
        RootCoverage::NotCovered {
            reason: CoverageReason::IndexingDisabled
        },
    );
    for root in ["/Volumes/Pending", "/Volumes/Missing"] {
        assert_eq!(
            parse_mdutil(volumes, Path::new(root)),
            RootCoverage::Unknown
        );
    }
    assert_eq!(
        parse_mdutil("Indexing enabled.\n", Path::new("/")),
        RootCoverage::Unknown
    );
}

/// Find reported "no matches, complete" for a folder Spotlight never looks into.
#[test]
fn spotlight_does_not_cover_a_folder_inside_a_dot_folder() {
    for (root, dot_folder) in [
        ("/Users/me/.config", ".config"),
        ("/Users/me/.cache/app/files", ".cache"),
    ] {
        assert_eq!(
            hidden_from_spotlight(Path::new(root)),
            Some(CoverageReason::PrunedName(dot_folder.into())),
            "{root}"
        );
    }
    for root in ["/", "/Users/me/Documents", "/Users/me/v1.2/file.d"] {
        assert_eq!(hidden_from_spotlight(Path::new(root)), None, "{root}");
    }
}

#[test]
fn spotlight_mdfind_receives_the_root_and_expression_as_single_arguments() {
    let root = Path::new("/Volumes/User Files");
    let queries = translate(BackendId::Spotlight, "two words", NameMode::Text).unwrap();
    let command = mdfind_command(root, queries[0].argument());
    assert_eq!(command.get_program(), "/usr/bin/mdfind");
    assert_eq!(
        command.get_args().collect::<Vec<_>>(),
        [
            "-0",
            "-onlyin",
            root.to_str().unwrap(),
            queries[0].argument()
        ],
    );
}

#[test]
fn spotlight_omissions_disclose_hidden_and_excluded_locations() {
    let mut probe = IndexProbe {
        backend: Some(BackendId::Spotlight),
        version: None,
        availability: Availability::Unavailable {
            reason: UnavailableReason::NotInstalled,
        },
    };
    let notes = probe.omissions().into_owned();
    assert!(notes.as_slice().iter().any(|note| note.contains("hidden")));
    assert!(notes.as_slice().iter().any(|note| note.contains("Privacy")));

    probe.availability = Availability::Available {
        freshness: Freshness::Live,
        omissions: notes.clone(),
    };
    assert_eq!(*probe.omissions(), notes);
}
