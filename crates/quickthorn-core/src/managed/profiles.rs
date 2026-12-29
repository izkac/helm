use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use quickthorn_api::ManagedSessionShell;
use serde::Deserialize;

use super::config::{check_id, invalid, parse_toml, read_config, VERSION};
use super::ManagedError;

#[derive(Debug)]
pub(super) struct Profile {
    pub(super) file: PathBuf,
    pub(super) data: ProfileFile,
    pub(super) bundled: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ProfileFile {
    version: u32,
    pub(super) id: String,
    pub(super) description: String,
    #[serde(default)]
    pub(super) detect: Vec<String>,
    #[serde(default)]
    pub(super) env: BTreeMap<String, String>,
    #[serde(default)]
    pub(super) folder: Vec<FolderLabel>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FolderLabel {
    pub(super) path: String,
    pub(super) kind: String,
}

pub(super) fn load(dir: &Path) -> Result<BTreeMap<String, Profile>, ManagedError> {
    let mut profiles = BTreeMap::new();
    for (name, text) in BUNDLED {
        let file = Path::new("bundled profiles").join(name);
        let profile = Profile::parse(&file, text.as_bytes(), true)?;
        profiles.insert(profile.data.id.clone(), profile);
    }
    let dir = dir.join("profiles");
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(profiles),
        Err(error) => return Err(ManagedError::io(&dir, "read tool profiles", error)),
    };
    let mut files = entries
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| ManagedError::io(&dir, "list tool profiles", error))?;
    files.sort_unstable();
    for file in files
        .iter()
        .filter(|file| file.extension().is_some_and(|ext| ext == "toml"))
    {
        let Some(bytes) = read_config(file)? else {
            continue;
        };
        let profile = Profile::parse(file, &bytes, false)?;
        profiles.insert(profile.data.id.clone(), profile);
    }
    Ok(profiles)
}

impl Profile {
    fn parse(file: &Path, bytes: &[u8], bundled: bool) -> Result<Self, ManagedError> {
        let data: ProfileFile = parse_toml(file, bytes)?;
        if data.version != VERSION {
            return Err(profile_error(
                file,
                "version",
                format!("version {} is unsupported", data.version),
            ));
        }
        check_id(file, "id", &data.id, &mut BTreeSet::new())?;
        if file.file_stem().and_then(|stem| stem.to_str()) != Some(data.id.as_str()) {
            return Err(profile_error(
                file,
                "id",
                "the id must match the profile filename",
            ));
        }
        if data.description.trim().is_empty() {
            return Err(profile_error(
                file,
                "description",
                "give the tool a short description",
            ));
        }
        for name in &data.detect {
            if !relative_path(name) || name.contains(['/', '\\']) {
                return Err(profile_error(
                    file,
                    "detect",
                    format!("{name:?} is not a file name at the repository root"),
                ));
            }
        }
        for label in &data.folder {
            if !relative_path(&label.path) {
                return Err(profile_error(
                    file,
                    "folder.path",
                    format!("{:?} must be inside the repository", label.path),
                ));
            }
            check_id(file, "folder.kind", &label.kind, &mut BTreeSet::new())?;
        }
        for (name, value) in &data.env {
            let setting = format!("env.{name}");
            if [
                "PATH",
                "HOME",
                "USERPROFILE",
                "SystemRoot",
                "COMSPEC",
                "SHELL",
                "TMP",
                "TEMP",
                "TMPDIR",
                "QUICKTHORN_SESSION_DIR",
                "QUICKTHORN_SESSION_ID",
            ]
            .iter()
            .any(|reserved| same_env_name(name, reserved))
            {
                return Err(profile_error(file, &setting, "this variable is reserved"));
            }
            if !name.as_bytes().split_first().is_some_and(|(first, rest)| {
                (first.is_ascii_alphabetic() || *first == b'_')
                    && rest
                        .iter()
                        .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
            }) {
                return Err(profile_error(file, &setting, "use a shell variable name"));
            }
            validate_template(value).map_err(|problem| profile_error(file, &setting, problem))?;
        }
        Ok(Self {
            file: file.into(),
            data,
            bundled,
        })
    }
}

const ROOT_TOKENS: [&str; 3] = ["{scratch}", "{caches}", "{tmp}"];
const REPO_TOKENS: [&str; 2] = ["{repo}", "{worktree_hash}"];

