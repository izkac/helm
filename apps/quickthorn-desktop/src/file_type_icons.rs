//! Themed file-type icons, from the platform port to the webview.
//!
//! The pane's icon controller (`frontend/src/panel/fileTypeIcons.ts`) enriches
//! its bounded visible window one *type* at a time, never one file at a time,
//! and calls [`resolve_file_type_icons`] through
//! `frontend/src/panel/fileTypeIconCatalog.ts`. Nothing here is keyed by a
//! path and nothing here touches the filesystem: each request carries the type
//! key the frontend already deduplicated on plus one real listing *name* of
//! that type, and `quickthorn_platform`'s port derives the content type from that
//! name as text.
//!
//! Bytes cross, not paths: the webview cannot read theme directories, so a
//! resolved icon becomes a `data:` URL an `<img>` can render directly.
//!
//! "This type has no themed icon" and "this system has no icon theme" are both
//! ordinary answers here, not errors — the row keeps Quickthorn's bundled artwork and
//! the user is told nothing. The only error this module can produce is Quickthorn's
//! own batch bound, which the frontend never crosses.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex, OnceLock,
};

use quickthorn_platform::file_type_icons::{
    embedded::{
        EmbeddedFileIconCache, EmbeddedIconAnswer, EmbeddedIconKey, EmbeddedIconWorker,
        OsEmbeddedFileIcons,
    },
    EntryKind, FileTypeIconCache, IconAnswer, IconFormat, IconSize, OsFileTypeIcons, ThemedIcon,
};
use serde::{Deserialize, Serialize};

/// Most distinct types one call may ask for.
///
/// The frontend's own batch is `ICON_BATCH_SIZE` (16); this is the bound Quickthorn
/// enforces on its own side so a frontend bug cannot turn one IPC call into an
/// unbounded run of theme lookups.
pub const MAX_ICON_BATCH: usize = 32;

/// Most allowlisted per-file embedded icon entries one IPC call may ask for.
pub const MAX_EMBEDDED_ICON_BATCH: usize = 16;

/// One local entry whose embedded icon the frontend asks to resolve.
///
/// Carries only a single-component listing name plus already-loaded metadata;
/// the owning directory OS path is projected on the backend from `(tab, generation)`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct EmbeddedFileIconRequest {
    pub key: String,
    pub name: String,
    pub size: u64,
    #[serde(default)]
    pub mtime: Option<i64>,
    #[serde(default)]
    pub is_dir: bool,
}

/// One type to resolve: the frontend's dedupe key, and one listing name of
/// that type for the platform to derive the content type from.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FileTypeIconRequest {
    /// Opaque to this module — whatever the frontend keys its rows by.
    pub key: String,
    /// A real name from the listing. Only its final component is read, as
    /// text; it is never opened, stat-ed or resolved on disk.
    pub name: String,
    /// Kind already present in the listing. Older callers omit this for files.
    #[serde(default)]
    pub is_dir: bool,
}

/// One themed icon, keyed by the request that asked for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResolvedFileTypeIcon {
    /// The key the frontend asked under.
    pub key: String,
    /// A `data:` URL an `<img>` can render.
    pub src: String,
}

/// Quickthorn's own bound, refused before the platform is asked.
///
/// Deliberately *not* the shape an unavailable theme takes: a missing icon
/// theme is an ordinary empty answer, while this is a caller error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, thiserror::Error)]
#[error("{message}")]
pub struct FileTypeIconRefusal {
    /// Quickthorn's own reason, shown to no one — the frontend keeps bundled art.
    pub message: String,
}

