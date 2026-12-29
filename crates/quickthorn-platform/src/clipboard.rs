//! Bounded native clipboard payloads and single-use Cut accounting (ADR-0096).
use serde::{Deserialize, Serialize};
use std::path::{Component, Path};

pub const MAX_FILES: usize = 16_384;
pub const MAX_BYTES: usize = 8 * 1024 * 1024;
pub const PRIVATE_TARGET: &str = "application/x-quickthorn-file-offer";
pub type Result<T> = std::result::Result<T, String>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Files {
    pub paths: Vec<String>,
    pub cut: bool,
}
impl Files {
    pub fn new(paths: Vec<String>, cut: bool) -> Result<Self> {
        if paths.is_empty() {
            return Err("The clipboard contains no files".into());
        }
        if paths.len() > MAX_FILES {
            return Err("Too many clipboard files; choose a smaller batch".into());
        }
        let mut bytes = 0usize;
        for path in &paths {
            bytes = bytes.saturating_add(path.len()).saturating_add(1);
            if bytes > MAX_BYTES {
                return Err("Clipboard data is too large; choose a smaller batch".into());
            }
            let parsed = Path::new(path);
            if path.contains('\0')
                || !parsed.is_absolute()
                || parsed
                    .components()
                    .any(|part| matches!(part, Component::CurDir | Component::ParentDir))
                || path
                    .split(std::path::MAIN_SEPARATOR)
                    .any(|part| part == "." || part == "..")
            {
                return Err(
                    "Clipboard files must be exact absolute OS paths without NUL or dot segments"
                        .into(),
                );
            }
        }
        Ok(Self { paths, cut })
    }
}

