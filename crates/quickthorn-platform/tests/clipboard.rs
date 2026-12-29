use quickthorn_platform::clipboard::{CutTracker, Files, ReadDecision, MAX_BYTES, MAX_FILES};

#[test]
fn native_file_payloads_refuse_invalid_and_over_limit_batches() {
    assert!(Files::new(vec!["relative".into()], false).is_err());
    assert!(Files::new(vec!["/a\0b".into()], false).is_err());
    assert!(Files::new(vec!["/a/../b".into()], false).is_err());
    assert!(Files::new(vec!["/a".into(); MAX_FILES + 1], false).is_err());
    assert!(Files::new(vec![format!("/{}", "a".repeat(MAX_BYTES))], false).is_err());
}

#[test]
fn accepted_cut_is_single_use_and_refused_import_can_retry() {
    let mut tracker = CutTracker::default();
    let first = tracker.begin().unwrap();
    assert!(tracker.begin().is_err(), "one request at a time");
    assert_eq!(
        tracker
            .observe(first, 10, true, Some("mine".into()))
            .unwrap(),
        ReadDecision::Available
    );
    tracker.finish(first, None).unwrap();
    let retry = tracker.begin().unwrap();
    tracker
        .observe(retry, 10, true, Some("mine".into()))
        .unwrap();
    tracker.finish(retry, Some(42)).unwrap();
    let repeat = tracker.begin().unwrap();
    assert_eq!(
        tracker
            .observe(repeat, 10, true, Some("mine".into()))
            .unwrap(),
        ReadDecision::Consumed(42)
    );
    assert_eq!(tracker.clear_candidate(10, Some("mine")), Some(42));
    assert_eq!(tracker.clear_candidate(11, Some("mine")), None);
    assert_eq!(tracker.clear_candidate(10, Some("replacement")), None);
}

#[test]
fn external_cut_consumes_epoch_but_cannot_clear_other_owner_and_copy_repeats() {
    let mut tracker = CutTracker::default();
    let lease = tracker.begin().unwrap();
    tracker.observe(lease, 10, true, None).unwrap();
    tracker.finish(lease, Some(8)).unwrap();
    assert_eq!(tracker.clear_candidate(10, None), None);
    let repeat = tracker.begin().unwrap();
    assert_eq!(
        tracker.observe(repeat, 10, true, None).unwrap(),
        ReadDecision::Consumed(8)
    );
    let fresh = tracker.begin().unwrap();
    assert_eq!(
        tracker.observe(fresh, 11, false, None).unwrap(),
        ReadDecision::Available
    );
    tracker.finish(fresh, Some(9)).unwrap();
    let copy = tracker.begin().unwrap();
    assert_eq!(
        tracker.observe(copy, 11, false, None).unwrap(),
        ReadDecision::Available
    );
}

#[cfg(target_os = "linux")]
#[test]
fn gtk_uri_codec_preserves_escapes_and_refuses_malformed_remote_or_lossy_data() {
    use quickthorn_platform::clipboard::{decode_uris, encode_uris};
    let paths = vec!["/tmp/a #雪%?.txt".into(), "/tmp/line\nbreak".into()];
    let files = Files::new(paths.clone(), true).unwrap();
    let encoded = encode_uris(&files).unwrap();
    assert!(!encoded.contains('雪'));
    assert!(encoded.contains("%23"));
    assert_eq!(decode_uris(encoded.as_bytes(), true).unwrap().paths, paths);
    for bad in [
        "file:///a%",
        "https://host/a",
        "file://remote/a",
        "file:///a%00b",
        "file:///a%FF",
        "file:///a?b",
        "file:///a#b",
        "file:///a/../b",
        "file:///a\nnot-a-uri",
    ] {
        assert!(decode_uris(bad.as_bytes(), false).is_err(), "{bad}");
    }
    let expands = Files::new(vec![format!("/{}", "#".repeat(MAX_BYTES / 3))], false).unwrap();
    assert!(
        encode_uris(&expands).is_err(),
        "encoded/repeated native payload is bounded too"
    );
}

