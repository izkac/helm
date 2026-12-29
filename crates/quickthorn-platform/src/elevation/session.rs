use super::*;
use std::path::Path;
use std::process::ExitCode;
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
#[cfg(windows)]
#[path = "windows_port.rs"]
mod os;
#[cfg(target_os = "linux")]
#[path = "linux_port.rs"]
mod os;

#[derive(Default)]
pub struct Admission {
    used: bool,
}
impl Admission {
    pub fn accept(
        &mut self,
        bytes: &[u8],
        digest: &str,
        user: &str,
        now: u64,
    ) -> Result<Manifest, Refusal> {
        if std::mem::replace(&mut self.used, true) {
            return Err(Refusal::Replay);
        }
        if bytes.len() > MANIFEST_LIMIT || blake3::hash(bytes).to_hex().as_str() != digest {
            return Err(Refusal::DigestMismatch);
        }
        let manifest = Manifest::decode(bytes)?;
        if manifest.review.user != user {
            return Err(Refusal::WrongUser);
        }
        if now < manifest.created || now >= manifest.deadline {
            return Err(Refusal::Expired);
        }
        Ok(manifest)
    }
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |t| t.as_secs())
}
fn send(w: &mut impl Write, value: &impl Serialize) -> io::Result<()> {
    write_frame(w, &serde_json::to_vec(value)?, FRAME_LIMIT)
}
fn receive<T: serde::de::DeserializeOwned>(r: &mut impl Read) -> io::Result<T> {
    Ok(serde_json::from_slice(&read_frame(r, FRAME_LIMIT)?)?)
}

fn serve(mut r: impl Read, mut w: impl Write, digest: &str, user: &str) -> io::Result<()> {
    send(&mut w, &Event::Ready)?;
    let bytes = read_frame(&mut r, MANIFEST_LIMIT)?;
    let manifest = match Admission::default().accept(&bytes, digest, user, now()) {
        Ok(m) => m,
        Err(reason) => return send(&mut w, &Event::Refused(reason)),
    };
    send(&mut w, &Event::Approved)?;
    // A publish changes the parent's mtime (and on Unix its size or
    // link count). Carry that change only across actions that reviewed
    // the same parent, and never adopt a replacement directory.
    let mut parents = std::collections::HashMap::<Fingerprint, Fingerprint>::new();
    for (i, mut action) in manifest.review.actions.into_iter().enumerate() {
        let parent = match &mut action {
            Action::CreateDirectory { destination, .. }
            | Action::CopyFile { destination, .. }
            | Action::Rename { destination, .. } => {
                let original = destination.parent.clone();
                if let Some(after) = parents.get(&original) {
                    destination.parent = after.clone();
                }
                Some((original, destination.path.clone()))
            }
            _ => None,
        };
        let index = i as u32;
        let mut last = Instant::now();
        let mut active = true;
        let outcome = execute(&action, |bytes| {
            let progress = if bytes > 0 && last.elapsed() >= Duration::from_millis(50) {
                last = Instant::now();
                Event::Progress { index, bytes }
            } else {
                Event::Checkpoint
            };
            active =
                send(&mut w, &progress).is_ok() && matches!(receive(&mut r), Ok(Control::Continue));
            active
        });
        if outcome == Outcome::Done {
            if let Some((original, path)) = parent {
                if let Some(Ok(after)) = path.parent().map(fingerprint) {
                    if (after.volume, after.id) == (original.volume, original.id) {
                        parents.insert(original, after);
                    }
                }
            }
        }
        send(&mut w, &Event::Item { index, outcome })?;
        if !active {
            return Ok(());
        }
    }
    Ok(())
}