pub fn validate_text(text: &str) -> Result<()> {
    if text.len() > MAX_BYTES {
        return Err("Clipboard text is too large; choose a smaller batch".into());
    }
    if text.contains('\0') {
        return Err("Clipboard text contains NUL".into());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub fn encode_uris(files: &Files) -> Result<String> {
    use gio::prelude::FileExt;
    let mut list = String::new();
    for path in &files.paths {
        let uri = gio::File::for_path(path).uri();
        // URI list and GNOME list both carry the same encoded paths.
        if list
            .len()
            .saturating_add(uri.len())
            .saturating_add(2)
            .saturating_mul(2)
            .saturating_add(256)
            > MAX_BYTES
        {
            return Err("Encoded clipboard data is too large; choose a smaller batch".into());
        }
        list.push_str(&uri);
        list.push_str("\r\n");
    }
    Ok(list)
}

/// Refuse malformed URI text before an OS URL constructor can normalize it.
pub fn validate_file_uri(uri: &str) -> Result<()> {
    if uri.len() > MAX_BYTES {
        return Err("Clipboard URI is too large; choose a smaller batch".into());
    }
    if !(uri.starts_with("file:///") || uri.starts_with("file://localhost/"))
        || uri
            .bytes()
            .any(|b| b <= 32 || b == 127 || b == b'?' || b == b'#')
    {
        return Err(
            "Clipboard contains an invalid or non-local file URI; copy files locally first".into(),
        );
    }
    let mut bytes = uri.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%'
            && !(bytes.next().is_some_and(|b| b.is_ascii_hexdigit())
                && bytes.next().is_some_and(|b| b.is_ascii_hexdigit()))
        {
            return Err("Clipboard contains an invalid percent escape".into());
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub fn decode_uris(data: &[u8], cut: bool) -> Result<Files> {
    if data.len() > MAX_BYTES {
        return Err("Clipboard data is too large; choose a smaller batch".into());
    }
    let text = std::str::from_utf8(data).map_err(|_| "Clipboard data is not exact UTF-8")?;
    let mut paths = Vec::new();
    for uri in text
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
    {
        if paths.len() == MAX_FILES {
            return Err("Too many clipboard files; choose a smaller batch".into());
        }
        validate_file_uri(uri)?;
        let (path, host) = glib::filename_from_uri(uri).map_err(|e| e.to_string())?;
        if host.is_some_and(|host| host.as_str() != "localhost") {
            return Err("Remote clipboard URI is not an OS-mounted path".into());
        }
        paths.push(
            path.to_str()
                .ok_or("Clipboard filename is not exact UTF-8")?
                .to_owned(),
        );
    }
    Files::new(paths, cut)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadDecision {
    Available,
    Consumed(u64),
}
#[derive(Debug, Clone, PartialEq, Eq)]
struct Observed {
    epoch: u64,
    cut: bool,
    owned: Option<String>,
}
#[derive(Debug, Clone)]
struct Consumed {
    offer: Observed,
    job: u64,
}
#[derive(Debug, Default)]
pub struct CutTracker {
    next: u64,
    pending: Option<(u64, Option<Observed>)>,
    consumed: Option<Consumed>,
    staged: Option<Observed>,
    scope: Option<u64>,
    revision: u64,
}
impl CutTracker {
    pub fn begin(&mut self) -> Result<u64> {
        if self.pending.is_some() {
            return Err("A clipboard action is already pending".into());
        }
        self.next = self.next.wrapping_add(1);
        self.pending = Some((self.next, None));
        Ok(self.next)
    }
    pub fn observe(
        &mut self,
        lease: u64,
        epoch: u64,
        cut: bool,
        owned: Option<String>,
    ) -> Result<ReadDecision> {
        if self.pending.as_ref().map(|p| p.0) != Some(lease) {
            return Err("Clipboard request expired".into());
        }
        if let Some(consumed) = &self.consumed {
            if cut && consumed.offer.epoch == epoch && consumed.offer.owned == owned {
                let job = consumed.job;
                self.pending = None;
                return Ok(ReadDecision::Consumed(job));
            }
        }
        self.pending = Some((lease, Some(Observed { epoch, cut, owned })));
        Ok(ReadDecision::Available)
    }
    pub fn finish(&mut self, lease: u64, job: Option<u64>) -> Result<()> {
        if self.pending.as_ref().map(|p| p.0) != Some(lease) {
            return Err("Clipboard request expired".into());
        }
        if let Some((_, Some(offer))) = self.pending.take() {
            if self.staged.as_ref() != Some(&offer) {
                self.consumed = None;
                self.scope = None;
            }
            self.staged = offer.cut.then_some(offer.clone());
            self.revision = self.revision.wrapping_add(1);
            if let Some(job) = job.filter(|_| offer.cut) {
                self.consumed = Some(Consumed { offer, job });
            }
        }
        Ok(())
    }
    pub fn clear_candidate(&self, epoch: u64, token: Option<&str>) -> Option<u64> {
        self.consumed
            .as_ref()
            .filter(|c| {
                c.offer.epoch == epoch && token.is_some() && c.offer.owned.as_deref() == token
            })
            .map(|c| c.job)
    }

    /// Whether the staged Cut offer has been replaced, even before Paste.
    /// No tracked offer means there is no pending ownership to invalidate.
    pub fn offer_lost(&self, epoch: u64, token: Option<&str>) -> bool {
        self.staged
            .as_ref()
            .is_some_and(|offer| offer.epoch != epoch || offer.owned.as_deref() != token)
    }

    /// Bind the caller's offer token after a successful native write. Reads
    /// never invent a token; observing another owner retires the old binding.
    pub fn bind_written_offer(&mut self, scope: Option<u64>) {
        self.scope = scope.filter(|_| self.staged.is_some());
    }

    /// No polling is needed without a staged Cut. An active native action
    /// owns the observation until it finishes, so polling waits for it.
    pub fn reconciliation_snapshot(&self) -> Option<(u64, Option<u64>)> {
        (self.pending.is_none() && self.staged.is_some()).then_some((self.revision, self.scope))
    }

    pub fn is_current(&self, revision: u64) -> bool {
        self.reconciliation_snapshot()
            .is_some_and(|snapshot| snapshot.0 == revision)
    }

    pub fn retire(&mut self, revision: u64) -> bool {
        if !self.is_current(revision) {
            return false;
        }
        self.staged = None;
        self.consumed = None;
        self.scope = None;
        self.revision = self.revision.wrapping_add(1);
        true
    }
}

#[derive(Debug, Deserialize)]
pub enum Write {
    Files(Files),
    Text(String),
}
impl Write {
    pub fn validate(self) -> Result<Self> {
        match self {
            Self::Files(files) => Ok(Self::Files(Files::new(files.paths, files.cut)?)),
            Self::Text(text) => {
                validate_text(&text)?;
                Ok(Self::Text(text))
            }
        }
    }
}
/// Evidence of the publication made by this writer, never a later owner's identity.
#[derive(Debug)]
pub struct Publication {
    pub epoch: u64,
    pub token: String,
}
impl Publication {
    /// AppKit cannot lock the pasteboard. Verify our marker across one stable
    /// change count; failure leaves any replacement clipboard contents alone.
    pub fn verified(expected: &str, before: u64, marker: Option<&str>, after: u64) -> Result<Self> {
        if before != after || marker != Some(expected) {
            return Err("Clipboard ownership changed during publication; Cut or Copy again".into());
        }
        Ok(Self {
            epoch: before,
            token: expected.to_owned(),
        })
    }
}

#[derive(Debug)]
pub struct NativeRead {
    pub files: Files,
    pub epoch: u64,
    pub owned: Option<String>,
}
pub type ReadCallback = Box<dyn FnOnce(Result<NativeRead>)>;

/// CF_HDROP's DROPFILES header and double-NUL-terminated UTF-16 list.
pub fn encode_dropfiles(paths: &[String]) -> Result<Vec<u8>> {
    if paths.is_empty() || paths.len() > MAX_FILES {
        return Err("Invalid clipboard file count; choose a smaller batch".into());
    }
    let size = paths.iter().try_fold(22usize, |size, path| {
        if path.contains('\0') {
            return Err("Clipboard path contains NUL".to_string());
        }
        let size = size.saturating_add(
            path.encode_utf16()
                .count()
                .saturating_add(1)
                .saturating_mul(2),
        );
        if size > MAX_BYTES {
            Err("Encoded clipboard data is too large; choose a smaller batch".into())
        } else {
            Ok(size)
        }
    })?;
    let mut out = Vec::with_capacity(size);
    for word in [20u32, 0, 0, 0, 1] {
        out.extend_from_slice(&word.to_le_bytes());
    }
    for path in paths {
        // VMware Tools (host paste from a guest) cannot stat `\\?\` paths.
        // dunce keeps the prefix only where Win32 would alter the name.
        #[cfg(windows)]
        let path = dunce::simplified(Path::new(path)).to_str().unwrap_or(path);
        for word in path.encode_utf16().chain(std::iter::once(0)) {
            out.extend_from_slice(&word.to_le_bytes());
        }
    }
    out.extend_from_slice(&[0, 0]);
    Ok(out)
}
pub fn decode_dropfiles(data: &[u8]) -> Result<Vec<String>> {
    if data.len() < 24 || data.len() > MAX_BYTES {
        return Err("Invalid CF_HDROP size; choose a smaller batch".into());
    }
    let offset = u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as usize;
    if offset < 20 || offset >= data.len() || data[16..20] != 1u32.to_le_bytes() {
        return Err("CF_HDROP must contain exact Unicode filenames".into());
    }
    let mut paths = Vec::new();
    let mut name = Vec::new();
    let mut ended = false;
    for bytes in data[offset..].as_chunks::<2>().0 {
        let word = u16::from_le_bytes(*bytes);

        if word == 0 {
            if name.is_empty() {
                ended = true;
                break;
            }
            if paths.len() == MAX_FILES {
                return Err("Too many clipboard files; choose a smaller batch".into());
            }
            paths.push(
                String::from_utf16(&name).map_err(|_| "Clipboard filename is not exact Unicode")?,
            );
            name.clear();
        } else {
            name.push(word);
        }
    }
    if !ended || paths.is_empty() {
        return Err("Unterminated or empty CF_HDROP file list".into());
    }
    Ok(paths)
}

#[cfg(target_os = "windows")]
#[path = "clipboard/windows.rs"]
pub mod native;
#[cfg(target_os = "macos")]
#[path = "clipboard/macos.rs"]
pub mod native;

/// Preferred DropEffect is a DWORD; an HGLOBAL may contain allocation slack.
pub fn decode_drop_effect(data: &[u8]) -> Result<bool> {
    match data.get(..4) {
        // Explorer Copy can advertise both DROPEFFECT_COPY and DROPEFFECT_LINK.
        Some([1 | 5, 0, 0, 0]) => Ok(false),
        Some([2, 0, 0, 0]) => Ok(true),
        _ => Err("Clipboard has an unsupported drop effect".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publication_evidence_rejects_takeover_before_owner_observation() {
        assert!(Publication::verified("ours", 20, Some("foreign"), 20).is_err());
        assert!(Publication::verified("ours", 20, Some("ours"), 21).is_err());
        assert!(Publication::verified("ours", 20, None, 20).is_err());
        let published = Publication::verified("ours", 20, Some("ours"), 20).unwrap();
        let mut tracker = CutTracker::default();
        let lease = tracker.begin().unwrap();
        tracker
            .observe(lease, published.epoch, true, Some(published.token))
            .unwrap();
        tracker.finish(lease, None).unwrap();
        tracker.bind_written_offer(Some(7));
        let (revision, scope) = tracker.reconciliation_snapshot().unwrap();
        assert_eq!(scope, Some(7));
        assert!(tracker.offer_lost(21, None));
        assert!(tracker.retire(revision));
        assert!(tracker.reconciliation_snapshot().is_none());
    }

    #[test]
    fn an_unconsumed_owned_cut_detects_replacement() {
        let mut tracker = CutTracker::default();
        let lease = tracker.begin().unwrap();
        tracker
            .observe(lease, 10, true, Some("first".into()))
            .unwrap();
        tracker.finish(lease, None).unwrap();
        assert!(!tracker.offer_lost(10, Some("first")));
        assert!(
            tracker.offer_lost(11, None),
            "a staged Cut is owned before Paste"
        );
    }

    #[test]
    fn a_new_owned_cut_retires_the_older_consumed_offer() {
        let mut tracker = CutTracker::default();
        let first = tracker.begin().unwrap();
        tracker
            .observe(first, 10, true, Some("first".into()))
            .unwrap();
        tracker.finish(first, Some(42)).unwrap();
        let second = tracker.begin().unwrap();
        tracker
            .observe(second, 20, true, Some("second".into()))
            .unwrap();
        tracker.finish(second, None).unwrap();
        assert!(
            !tracker.offer_lost(20, Some("second")),
            "old completion cannot invalidate newer Cut"
        );
        assert_eq!(tracker.clear_candidate(10, Some("first")), None);
        assert!(tracker.offer_lost(21, None));
    }

    #[test]
    fn an_epoch_only_owner_can_be_observed_without_allowing_a_clear() {
        let mut tracker = CutTracker::default();
        let lease = tracker.begin().unwrap();
        tracker.observe(lease, 10, true, None).unwrap();
        tracker.finish(lease, None).unwrap();
        assert!(!tracker.offer_lost(10, None));
        assert!(tracker.offer_lost(11, None));
        assert_eq!(tracker.clear_candidate(10, None), None);
    }

    /// `clear_candidate` answering `None` means one of two very different
    /// things, and only one of them says the product state describing that
    /// offer is now wrong. `offer_lost` is the half that distinguishes them.
    #[test]
    fn a_lost_offer_is_told_apart_from_holding_no_offer_at_all() {
        // Everything below is derived from these three: the identity the
        // offer was written under, and the one that replaced it.
        let epoch = 10u64;
        let owner = "mine";
        let replacement = "someone-elses";
        assert_ne!(
            owner, replacement,
            "the fixture must have a real replacement"
        );

        let mut tracker = CutTracker::default();
        assert!(
            !tracker.offer_lost(epoch, Some(owner)),
            "holding no consumed offer says nothing about the clipboard"
        );

        let lease = tracker.begin().expect("a first request must begin");
        tracker
            .observe(lease, epoch, true, Some(owner.to_owned()))
            .expect("the offer must be observable");
        let job = 42u64;
        tracker
            .finish(lease, Some(job))
            .expect("the paste consumes it");

        assert!(!tracker.offer_lost(epoch, Some(owner)));
        assert_eq!(tracker.clear_candidate(epoch, Some(owner)), Some(job));

        // Another application replaced the offer: same clipboard, different
        // owner token.
        assert!(tracker.offer_lost(epoch, Some(replacement)));
        assert_eq!(tracker.clear_candidate(epoch, Some(replacement)), None);

        // A newer clipboard epoch is the same story.
        assert!(tracker.offer_lost(epoch + 1, Some(owner)));

        // And a platform that cannot report an owner at all cannot claim the
        // offer is still ours.
        assert!(tracker.offer_lost(epoch, None));
        assert_eq!(tracker.clear_candidate(epoch, None), None);
    }
}