fn validate_template(value: &str) -> Result<(), &'static str> {
    let start = ROOT_TOKENS
        .iter()
        .find_map(|token| value.strip_prefix(token));
    if !start.is_some_and(|suffix| suffix.is_empty() || suffix.starts_with(['/', '\\'])) {
        return Err(
            "start the value with {scratch}, {caches} or {tmp}, followed by an optional path",
        );
    }
    if value.contains('\0') || value.split(['/', '\\']).any(|piece| piece == "..") {
        return Err("the value must stay inside its managed location");
    }
    let mut rest = value;
    while let Some(index) = rest.find(['{', '}']) {
        let tail = &rest[index..];
        rest = ROOT_TOKENS
            .iter()
            .chain(&REPO_TOKENS)
            .find_map(|token| tail.strip_prefix(token))
            .ok_or("the value contains an unknown placeholder or unmatched brace")?;
    }
    Ok(())
}

fn relative_path(value: &str) -> bool {
    value.split(['/', '\\']).all(|component| {
        !component.trim_end_matches(['.', ' ']).is_empty() && !component.contains([':', '\0'])
    })
}

fn profile_error(file: &Path, setting: &str, problem: impl Into<String>) -> ManagedError {
    invalid(
        file,
        setting,
        problem,
        "correct the tool profile and run quickthorn-cli managed config validate",
    )
}

pub(super) fn same_env_name(left: &str, right: &str) -> bool {
    if cfg!(windows) {
        left.eq_ignore_ascii_case(right)
    } else {
        left == right
    }
}

const BUNDLED: [(&str, &str); 11] = [
    ("cargo.toml", include_str!("profiles/cargo.toml")),
    ("sccache.toml", include_str!("profiles/sccache.toml")),
    ("npm.toml", include_str!("profiles/npm.toml")),
    ("pnpm.toml", include_str!("profiles/pnpm.toml")),
    ("jest.toml", include_str!("profiles/jest.toml")),
    ("vitest.toml", include_str!("profiles/vitest.toml")),
    ("playwright.toml", include_str!("profiles/playwright.toml")),
    ("pip.toml", include_str!("profiles/pip.toml")),
    ("uv.toml", include_str!("profiles/uv.toml")),
    ("gradle.toml", include_str!("profiles/gradle.toml")),
    ("go.toml", include_str!("profiles/go.toml")),
];

pub(super) const BUNDLED_IDS: [&str; 11] = [
    "cargo",
    "sccache",
    "go",
    "gradle",
    "npm",
    "pnpm",
    "pip",
    "uv",
    "jest",
    "vitest",
    "playwright",
];

pub(super) fn advisory_only_tools(
    config: &super::config::Config,
) -> Vec<quickthorn_api::ManagedAdvisoryTool> {
    config
        .profile_catalog
        .values()
        .filter(|profile| profile.data.env.is_empty() && !profile.data.folder.is_empty())
        .map(|profile| quickthorn_api::ManagedAdvisoryTool {
            id: profile.data.id.clone(),
            description: profile.data.description.clone(),
            folders: profile
                .data
                .folder
                .iter()
                .map(|label| label.path.clone())
                .collect(),
        })
        .collect()
}
pub(super) fn canonical_repo(file: &Path, repo: &str) -> Result<PathBuf, ManagedError> {
    #[cfg(windows)]
    let path = dunce::canonicalize(repo);
    #[cfg(not(windows))]
    let path = fs::canonicalize(repo);
    let path = path.map_err(|error| {
        invalid(
            file,
            "--repo",
            format!("cannot resolve {repo:?} ({error})"),
            "choose an existing worktree folder",
        )
    })?;
    if !path.is_dir() {
        return Err(invalid(
            file,
            "--repo",
            format!("{repo:?} is not a folder"),
            "choose an existing worktree folder",
        ));
    }
    Ok(path)
}

impl super::ManagedStore {
    pub fn profiles(
        &self,
        repo: Option<&str>,
    ) -> Result<Vec<quickthorn_api::ManagedProfileInfo>, ManagedError> {
        let config = self.config()?.effective;
        let repo = repo
            .map(|repo| canonical_repo(&self.dir.join(super::config::PORTABLE), repo))
            .transpose()?;
        Ok(profile_info(config, repo.as_deref()))
    }
}