/// Resolve one bounded batch against `cache`.
///
/// Injectable so tests can assert exactly which content types and sizes reached
/// the platform. Types the theme cannot answer are simply absent from the
/// result; a theme that cannot be asked at all ends the batch early with
/// whatever was already resolved, and is not an error.
pub(crate) fn resolve_batch(
    cache: &FileTypeIconCache,
    requests: &[FileTypeIconRequest],
    size_px: u32,
) -> Result<Vec<ResolvedFileTypeIcon>, FileTypeIconRefusal> {
    if requests.len() > MAX_ICON_BATCH {
        return Err(FileTypeIconRefusal {
            message: format!(
                "{} file types asked for at once; Quickthorn resolves at most {MAX_ICON_BATCH} per call",
                requests.len()
            ),
        });
    }
    let size = IconSize::clamped(size_px);
    let mut resolved = Vec::with_capacity(requests.len());
    for request in requests {
        if request.key.is_empty() || request.name.is_empty() {
            continue;
        }
        let kind = if request.is_dir {
            EntryKind::Directory
        } else {
            EntryKind::File
        };
        match cache.icon_for(&request.name, kind, size) {
            Ok(IconAnswer::Icon(icon)) => {
                if let Some(src) = data_url(&icon) {
                    resolved.push(ResolvedFileTypeIcon {
                        key: request.key.clone(),
                        src,
                    });
                }
            }
            Ok(IconAnswer::None) => {}
            // The theme is unavailable, not silent about one type: asking for
            // the rest of the batch would repeat the same bounded native call
            // for every remaining type and get the same answer.
            Err(_) => break,
        }
    }
    Ok(resolved)
}

/// The `data:` URL for a resolved icon. Malformed native pixels keep the
/// bundled fallback; valid RGBA pixels are encoded off the UI/listing path.
fn data_url(icon: &ThemedIcon) -> Option<String> {
    encode_icon_data_url(icon.format, &icon.data)
}

fn encode_icon_data_url(format: IconFormat, raw: &[u8]) -> Option<String> {
    let png;
    let (mime, data) = match format {
        IconFormat::Svg => ("image/svg+xml", raw),
        IconFormat::Png => ("image/png", raw),
        IconFormat::Rgba8 { width, height } => {
            // Validate before allocating or entering the encoder. Native
            // adapters cannot introduce an oversized or inconsistent image.
            let max = quickthorn_platform::file_type_icons::MAX_ICON_PX;
            if width == 0 || height == 0 || width > max || height > max {
                return None;
            }
            let expected = usize::try_from(width)
                .ok()?
                .checked_mul(usize::try_from(height).ok()?)?
                .checked_mul(4)?;
            if raw.len() != expected {
                return None;
            }
            let mut bytes = Vec::new();
            let mut encoder = png::Encoder::new(&mut bytes, width, height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().ok()?;
            writer.write_image_data(raw).ok()?;
            writer.finish().ok()?;
            png = bytes;
            ("image/png", png.as_slice())
        }
    };
    Some(format!("data:{mime};base64,{}", base64(data)))
}

const BASE64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard base64 with padding (RFC 4648 §4).
///
/// Written here rather than pulled in as a dependency: this is the only place
/// in the workspace that needs it, and it is eight lines against a well-known
/// specification with published test vectors.
fn base64(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).copied().map_or(0, u32::from);
        let b2 = chunk.get(2).copied().map_or(0, u32::from);
        let packed = (b0 << 16) | (b1 << 8) | b2;
        // 3 bytes carry 4 symbols, 2 bytes carry 3, 1 byte carries 2; the
        // remainder of the quantum is padding.
        let symbols = chunk.len() + 1;
        for shift in [18, 12, 6, 0].into_iter().take(symbols) {
            out.push(char::from(
                BASE64_ALPHABET[((packed >> shift) & 0x3f) as usize],
            ));
        }
        for _ in symbols..4 {
            out.push('=');
        }
    }
    out
}

/// The process-wide cache in front of the running system's icon theme.
///
/// One cache, not one per window: the whole point of keying on type is that
/// every pane in every window asks the same small set of questions.
fn shared_cache() -> &'static FileTypeIconCache {
    static CACHE: OnceLock<FileTypeIconCache> = OnceLock::new();
    CACHE.get_or_init(|| FileTypeIconCache::new(Arc::new(OsFileTypeIcons::default())))
}

