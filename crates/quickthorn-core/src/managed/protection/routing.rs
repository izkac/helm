//! Exact, reviewed environment changes. No legacy repair call or shell hook.
use super::super::wiring::{OwnedVar, WiringState, WiringStores};
use super::*;
use quickthorn_platform::user_env::{UserEnvStore, UserEnvValue};

#[derive(Serialize, Default, PartialEq)]
pub(super) struct Changes {
    writes: Vec<Change>,
    before: WiringState,
    after: WiringState,
}
#[derive(Serialize, PartialEq)]
struct Change {
    name: String,
    from: Option<UserEnvValue>,
    to: Option<UserEnvValue>,
}
fn env_value(value: &Option<UserEnvValue>) -> &str {
    value.as_ref().map_or("unset", |v| v.value.as_str())
}
pub(super) fn home(p: &Policy) -> Result<&Path> {
    let path = p
        .preferences
        .home
        .as_deref()
        .ok_or("Choose a developer folder.")?;
    check_path(path)?;
    if Some(key(path)?) != p.home_identity || local_available_bytes(path).is_none() {
        return Err("Developer folder changed or is unavailable. Choose it again.".into());
    }
    Ok(path)
}

pub(super) fn directory(root: &Path, path: &Path, create: bool) -> Result<()> {
    check_path(root)?;
    let mut current = root.to_owned();
    for component in path
        .strip_prefix(root)
        .map_err(|e| e.to_string())?
        .components()
    {
        let std::path::Component::Normal(name) = component else {
            return Err("Invalid developer path".into());
        };
        current.push(name);
        match fs::symlink_metadata(&current) {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if !create {
                    return Ok(());
                }
                fs::create_dir(&current)
                    .map_err(|e| format!("Cannot create {}: {e}", current.display()))?;
            }
            Err(e) => return Err(e.to_string()),
        }
        check_path(&current)?;
        if key(&current)?.0 != key(root)?.0 {
            return Err("Developer output crosses a drive boundary.".into());
        }
    }
    Ok(())
}

pub(super) fn preview(
    dir: &Path,
    p: &Policy,
    r: &StorageRequest,
    notes: &mut Vec<String>,
) -> Result<Changes> {
    if r.action != StorageAction::Configure || (r.routes.is_none() && r.restore.is_empty()) {
        return Ok(Changes::default());
    }
    let before = read::<WiringState>(dir, super::super::wiring::STATE_FILE)?.unwrap_or_default();
    let mut after = before.clone();
    let stores = WiringStores::from_env();
    let mut writes = vec![];
    for (id, display, var) in tools::CATALOG {
        let restore = r.restore.iter().any(|v| v == id);
        let route = r.routes.is_some()
            && p.preferences.routes.iter().any(|v| v == id)
            && !p.preferences.excluded_tools.iter().any(|v| v == id);
        if !restore && !route {
            continue;
        }
        if var.is_empty() {
            if route {
                let root = home(p)?;
                let dest = if id == "cargo" {
                    root.join("builds/cargo")
                } else {
                    root.join("temp").join(id)
                };
                directory(root, &dest, false)?;
                notes.push(format!(
                    "{display} · {} for commands started through Quickthorn",
                    dest.display()
                ));
            } else {
                notes.push(format!("Stop directing future {display} commands."));
            }
            continue;
        }
        let current = stores.user_env.get(var).map_err(|e| e.to_string())?;
        let owner = before.user_env.get(var);
        if owner.is_some() && current.is_none() {
            if restore {
                after.user_env.remove(var);
                notes.push(format!("{display} · The setting was already removed. Forget Quickthorn’s ownership and leave it unset."));
                continue;
            }
            return Err(format!(
                "{var} was removed outside Quickthorn. Review this conflict."
            ));
        }
        if owner.is_some_and(|o| current.as_ref().is_some_and(|v| v.value != o.written)) {
            return Err(format!(
                "{display} was changed outside Quickthorn. Keep the current setting or review it first."
            ));
        }
        let to = if restore {
            let Some(owned) = after.user_env.remove(var) else {
                continue;
            };
            owned.previous
        } else {
            let root = home(p)?;
            let dest = root.join("cache").join(id);
            directory(root, &dest, false)?;
            if current
                .as_ref()
                .is_some_and(|v| Path::new(&v.value) == dest)
            {
                notes.push(format!("{display} · {} unchanged", dest.display()));
                continue;
            }
            if current.is_some() && owner.is_none() {
                return Err(format!(
                    "Keep the existing {display} path. Uncheck Organize for {display}."
                ));
            }
            let written = dest
                .to_str()
                .ok_or("Unsupported developer path")?
                .to_owned();
            after.user_env.insert(
                var.into(),
                OwnedVar {
                    written: written.clone(),
                    previous: owner.and_then(|v| v.previous.clone()),
                },
            );
            Some(UserEnvValue::plain(written))
        };
        notes.push(format!(
            "{display} · {} → {}. Restart running tools.",
            env_value(&current),
            env_value(&to)
        ));
        writes.push(Change {
            name: var.into(),
            from: current,
            to,
        });
    }
    Ok(Changes {
        writes,
        before,
        after,
    })
}

fn set(
    env: &dyn UserEnvStore,
    name: &str,
    expected: &Option<UserEnvValue>,
    value: &Option<UserEnvValue>,
) -> Result<()> {
    if env.get(name).map_err(|e| e.to_string())? != *expected {
        return Err(format!("{name} changed. Review again."));
    }
    match value {
        Some(v) => env.set(name, v),
        None => env.delete(name),
    }
    .map_err(|e| e.to_string())
}

impl Changes {
    pub(super) fn apply(&self, dir: &Path, p: &Policy) -> Result<()> {
        if self.writes.is_empty() && self.before == self.after {
            return save(dir, SETTINGS, p);
        }
        let stores = WiringStores::from_env();
        let env = stores.user_env.as_ref();
        let mut count = 0;
        let result = (|| {
            for change in &self.writes {
                if let Some(value) = &change.to {
                    let path = Path::new(&value.value);
                    if let Some(root) = p
                        .preferences
                        .home
                        .as_deref()
                        .filter(|h| path.starts_with(h))
                    {
                        directory(home(p)?, path, true)?;
                        check_path(root)?;
                    }
                }
            }
            save(dir, super::super::wiring::STATE_FILE, &self.after)?;
            for change in &self.writes {
                set(env, &change.name, &change.from, &change.to)?;
                count += 1;
            }
            if count != 0 {
                env.broadcast().map_err(|e| e.to_string())?;
            }
            save(dir, SETTINGS, p)
        })();
        if let Err(e) = result {
            let mut problems = vec![];
            for change in self.writes[..count].iter().rev() {
                if let Err(problem) = set(env, &change.name, &change.to, &change.from) {
                    problems.push(problem);
                }
            }
            if let Err(problem) = save(dir, super::super::wiring::STATE_FILE, &self.before) {
                problems.push(problem);
            }
            if count != 0 {
                let _ = env.broadcast();
            }
            if problems.is_empty() {
                return Err(e);
            }
            return Err(format!(
                "{e}. Review remaining conflicts: {}",
                problems.join(", ")
            ));
        }
        Ok(())
    }
}