pub(super) fn profile_info(
    config: super::config::Config,
    repo: Option<&Path>,
) -> Vec<quickthorn_api::ManagedProfileInfo> {
    use quickthorn_api::{ManagedProfileFolderLabel, ManagedProfileInfo, ManagedProfileSource};
    config
        .profile_catalog
        .into_values()
        .map(|profile| {
            let advisory_folders = repo.as_ref().map_or_else(Vec::new, |repo| {
                profile
                    .data
                    .folder
                    .iter()
                    .map(|label| {
                        let path = repo.join(&label.path);
                        ManagedProfileFolderLabel {
                            exists: path.is_dir(),
                            path: path.display().to_string(),
                            kind: label.kind.clone(),
                        }
                    })
                    .collect()
            });
            ManagedProfileInfo {
                active: config.profiles.contains(&profile.data.id),
                detected: repo.as_ref().is_some_and(|repo| {
                    profile
                        .data
                        .detect
                        .iter()
                        .any(|file| repo.join(file).is_file())
                }),
                id: profile.data.id,
                description: profile.data.description,
                source: if profile.bundled {
                    ManagedProfileSource::Bundled
                } else {
                    ManagedProfileSource::User
                },
                advisory_folders,
            }
        })
        .collect()
}

pub(super) struct RepoVariables {
    name: String,
    hash: String,
}

impl RepoVariables {
    pub(super) fn read(file: &Path, repo: &str) -> Result<Self, ManagedError> {
        let path = canonical_repo(file, repo)?;
        let canonical = path.to_str().ok_or_else(|| {
            invalid(
                file,
                "--repo",
                "the canonical worktree path is not UTF-8",
                "choose a worktree with a UTF-8 path",
            )
        })?;
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        let hash = blake3::hash(canonical.as_bytes()).to_hex()[..12].to_owned();
        Ok(Self {
            name: super::actions::slug(name),
            hash,
        })
    }
}

/// Expanded profile variables that do not depend on a session or worktree (only
/// `{caches}` / `{scratch}`): what the persistent user environment can carry.
pub(super) fn stable_env(
    config: &super::config::Config,
    file: &Path,
) -> Result<std::collections::BTreeMap<String, String>, ManagedError> {
    let expansion = Expansion {
        config,
        file,
        tmp: Path::new(""),
        repo: None,
        shell: ManagedSessionShell::Json,
    };
    let mut out = std::collections::BTreeMap::new();
    for id in &config.profiles {
        let Some(profile) = config.profile_catalog.get(id) else {
            continue;
        };
        for (name, value) in &profile.data.env {
            if value.contains("{tmp}") || REPO_TOKENS.iter().any(|token| value.contains(token)) {
                continue;
            }
            let expanded = expansion.expand(profile, name, value)?;
            out.retain(|key: &String, _| !same_env_name(key, name));
            out.insert(name.clone(), expanded);
        }
    }
    Ok(out)
}

pub(super) struct Expansion<'a> {
    pub(super) config: &'a super::config::Config,
    pub(super) file: &'a Path,
    pub(super) tmp: &'a Path,
    pub(super) repo: Option<&'a RepoVariables>,
    pub(super) shell: ManagedSessionShell,
}