fn is_single_normal_component(name: &str) -> bool {
    if name.is_empty() || name.contains('\0') || name.contains('/') || name.contains('\\') {
        return false;
    }
    let mut components = Path::new(name).components();
    matches!(components.next(), Some(std::path::Component::Normal(_)))
        && components.next().is_none()
}

/// Resolve one bounded batch of per-file embedded icons against `worker`.
pub(crate) fn resolve_embedded_batch(
    worker: &EmbeddedIconWorker,
    dir_os_path: Option<&Path>,
    requests: &[EmbeddedFileIconRequest],
    size_px: u32,
    cancel: &Arc<AtomicBool>,
) -> Result<Vec<ResolvedFileTypeIcon>, FileTypeIconRefusal> {
    if requests.len() > MAX_EMBEDDED_ICON_BATCH {
        return Err(FileTypeIconRefusal {
            message: format!(
                "{} embedded icons asked for at once; Quickthorn resolves at most {MAX_EMBEDDED_ICON_BATCH} per call",
                requests.len()
            ),
        });
    }
    let Some(dir) = dir_os_path else {
        return Ok(Vec::new());
    };
    let size = IconSize::clamped(size_px);
    let mut resolved = Vec::with_capacity(requests.len());
    for request in requests {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if request.key.is_empty() || !is_single_normal_component(&request.name) {
            continue;
        }
        let kind = if request.is_dir {
            EntryKind::Directory
        } else {
            EntryKind::File
        };
        if !worker.cache().is_allowlisted(&request.name, kind) {
            continue;
        }
        let key = EmbeddedIconKey::new(
            dir.join(&request.name),
            kind,
            request.size,
            request.mtime,
            size,
        );
        match worker.resolve_one(&key, cancel) {
            Ok(EmbeddedIconAnswer::Icon(icon)) => {
                if let Some(src) = encode_icon_data_url(icon.format, &icon.data) {
                    resolved.push(ResolvedFileTypeIcon {
                        key: request.key.clone(),
                        src,
                    });
                }
            }
            Ok(EmbeddedIconAnswer::None) => {}
            Err(_) => break,
        }
    }
    Ok(resolved)
}

fn shared_embedded_worker() -> &'static EmbeddedIconWorker {
    static WORKER: OnceLock<EmbeddedIconWorker> = OnceLock::new();
    WORKER.get_or_init(|| {
        let cache = Arc::new(EmbeddedFileIconCache::new(Arc::new(
            OsEmbeddedFileIcons::default(),
        )));
        EmbeddedIconWorker::new(cache)
    })
}

type TabCancelMap = Mutex<HashMap<u64, Arc<AtomicBool>>>;

/// Supersede any prior embedded-icon batch for `tab` (whether from a previous
/// generation or an earlier scroll viewport in the same generation) and return
/// a fresh cancellation token for the accepted live batch.
///
/// Must be called *only after* verifying `(tab, generation)` is still live so a
/// stale concurrent request can never cancel the active directory's batch.
fn supersede_tab_cancel_token(map: &TabCancelMap, tab: u64) -> Arc<AtomicBool> {
    let mut guard = map.lock().unwrap_or_else(|p| p.into_inner());
    let next = Arc::new(AtomicBool::new(false));
    if let Some(previous) = guard.insert(tab, Arc::clone(&next)) {
        previous.store(true, Ordering::Relaxed);
    }
    next
}

fn shared_tab_cancel_map() -> &'static TabCancelMap {
    static TOKENS: OnceLock<TabCancelMap> = OnceLock::new();
    TOKENS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Resolve per-file embedded icons for a bounded batch of visible allowlisted