#[test]
fn windows_dropfiles_codec_is_unicode_exact_and_refuses_unterminated_lists() {
    use quickthorn_platform::clipboard::{decode_dropfiles, encode_dropfiles};
    let paths = vec!["C:\\Users\\file 雪.txt".into(), "D:\\a%#&.txt".into()];
    let encoded = encode_dropfiles(&paths).unwrap();
    assert_eq!(decode_dropfiles(&encoded).unwrap(), paths);
    let mut padded = encoded.clone();
    padded.extend_from_slice(&[9, 8, 7]);
    assert_eq!(
        decode_dropfiles(&padded).unwrap(),
        paths,
        "allocation slack follows the double terminator"
    );
    assert!(decode_dropfiles(&encoded[..encoded.len() - 2]).is_err());
    let mut ansi = encoded.clone();
    ansi[16..20].copy_from_slice(&0u32.to_le_bytes());
    assert!(
        decode_dropfiles(&ansi).is_err(),
        "do not guess a legacy code page"
    );
}

/// Pasting a Quickthorn Copy into a VMware host failed with "Cannot get attributes
/// of file on virtual machine": VMware Tools cannot stat `\\?\` paths, which
/// the local provider produces. Offer the plain form whenever it is lossless.
#[cfg(windows)]
#[test]
fn windows_dropfiles_offer_plain_paths_when_the_verbatim_prefix_is_unneeded() {
    use quickthorn_platform::clipboard::{decode_dropfiles, encode_dropfiles};
    let long = format!(r"\\?\C:\{}\f.txt", "d".repeat(300));
    let paths = vec![
        r"\\?\S:\Projects\quickthorn\target\release\quickthorn-desktop.exe".to_owned(),
        r"\\?\C:\trailing dot.".to_owned(),
        long.clone(),
    ];
    assert_eq!(
        decode_dropfiles(&encode_dropfiles(&paths).unwrap()).unwrap(),
        vec![
            r"S:\Projects\quickthorn\target\release\quickthorn-desktop.exe".to_owned(),
            r"\\?\C:\trailing dot.".to_owned(),
            long,
        ],
        "only names Win32 would alter or truncate keep the verbatim prefix"
    );
}

#[test]
fn file_uri_syntax_is_validated_before_any_native_url_normalization() {
    use quickthorn_platform::clipboard::validate_file_uri;
    for bad in [
        "file:///a%",
        "file:///a%QQ",
        "file://remote/a",
        "file:///a?query",
        "file:///a#fragment",
        "file:///a b",
        "file:///a\0",
    ] {
        assert!(validate_file_uri(bad).is_err(), "{bad}");
    }
    assert!(validate_file_uri("file:///a%20b%23%25%E9%9B%AA").is_ok());
}

#[test]
fn windows_drop_effect_reads_dword_without_interpreting_allocation_slack() {
    use quickthorn_platform::clipboard::decode_drop_effect;
    assert!(!decode_drop_effect(&[1, 0, 0, 0, 9, 9, 9, 9]).unwrap());
    assert!(decode_drop_effect(&[2, 0, 0, 0, 9, 9, 9, 9]).unwrap());
    assert!(decode_drop_effect(&[2, 0]).is_err());
    assert!(decode_drop_effect(&[4, 0, 0, 0]).is_err());
}

#[test]
fn windows_drop_effect_accepts_explorer_copy_with_link_option() {
    use quickthorn_platform::clipboard::decode_drop_effect;
    assert!(!decode_drop_effect(&5u32.to_le_bytes()).unwrap());
    assert!(decode_drop_effect(&3u32.to_le_bytes()).is_err());
    assert!(decode_drop_effect(&6u32.to_le_bytes()).is_err());
}