impl Expansion<'_> {
    pub(super) fn apply(
        &self,
        output: &mut quickthorn_api::ManagedSessionEnv,
    ) -> Result<(), ManagedError> {
        for id in &self.config.profiles {
            let profile = self.config.profile_catalog.get(id).ok_or_else(|| {
                invalid(
                    self.file,
                    "profiles",
                    format!("unknown tool profile {id:?}"),
                    "run quickthorn-cli managed profiles list",
                )
            })?;
            if self.repo.is_none()
                && profile
                    .data
                    .env
                    .values()
                    .any(|value| REPO_TOKENS.iter().any(|token| value.contains(token)))
            {
                output.skipped.push(quickthorn_api::SkippedManagedProfile {
                    profile: id.clone(),
                    reason: "This profile needs a worktree path. Pass --repo PATH.".into(),
                });
                continue;
            }
            for (name, value) in &profile.data.env {
                let expanded = self.expand(profile, name, value)?;
                output.env.retain(|key, _| !same_env_name(key, name));
                output.env.insert(name.clone(), expanded);
            }
        }
        Ok(())
    }

    fn expand(&self, profile: &Profile, name: &str, value: &str) -> Result<String, ManagedError> {
        let setting = format!("env.{name}");
        let issue = |reason| profile_error(&profile.file, &setting, reason);
        let token = ROOT_TOKENS
            .iter()
            .copied()
            .find(|token| value.starts_with(token))
            .ok_or_else(|| issue("start the value with a managed location"))?;
        let root = self.location(token)?;
        let mut expanded = root_text(&root, &profile.file, &setting)?.to_owned();
        let mut rest = &value[token.len()..];
        while let Some(index) = rest.find('{') {
            expanded.push_str(&rest[..index]);
            let (placeholder, next) = rest[index..]
                .split_once('}')
                .ok_or_else(|| issue("unclosed placeholder"))?;
            let replacement = match placeholder {
                "{repo" => self.repo.map(|repo| repo.name.clone()),
                "{worktree_hash" => self.repo.map(|repo| repo.hash.clone()),
                "{caches" => Some(
                    root_text(&self.location("{caches}")?, &profile.file, &setting)?.to_owned(),
                ),
                "{scratch" => Some(
                    root_text(&self.location("{scratch}")?, &profile.file, &setting)?.to_owned(),
                ),
                "{tmp" => Some(root_text(self.tmp, &profile.file, &setting)?.to_owned()),
                _ => None,
            };
            expanded.push_str(
                &replacement.ok_or_else(|| issue("this placeholder cannot be expanded"))?,
            );
            rest = next;
        }
        expanded.push_str(rest);
        let root_base = self.location_base(token)?;
        if !inside_location(Path::new(&expanded), root_base) {
            // Windows can reject the filename before cmd has a chance to explain it.
            if self.shell == ManagedSessionShell::Cmd {
                super::sessions::check_cmd_value(self.file, name, &expanded)?;
            }
            return Err(issue("the expanded path must stay inside its managed location without passing through links"));
        }
        Ok(expanded)
    }

    pub(super) fn location(&self, token: &str) -> Result<PathBuf, ManagedError> {
        let (setting, id, bucket) = match token {
            "{scratch}" => ("sessions.scratch", &self.config.sessions.scratch, "scratch"),
            "{caches}" => ("sessions.caches", &self.config.sessions.caches, "cache"),
            "{tmp}" => return Ok(self.tmp.to_path_buf()),
            _ => ("sessions.root", &self.config.sessions.root, "tmp"),
        };
        let root = session_root_config(self.config, self.file, setting, id.as_deref())?;
        root.allocation_dir(bucket).ok_or_else(|| {
            invalid(
                self.file,
                setting,
                format!("location {:?} does not accept {bucket:?} folders", root.id),
                format!(
                    "choose a location configured for {bucket:?} or update root.{}.kinds",
                    root.id
                ),
            )
        })
    }

    fn location_base(&self, token: &str) -> Result<&Path, ManagedError> {
        let (setting, id) = match token {
            "{scratch}" => ("sessions.scratch", &self.config.sessions.scratch),
            "{caches}" => ("sessions.caches", &self.config.sessions.caches),
            "{tmp}" => return Ok(self.tmp),
            _ => ("sessions.root", &self.config.sessions.root),
        };
        session_root_config(self.config, self.file, setting, id.as_deref())?
            .path
            .as_deref()
            .ok_or_else(|| {
                invalid(
                    self.file,
                    setting,
                    "no location path on this machine",
                    format!("give {setting} a local path"),
                )
            })
    }
}

fn root_text<'a>(path: &'a Path, file: &Path, setting: &str) -> Result<&'a str, ManagedError> {
    path.to_str()
        .ok_or_else(|| profile_error(file, setting, "a managed location path is not UTF-8"))
}

pub(super) fn session_root_config<'a>(
    config: &'a super::config::Config,
    file: &Path,
    setting: &str,
    id: Option<&str>,
) -> Result<&'a super::config::EffectiveRoot, ManagedError> {
    id.and_then(|id| config.roots.iter().find(|root| root.id == id))
        .filter(|root| root.path.is_some())
        .ok_or_else(|| {
            let problem = match id {
                Some(id) => format!("location {id:?} has no path on this machine"),
                None => "no location is selected".into(),
            };
            invalid(file, setting, problem, format!("set {setting} with quickthorn-cli managed config set {setting} <id> and give that location a local path"))
        })
}

fn inside_location(path: &Path, root: &Path) -> bool {
    use std::path::Component;

    let Ok(relative) = path.strip_prefix(root) else {
        return false;
    };
    let mut current = root.to_path_buf();
    for piece in relative.components() {
        let Component::Normal(name) = piece else {
            return false;
        };
        if cfg!(windows) && name.to_string_lossy().contains(':') {
            return false;
        }
        if cfg!(windows)
            && name
                .to_string_lossy()
                .trim_end_matches(['.', ' '])
                .is_empty()
        {
            return false;
        }
        current.push(name);
        match quickthorn_platform::fs_no_follow::metadata(&current) {
            Ok((metadata, false)) if metadata.is_dir() || current == path => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            _ => return false,
        }
    }
    true
}
