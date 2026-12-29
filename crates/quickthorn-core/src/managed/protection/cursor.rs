//! A restartable depth-first walk. Checkpoints contain observations, never deletion proofs.
use super::super::intake::matches_never_touch;
use super::*;
use quickthorn_api::StorageInventory;
use quickthorn_platform::cleanup_walk;
use std::collections::VecDeque;
use std::time::{Duration, Instant, SystemTime};

const FILE: &str = "inventory.json";
const PAGE: usize = if cfg!(test) { 64 } else { 32_768 };
const REFRESH: i64 = 6 * 3600;

#[derive(Default, Serialize, Deserialize)]
struct Cursor {
    revision: String,
    next: usize,
    // At most one stack of component names per monitored root.
    roots: Vec<Vec<Frame>>,
    hints: VecDeque<Hint>,
    summary: StorageInventory,
    finished: Option<i64>,
}
#[derive(Default, Serialize, Deserialize)]
struct Frame {
    name: String,
    offset: usize,
    changed: Option<SystemTime>,
    retries: u8,
    nested: bool,
}
#[derive(Serialize, Deserialize)]
struct Hint {
    path: PathBuf,
    volume: String,
    identity: String,
}

fn load(dir: &Path, p: &Policy) -> Option<Cursor> {
    let c = read::<Cursor>(dir, FILE).ok()??;
    (c.revision == p.revision
        && c.roots.len() == p.scopes.len()
        && c.roots.iter().all(|frames| {
            frames.len() <= 65
                && frames.iter().enumerate().all(|(i, f)| {
                    if i == 0 {
                        f.name.is_empty()
                    } else {
                        let mut parts = Path::new(&f.name).components();
                        matches!(parts.next(), Some(std::path::Component::Normal(_)))
                            && parts.next().is_none()
                    }
                })
        }))
    .then_some(c)
}
pub(super) fn status(dir: &Path, p: &Policy) -> StorageInventory {
    load(dir, p).map(|c| c.summary).unwrap_or_default()
}

impl Cursor {
    fn gap(&mut self, path: &Path, why: &str) {
        self.summary.state = "partial".into();
        if self.summary.blocked.len() < 12 {
            self.summary
                .blocked
                .push(format!("{} — {why}", path.display()));
        }
    }
    fn note(&mut self, path: PathBuf, volume: String, identity: String) {
        self.hints
            .retain(|h| h.identity != identity || h.volume != volume);
        self.hints.push_back(Hint {
            path,
            volume,
            identity,
        });
        while self.hints.len() > 256
            || self
                .hints
                .iter()
                .map(|h| h.path.as_os_str().len())
                .sum::<usize>()
                > 64000
        {
            self.hints.pop_front();
        }
    }
    fn advance(
        &mut self,
        store: &ManagedStore,
        p: &Policy,
        index: usize,
        quota: usize,
        until: Instant,
    ) -> Result<()> {
        let scope = &p.scopes[index];
        if let Err(e) = scope.verify() {
            self.gap(&scope.path, &e);
            self.roots[index].clear();
            return Ok(());
        }
        let view = store.config().map_err(|e| e.to_string())?;
        let mut stack = std::mem::take(&mut self.roots[index]);
        let mut dirs: Vec<(PathBuf, fs::ReadDir)> = Vec::new();
        let mut remaining = quota;
        let mut last_revision_check = None;
        while !stack.is_empty() && remaining > 0 && Instant::now() < until {
            if remaining.is_multiple_of(512) && last_revision_check != Some(remaining) {
                last_revision_check = Some(remaining);
                if policy(&store.dir)?.revision != p.revision {
                    return Err("Settings changed during inventory".into());
                }
            }
            let depth = stack.len() - 1;
            if dirs.len() < stack.len() {
                let parent = dirs.last().map(|(path, _)| path).unwrap_or(&scope.path);
                let frame = &mut stack[dirs.len()];
                let path = if dirs.is_empty() {
                    parent.clone()
                } else {
                    parent.join(&frame.name)
                };
                if !path.starts_with(&scope.path)
                    || path.starts_with(&store.dir)
                    || matches_never_touch(&path, &view.effective.never_touch).is_some()
                    || p.preferences
                        .protect_folders
                        .iter()
                        .any(|f| path.starts_with(f))
                {
                    stack.truncate(dirs.len());
                    continue;
                }
                let Ok((meta, false)) = fs_no_follow::metadata(&path) else {
                    self.gap(&path, "Cannot inspect folder safely");
                    stack.truncate(dirs.len());
                    continue;
                };
                let Ok((vol, id)) = key(&path) else {
                    self.gap(&path, "Cannot verify folder");
                    stack.truncate(dirs.len());
                    continue;
                };
                if vol != scope.volume
                    || (!dirs.is_empty()
                        && !cleanup_walk::same_mount(parent, &path).unwrap_or(false))
                {
                    stack.truncate(dirs.len());
                    continue;
                }
                let changed = meta.modified().ok();
                if frame.offset != 0 && frame.changed != changed {
                    // Invalidate every child offset when the parent changed.
                    stack.truncate(dirs.len() + 1);
                    let frame = &mut stack[dirs.len()];
                    if frame.retries >= 2 {
                        self.gap(&path, "Folder keeps changing");
                        stack.truncate(dirs.len());
                        continue;
                    }
                    frame.retries += 1;
                    frame.offset = 0;
                }
                let frame = &mut stack[dirs.len()];
                frame.changed = changed;
                if let Some(kind) = inventory::recognize_in(p, &path) {
                    if matches!(kind, "Cargo incremental" | "Temporary session")
                        && path != scope.path
                        && !tools::skip(p, &path, kind)
                    {
                        self.note(path.clone(), vol, id);
                    }
                    if !matches!(kind, "Cargo output" | "Worktree" | "Worktrees") {
                        stack.truncate(dirs.len());
                        continue;
                    }
                    frame.nested = true;
                }
                let Ok(mut entries) = fs::read_dir(&path) else {
                    self.gap(&path, "Access denied or unavailable");
                    stack.truncate(dirs.len());
                    continue;
                };
                // Resume in a stable directory. Skip raw names only, never re-open or
                // measure the prefix. Stop a pathological replay at the slice deadline.
                let offset = frame.offset;
                for i in 0..offset {
                    if i.is_multiple_of(1024) && Instant::now() >= until {
                        self.gap(&path, "Directory too large to resume safely");
                        stack.truncate(dirs.len());
                        break;
                    }
                    if entries.next().is_none() {
                        break;
                    }
                }
                if dirs.len() < stack.len() {
                    dirs.push((path, entries));
                }
                continue;
            }
            let (parent, entries) = &mut dirs[depth];
            let Some(entry) = entries.next() else {
                stack.pop();
                dirs.pop();
                continue;
            };
            remaining -= 1;
            self.summary.visited = self.summary.visited.saturating_add(1);
            let frame = &mut stack[depth];
            frame.offset = frame.offset.saturating_add(1);
            let Ok(entry) = entry else {
                self.gap(parent, "A directory entry was unreadable");
                continue;
            };
            let Ok(kind) = entry.file_type() else {
                self.gap(parent, "Could not read the file type");
                continue;
            };
            if !kind.is_dir() || kind.is_symlink() {
                continue;
            }
            let Ok(name) = entry.file_name().into_string() else {
                self.gap(parent, "Unsupported folder name");
                continue;
            };
            if matches!(
                name.as_str(),
                ".git" | ".quickthorn-quarantine" | ".svn" | ".hg"
            ) || frame.nested
                && matches!(
                    name.as_str(),
                    "deps" | "build" | "examples" | ".fingerprint"
                )
            {
                continue;
            }
            if depth >= 64 {
                self.gap(parent, "Depth limit reached");
                continue;
            }
            let nested = frame.nested;
            stack.push(Frame {
                name,
                nested,
                ..Default::default()
            });
        }
        self.roots[index] = stack;
        Ok(())
    }
}