/// entries in a live local directory tab.
#[tauri::command]
pub async fn resolve_embedded_file_icons(
    state: tauri::State<'_, crate::state::ShellState>,
    tab: u64,
    generation: u64,
    requests: Vec<EmbeddedFileIconRequest>,
    size_px: u32,
) -> Result<Vec<ResolvedFileTypeIcon>, FileTypeIconRefusal> {
    if requests.len() > MAX_EMBEDDED_ICON_BATCH {
        return Err(FileTypeIconRefusal {
            message: format!(
                "{} embedded icons asked for at once; Quickthorn resolves at most {MAX_EMBEDDED_ICON_BATCH} per call",
                requests.len()
            ),
        });
    }
    let dir_os_path = state.local_tab_directory_os_path(tab, generation);
    if dir_os_path.is_none() {
        // Stale generation or non-local tab: return empty without cancelling
        // whatever live batch the tab is currently running.
        return Ok(Vec::new());
    }
    let cancel = supersede_tab_cancel_token(shared_tab_cancel_map(), tab);
    tauri::async_runtime::spawn_blocking(move || {
        resolve_embedded_batch(
            shared_embedded_worker(),
            dir_os_path.as_deref(),
            &requests,
            size_px,
            &cancel,
        )
    })
    .await
    .unwrap_or_else(|error| {
        Err(FileTypeIconRefusal {
            message: format!("the embedded icon request ended without an answer: {error}"),
        })
    })
}