pub fn helper_main() -> ExitCode {
    match os::helper() {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

fn transact(
    mut r: impl Read,
    mut w: impl Write,
    m: &Manifest,
    channel: &mut dyn Channel,
) -> io::Result<Consent> {
    if receive::<Event>(&mut r)? != Event::Ready {
        return Err(io::ErrorKind::InvalidData.into());
    }
    if channel.control() == Control::Cancel {
        return Ok(Consent::Cancelled);
    }
    write_frame(
        &mut w,
        &m.bytes().map_err(|_| io::ErrorKind::InvalidData)?,
        MANIFEST_LIMIT,
    )?;
    match receive(&mut r)? {
        Event::Approved => channel.event(Event::Approved)?,
        Event::Refused(reason) => return Ok(Consent::HelperRefused { reason }),
        _ => return Err(io::ErrorKind::InvalidData.into()),
    }
    let mut next = 0;
    while next < m.review.actions.len() {
        match receive(&mut r)? {
            item @ Event::Item { index, .. } if index as usize == next => {
                channel.event(item)?;
                next += 1;
                continue;
            }
            progress @ Event::Progress { index, .. } if index as usize == next => {
                channel.event(progress)?
            }
            Event::Checkpoint => {}
            _ => return Err(io::ErrorKind::InvalidData.into()),
        }
        loop {
            let control = channel.control();
            if control == Control::Pause {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
            send(&mut w, &control)?;
            if control == Control::Cancel {
                match receive(&mut r)? {
                    item @ Event::Item { index, .. } if index as usize == next => {
                        channel.event(item)?
                    }
                    _ => return Err(io::ErrorKind::InvalidData.into()),
                }
                return Ok(Consent::Cancelled);
            }
            break;
        }
    }
    Ok(Consent::Approved)
}

pub fn check_installation(path: &Path) -> Result<(), Unavailable> {
    if !path
        .try_exists()
        .map_err(|_| Unavailable::HelperNotProtected)?
    {
        return Err(Unavailable::HelperMissing);
    }
    if os::protected(path) {
        Ok(())
    } else {
        Err(Unavailable::HelperNotProtected)
    }
}
fn installation() -> Result<PathBuf, Unavailable> {
    static HELPER: OnceLock<Result<PathBuf, Unavailable>> = OnceLock::new();
    HELPER
        .get_or_init(|| {
            let path = std::env::current_exe()
                .map_err(|_| Unavailable::HelperMissing)?
                .with_file_name(format!(
                    "quickthorn-elevate{}",
                    std::env::consts::EXE_SUFFIX
                ));
            match check_installation(&path) {
                Ok(()) => Ok(path),
                #[cfg(all(debug_assertions, feature = "dev-elevation"))]
                Err(Unavailable::HelperNotProtected) => Ok(path),
                Err(e) => Err(e),
            }
        })
        .clone()
}

#[derive(Default)]
pub struct NativeElevation {
    served: std::sync::Mutex<std::collections::HashMap<[u8; 16], u64>>,
}
impl ElevationPort for NativeElevation {
    fn requester(&self) -> Result<String, Unavailable> {
        let user = os::requester()?;
        installation()?;
        Ok(user)
    }
    fn launch(&self, m: &Manifest, channel: &mut dyn Channel) -> Consent {
        let result = (|| {
            let user = self.requester().map_err(|e| Consent::ConsentUnavailable {
                reason: format!("{e:?}"),
            })?;
            let path = installation().map_err(|e| Consent::ConsentUnavailable {
                reason: format!("{e:?}"),
            })?;
            let refused = |reason| Consent::HelperRefused { reason };
            let digest = m.digest().map_err(refused)?;
            let time = now();
            if m.review.user != user {
                return Err(refused(Refusal::WrongUser));
            }
            if time < m.created || time >= m.deadline {
                return Err(refused(Refusal::Expired));
            }
            {
                let mut served = self.served.lock().map_err(|_| refused(Refusal::Replay))?;
                served.retain(|_, deadline| *deadline > time);
                if served.insert(m.nonce, m.deadline).is_some() {
                    return Err(refused(Refusal::Replay));
                }
            }
            if channel.control() == Control::Cancel {
                return Ok(Consent::Cancelled);
            }
            os::launch(&path, &digest, m, channel).map_err(|e| Consent::LaunchFailed {
                reason: e.to_string(),
            })
        })();
        result.unwrap_or_else(|e| e)
    }
}

#[test]
fn two_destinations_in_one_reviewed_parent() {
    let dir = tempfile::tempdir().unwrap();
    let parent = fingerprint(dir.path()).unwrap();
    let actions = ["first", "second"]
        .into_iter()
        .map(|name| Action::CreateDirectory {
            destination: Destination {
                path: dir.path().join(name),
                parent: parent.clone(),
                replace: None,
            },
            mode: None,
        })
        .collect();
    let manifest = Review {
        user: "test".into(),
        origin: 2,
        actions,
    }
    .launch(3, now())
    .unwrap();
    let mut input = Vec::new();
    write_frame(&mut input, &manifest.bytes().unwrap(), MANIFEST_LIMIT).unwrap();
    send(&mut input, &Control::Continue).unwrap();
    send(&mut input, &Control::Continue).unwrap();
    let mut output = Vec::new();
    serve(
        input.as_slice(),
        &mut output,
        &manifest.digest().unwrap(),
        "test",
    )
    .unwrap();
    assert!(dir.path().join("first").is_dir());
    assert!(dir.path().join("second").is_dir());
}

#[test]
fn cancel_receives_failed_staging_cleanup() {
    struct Cancel {
        approved: bool,
        item: Option<Outcome>,
    }
    impl Channel for Cancel {
        fn control(&mut self) -> Control {
            if self.approved {
                Control::Cancel
            } else {
                Control::Continue
            }
        }
        fn event(&mut self, event: Event) -> io::Result<()> {
            match event {
                Event::Approved => self.approved = true,
                Event::Item { outcome, .. } => self.item = Some(outcome),
                _ => {}
            }
            Ok(())
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let destination = Destination {
        path: dir.path().join("cancel"),
        parent: fingerprint(dir.path()).unwrap(),
        replace: None,
    };
    let manifest = Review {
        user: "test".into(),
        origin: 2,
        actions: vec![Action::CreateDirectory {
            destination,
            mode: None,
        }],
    }
    .launch(3, now())
    .unwrap();
    let outcome = Outcome::Failed {
        reason: "Staging file remains at test.tmp".into(),
    };
    let mut frames = Vec::new();
    for event in [
        Event::Ready,
        Event::Approved,
        Event::Checkpoint,
        Event::Item {
            index: 0,
            outcome: outcome.clone(),
        },
    ] {
        send(&mut frames, &event).unwrap();
    }
    let mut cancel = Cancel {
        approved: false,
        item: None,
    };
    assert_eq!(
        transact(frames.as_slice(), Vec::new(), &manifest, &mut cancel).unwrap(),
        Consent::Cancelled
    );
    assert_eq!(cancel.item, Some(outcome));
}