pub(super) fn advance(
    store: &ManagedStore,
    p: &Policy,
    report: &mut StorageReport,
    goals: &BTreeMap<String, u64>,
) -> Result<Vec<PathBuf>> {
    let current = now().timestamp();
    let mut c = load(&store.dir, p).unwrap_or_default();
    if c.roots.is_empty()
        || c.finished.is_some_and(|t| {
            !(0..if c.summary.blocked.is_empty() {
                REFRESH
            } else {
                900
            })
                .contains(&(current.saturating_sub(t)))
        })
    {
        c.revision = p.revision.clone();
        c.roots = p.scopes.iter().map(|_| vec![Frame::default()]).collect();
        c.finished = None;
        c.summary = StorageInventory {
            state: "scanning".into(),
            completed_at: c.summary.completed_at,
            ..Default::default()
        };
    }
    let until = Instant::now() + Duration::from_secs(12);
    let count = p.scopes.len();
    let quota = (PAGE / count.max(1)).max(1);
    for _ in 0..count {
        if Instant::now() >= until {
            break;
        }
        let i = c.next % count;
        c.next = (i + 1) % count;
        if !c.roots[i].is_empty() {
            c.advance(store, p, i, quota, until)?;
        }
    }
    if c.roots.iter().all(Vec::is_empty) {
        if c.finished.is_none() {
            c.finished = Some(current);
            if c.summary.blocked.is_empty() {
                c.summary.state = "complete".into();
                c.summary.completed_at = Some(current);
            } else {
                c.summary.state = "partial".into();
            }
        }
    } else {
        c.summary.state = "scanning".into();
    }
    let mut paths = Vec::new();
    if !goals.is_empty() {
        for _ in 0..c.hints.len() {
            let Some(h) = c.hints.pop_front() else {
                break;
            };
            if goals.contains_key(&h.volume) {
                if !p
                    .scopes
                    .iter()
                    .any(|s| h.path.starts_with(&s.path) && s.verify().is_ok())
                    || check_path(&h.path).is_err()
                    || !key(&h.path).is_ok_and(|(v, id)| v == h.volume && id == h.identity)
                {
                    continue;
                }
                paths.push(h.path.clone());
            }
            c.hints.push_back(h);
            if paths.len() == 16 {
                report.notes.push("Checked a batch of 16 recent candidates. Further checks continue if space is low.".into());
                break;
            }
        }
    }
    report.inventory = c.summary.clone();
    report.incomplete = c.summary.state != "complete";
    if policy(&store.dir)?.revision == p.revision {
        save(&store.dir, FILE, &c)?;
    }
    Ok(paths)
}