/// Resolve themed icons for a bounded batch of file types.
///
/// Called by `frontend/src/panel/fileTypeIconCatalog.ts`'s `resolveThemed`,
/// which is the pane icon controller's themed channel. An empty result is
/// ordinary: every row it does not answer keeps Quickthorn's bundled artwork.
#[tauri::command]
pub async fn resolve_file_type_icons(
    requests: Vec<FileTypeIconRequest>,
    size_px: u32,
) -> Result<Vec<ResolvedFileTypeIcon>, FileTypeIconRefusal> {
    // Theme lookups read files; the port bounds them, but they still must not
    // run on the webview's thread.
    tauri::async_runtime::spawn_blocking(move || resolve_batch(shared_cache(), &requests, size_px))
        .await
        .unwrap_or_else(|error| {
            Err(FileTypeIconRefusal {
                message: format!("the icon request ended without an answer: {error}"),
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use quickthorn_platform::file_type_icons::{
        ContentType, FakeFileTypeIcons, FileTypeIconSource,
    };

    const SIZE_PX: u32 = 48;

    fn request(key: &str, name: &str) -> FileTypeIconRequest {
        FileTypeIconRequest {
            key: key.to_owned(),
            name: name.to_owned(),
            is_dir: false,
        }
    }

    fn cache_over(fake: Arc<FakeFileTypeIcons>) -> FileTypeIconCache {
        let source: Arc<dyn FileTypeIconSource> = fake;
        FileTypeIconCache::new(source)
    }

    #[test]
    fn the_name_the_frontend_sent_is_what_the_platform_derives_the_type_from() {
        let fake = Arc::new(FakeFileTypeIcons::available().with_icon(
            "test/rs",
            "text-rust",
            IconFormat::Svg,
            b"<svg/>".to_vec(),
        ));
        let cache = cache_over(Arc::clone(&fake));

        let resolved = resolve_batch(&cache, &[request("rs", "src/main.rs")], SIZE_PX)
            .expect("a batch inside Quickthorn's bound is not refused");

        assert_eq!(
            fake.resolved(),
            vec![(ContentType::new("test/rs"), SIZE_PX)],
            "exactly one type, at the requested size, reached the platform"
        );
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].key, "rs");
    }

    #[test]
    fn a_directory_request_uses_its_loaded_kind_instead_of_its_filename_suffix() {
        let fake = Arc::new(
            FakeFileTypeIcons::available()
                .with_icon(
                    "inode/directory",
                    "folder",
                    IconFormat::Svg,
                    b"<svg>folder</svg>".to_vec(),
                )
                .with_icon(
                    "test/rs",
                    "rust-file",
                    IconFormat::Svg,
                    b"<svg>file</svg>".to_vec(),
                ),
        );
        let directory: FileTypeIconRequest = serde_json::from_value(serde_json::json!({
            "key": "/directory", "name": "missing-unreadable-directory.rs", "is_dir": true
        }))
        .expect("directory request decodes");
        let cache = cache_over(Arc::clone(&fake));
        let result =
            resolve_batch(&cache, &[directory], SIZE_PX).expect("bounded directory request");
        assert_eq!(
            fake.resolved(),
            vec![(ContentType::new("inode/directory"), SIZE_PX)]
        );
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].key, "/directory");
        let legacy: FileTypeIconRequest = serde_json::from_value(serde_json::json!({
            "key": "rs", "name": "main.rs"
        }))
        .expect("omitted kind remains an ordinary file");
        resolve_batch(&cache, &[legacy], SIZE_PX).expect("legacy request");
        assert_eq!(
            fake.resolved().last(),
            Some(&(ContentType::new("test/rs"), SIZE_PX))
        );
    }

    #[test]
    fn an_svg_icon_crosses_as_a_base64_svg_data_url() {
        let fake = Arc::new(FakeFileTypeIcons::available().with_icon(
            "test/rs",
            "text-rust",
            IconFormat::Svg,
            b"<svg/>".to_vec(),
        ));
        let cache = cache_over(fake);

        let resolved = resolve_batch(&cache, &[request("rs", "main.rs")], SIZE_PX)
            .expect("a batch inside Quickthorn's bound is not refused");

        assert_eq!(
            resolved,
            vec![ResolvedFileTypeIcon {
                key: "rs".to_owned(),
                // `printf '<svg/>' | base64`
                src: "data:image/svg+xml;base64,PHN2Zy8+".to_owned(),
            }]
        );
    }

    #[test]
    fn a_png_icon_crosses_as_a_base64_png_data_url() {
        let fake = Arc::new(FakeFileTypeIcons::available().with_icon(
            "test/png",
            "image-png",
            IconFormat::Png,
            b"\x89PNG\r\n\x1a\n".to_vec(),
        ));
        let cache = cache_over(fake);

        let resolved = resolve_batch(&cache, &[request("png", "logo.png")], SIZE_PX)
            .expect("a batch inside Quickthorn's bound is not refused");

        assert_eq!(
            resolved,
            vec![ResolvedFileTypeIcon {
                key: "png".to_owned(),
                // `printf '\x89PNG\r\n\x1a\n' | base64`
                src: "data:image/png;base64,iVBORw0KGgo=".to_owned(),
            }]
        );
    }

    #[test]
    fn windows_rgba_icons_cross_as_png_preserving_dimensions_and_alpha() {
        use base64::Engine;
        // Non-square, distinct colour/alpha samples catch transposition and
        // accidental premultiplication or alpha stripping.
        let pixels = vec![
            255, 0, 17, 0, 0, 255, 33, 64, 41, 52, 255, 128, 77, 88, 99, 192, 111, 122, 133, 254,
            144, 155, 166, 255,
        ];
        let fake = Arc::new(FakeFileTypeIcons::available().with_icon(
            "test/ico",
            "image-ico",
            IconFormat::Rgba8 {
                width: 2,
                height: 3,
            },
            pixels.clone(),
        ));
        let cache = cache_over(fake);
        let resolved = resolve_batch(&cache, &[request("ico", "favicon.ico")], SIZE_PX)
            .expect("valid raw pixels must be delivered");
        assert_eq!(
            resolved.len(),
            1,
            "Windows RGBA must not silently fall back"
        );
        let encoded = resolved[0]
            .src
            .strip_prefix("data:image/png;base64,")
            .expect("the webview needs a PNG data URL");
        let png = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .expect("valid base64");
        let mut reader = png::Decoder::new(std::io::Cursor::new(png))
            .read_info()
            .expect("valid PNG header");
        let mut decoded = vec![0; reader.output_buffer_size().expect("bounded image")];
        let info = reader.next_frame(&mut decoded).expect("valid PNG pixels");
        assert_eq!((info.width, info.height), (2, 3));
        assert_eq!(info.color_type, png::ColorType::Rgba);
        assert_eq!(&decoded[..info.buffer_size()], pixels.as_slice());
    }

    #[test]
    fn malformed_windows_rgba_icons_fall_back_without_panicking() {
        for (width, height, data) in [
            (0, 1, vec![]),
            (1, 0, vec![]),
            (1, 1, vec![1, 2, 3]),
            (1, 1, vec![1, 2, 3, 4, 5]),
            (u32::MAX, u32::MAX, vec![]),
            (
                quickthorn_platform::file_type_icons::MAX_ICON_PX + 1,
                1,
                vec![0; (quickthorn_platform::file_type_icons::MAX_ICON_PX as usize + 1) * 4],
            ),
        ] {
            let fake = Arc::new(FakeFileTypeIcons::available().with_icon(
                "test/ico",
                "image-ico",
                IconFormat::Rgba8 { width, height },
                data,
            ));
            let resolved =
                resolve_batch(&cache_over(fake), &[request("ico", "invalid.ico")], SIZE_PX)
                    .expect("malformed artwork is ordinary fallback");
            assert!(
                resolved.is_empty(),
                "malformed {width}x{height} was delivered"
            );
        }
    }

    #[test]
    fn a_type_the_theme_cannot_answer_is_absent_rather_than_an_error() {
        let fake = Arc::new(
            FakeFileTypeIcons::available()
                .without_icon("test/xyz")
                .with_icon("test/rs", "text-rust", IconFormat::Svg, b"<svg/>".to_vec()),
        );
        let cache = cache_over(fake);

        let resolved = resolve_batch(
            &cache,
            &[request("xyz", "a.xyz"), request("rs", "b.rs")],
            SIZE_PX,
        )
        .expect("an unanswered type is ordinary, not a refusal");

        assert_eq!(
            resolved
                .iter()
                .map(|icon| icon.key.as_str())
                .collect::<Vec<_>>(),
            vec!["rs"]
        );
    }

    #[test]
    fn a_system_with_no_icon_theme_answers_nothing_and_reports_no_error() {
        let fake = Arc::new(FakeFileTypeIcons::unavailable("no icon theme on this seat"));
        let cache = cache_over(fake);

        let resolved = resolve_batch(&cache, &[request("rs", "main.rs")], SIZE_PX)
            .expect("an unavailable theme is ordinary operation, not an error");

        assert!(resolved.is_empty());
    }

    #[test]
    fn an_unavailable_theme_ends_the_batch_instead_of_asking_every_remaining_type() {
        let fake = Arc::new(FakeFileTypeIcons::unavailable("no icon theme on this seat"));
        let cache = cache_over(Arc::clone(&fake));

        let requests: Vec<FileTypeIconRequest> = (0..MAX_ICON_BATCH)
            .map(|i| request(&format!("t{i}"), &format!("f{i}.t{i}")))
            .collect();
        let resolved = resolve_batch(&cache, &requests, SIZE_PX).expect("still ordinary operation");

        assert!(resolved.is_empty());
        assert!(
            fake.resolved().is_empty(),
            "an unavailable platform records nothing: {:?}",
            fake.resolved()
        );
    }

    #[test]
    fn an_oversized_batch_is_refused_before_the_platform_is_asked() {
        let fake = Arc::new(FakeFileTypeIcons::available().with_icon(
            "test/rs",
            "text-rust",
            IconFormat::Svg,
            b"<svg/>".to_vec(),
        ));
        let cache = cache_over(Arc::clone(&fake));
        let requests: Vec<FileTypeIconRequest> = (0..=MAX_ICON_BATCH)
            .map(|i| request("rs", &format!("f{i}.rs")))
            .collect();

        let error = resolve_batch(&cache, &requests, SIZE_PX)
            .expect_err("Quickthorn's own bound refuses before asking");

        assert!(
            error.message.contains(&MAX_ICON_BATCH.to_string()),
            "{error:?}"
        );
        assert!(
            fake.resolved().is_empty(),
            "a refusal must not have asked the platform: {:?}",
            fake.resolved()
        );
    }

    #[test]
    fn a_request_with_no_key_or_no_name_never_reaches_the_platform() {
        let fake = Arc::new(FakeFileTypeIcons::available().with_icon(
            "test/rs",
            "text-rust",
            IconFormat::Svg,
            b"<svg/>".to_vec(),
        ));
        let cache = cache_over(Arc::clone(&fake));

        let resolved = resolve_batch(
            &cache,
            &[
                request("", "main.rs"),
                request("rs", ""),
                request("rs", "main.rs"),
            ],
            SIZE_PX,
        )
        .expect("a batch inside Quickthorn's bound is not refused");

        assert_eq!(resolved.len(), 1);
        assert_eq!(
            fake.resolved(),
            vec![(ContentType::new("test/rs"), SIZE_PX)],
            "only the well-formed request reached the platform"
        );
    }

    #[test]
    fn base64_matches_the_rfc_4648_test_vectors() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foob"), "Zm9vYg==");
        assert_eq!(base64(b"fooba"), "Zm9vYmE=");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn base64_encodes_every_byte_value_without_dropping_or_reordering_one() {
        let all: Vec<u8> = (0..=255u8).collect();
        let encoded = base64(&all);
        assert_eq!(encoded.len(), 344, "256 bytes pad to 344 characters");
        assert!(encoded.ends_with("/P3+/w=="), "{encoded}");
        assert!(
            encoded.starts_with("AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8gISIjJCUmJygpKissLS4v")
        );
    }

    fn embedded_req(key: &str, name: &str) -> EmbeddedFileIconRequest {
        EmbeddedFileIconRequest {
            key: key.to_owned(),
            name: name.to_owned(),
            size: 1024,
            mtime: Some(1_700_000_000),
            is_dir: false,
        }
    }

    #[test]
    fn embedded_batch_resolves_valid_local_exe_and_encodes_rgba_to_png() {
        use quickthorn_platform::file_type_icons::embedded::FakeEmbeddedFileIcons;
        let dir = std::path::PathBuf::from(r"C:\Apps");
        let exe_path = dir.join("AppLauncher.exe");
        let pixels = vec![10, 20, 30, 255, 40, 50, 60, 128];
        let fake = Arc::new(FakeEmbeddedFileIcons::available().with_icon(
            &exe_path,
            IconFormat::Rgba8 {
                width: 2,
                height: 1,
            },
            pixels,
        ));
        let worker = EmbeddedIconWorker::new(Arc::new(EmbeddedFileIconCache::new(fake.clone())));
        let cancel = Arc::new(AtomicBool::new(false));

        let resolved = resolve_embedded_batch(
            &worker,
            Some(&dir),
            &[embedded_req("k1", "AppLauncher.exe")],
            SIZE_PX,
            &cancel,
        )
        .expect("bounded embedded batch must succeed");

        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].key, "k1");
        assert!(resolved[0].src.starts_with("data:image/png;base64,"));
        assert_eq!(fake.extracted().len(), 1);
    }

    #[test]
    fn embedded_batch_refuses_oversized_batch_and_blocks_path_traversal_and_stale_dir() {
        use quickthorn_platform::file_type_icons::embedded::FakeEmbeddedFileIcons;
        let dir = std::path::PathBuf::from(r"C:\Apps");
        let fake = Arc::new(FakeEmbeddedFileIcons::available().with_icon(
            dir.join("ok.exe"),
            IconFormat::Png,
            b"\x89PNG".to_vec(),
        ));
        let worker = EmbeddedIconWorker::new(Arc::new(EmbeddedFileIconCache::new(fake.clone())));
        let cancel = Arc::new(AtomicBool::new(false));

        // Oversized batch refused before asking worker.
        let oversized: Vec<_> = (0..=MAX_EMBEDDED_ICON_BATCH)
            .map(|i| embedded_req(&format!("k{i}"), "ok.exe"))
            .collect();
        let err = resolve_embedded_batch(&worker, Some(&dir), &oversized, SIZE_PX, &cancel)
            .expect_err("oversized embedded batch must be refused");
        assert!(err.message.contains(&MAX_EMBEDDED_ICON_BATCH.to_string()));
        assert!(fake.extracted().is_empty());

        // Stale / non-local directory returns empty without touching worker.
        let stale = resolve_embedded_batch(
            &worker,
            None,
            &[embedded_req("k1", "ok.exe")],
            SIZE_PX,
            &cancel,
        )
        .expect("stale directory is ordinary empty result");
        assert!(stale.is_empty());
        assert!(fake.extracted().is_empty());

        // Traversal names and separators are silently dropped; valid sibling resolves.
        let mixed = vec![
            embedded_req("t1", r"..\evil.exe"),
            embedded_req("t2", "sub/evil.exe"),
            embedded_req("t3", r"sub\evil.exe"),
            embedded_req("t4", r"C:\evil.exe"),
            embedded_req("t5", "bad\0.exe"),
            embedded_req("t6", ".."),
            embedded_req("ok", "ok.exe"),
        ];
        let resolved = resolve_embedded_batch(&worker, Some(&dir), &mixed, SIZE_PX, &cancel)
            .expect("mixed batch succeeds for safe entry");
        assert_eq!(
            resolved.iter().map(|r| r.key.as_str()).collect::<Vec<_>>(),
            vec!["ok"]
        );
        assert_eq!(fake.extracted().len(), 1);
    }

    #[test]
    fn supersede_tab_cancel_token_cancels_previous_batch_for_same_tab_only() {
        let map: TabCancelMap = Mutex::new(HashMap::new());
        let tab1_first = supersede_tab_cancel_token(&map, 1);
        let tab2_first = supersede_tab_cancel_token(&map, 2);
        assert!(!tab1_first.load(Ordering::Relaxed));
        assert!(!tab2_first.load(Ordering::Relaxed));

        // Successor batch for tab 1 (e.g., scroll within same generation or nav)
        // cancels tab 1's previous batch without touching tab 2.
        let tab1_second = supersede_tab_cancel_token(&map, 1);
        assert!(tab1_first.load(Ordering::Relaxed));
        assert!(!tab1_second.load(Ordering::Relaxed));
        assert!(!tab2_first.load(Ordering::Relaxed));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_live_embedded_exe_and_noassoc_fallback_encode_through_bridge() {
        let windir = std::env::var_os("WINDIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"));
        let exe_name = if windir.join("explorer.exe").is_file() {
            "explorer.exe"
        } else {
            "notepad.exe"
        };
        let meta = std::fs::metadata(windir.join(exe_name)).expect("system exe metadata");

        let type_cache = FileTypeIconCache::new(Arc::new(OsFileTypeIcons::default()));
        let generic_exe = resolve_batch(&type_cache, &[request("exe", exe_name)], SIZE_PX)
            .expect("generic exe lookup");
        let unregistered = resolve_batch(
            &type_cache,
            &[request("__quickthorn_unreg__", "blob.__quickthorn_unreg__")],
            SIZE_PX,
        )
        .expect("unregistered lookup");
        assert!(
            unregistered.is_empty(),
            "unregistered Windows extension must fall back to Quickthorn bundled artwork"
        );

        let worker = EmbeddedIconWorker::new(Arc::new(EmbeddedFileIconCache::new(Arc::new(
            OsEmbeddedFileIcons::default(),
        ))));
        let cancel = Arc::new(AtomicBool::new(false));
        let embedded = resolve_embedded_batch(
            &worker,
            Some(&windir),
            &[EmbeddedFileIconRequest {
                key: "emb".to_owned(),
                name: exe_name.to_owned(),
                size: meta.len(),
                mtime: None,
                is_dir: false,
            }],
            SIZE_PX,
            &cancel,
        )
        .expect("embedded exe batch");
        assert_eq!(embedded.len(), 1);
        assert!(embedded[0].src.starts_with("data:image/png;base64,"));
        if let Some(generic) = generic_exe.first() {
            assert_ne!(
                embedded[0].src, generic.src,
                "embedded {exe_name} icon must differ from generic .exe type icon"
            );
        }
    }
}
