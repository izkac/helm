use super::super::{actions::new_lease_file, lease::Lease};
use super::*;
use std::ffi::OsString;

pub(super) struct Launch {
    pub env: BTreeMap<String, String>,
    pub repo: PathBuf,
    pub path: PathBuf,
    id: String,
    policy: Policy,
    lease: Option<Lease>,
    identity: Option<(String, String)>,
}

impl Launch {
    fn plan(store: &ManagedStore, id: &str, repo: &Path) -> Result<Self> {
        let policy = policy(&store.dir)?;
        let pref = &policy.preferences;
        if !policy.enabled
            || !pref.routes.iter().any(|t| t == id)
            || pref.excluded_tools.iter().any(|t| t == id)
            || !tools::CATALOG.iter().any(|t| t.0 == id)
        {
            return Err("Select and approve this tool in Developer Storage first.".into());
        }
        check_path(repo)?;
        let repo = canonicalize(repo).map_err(|e| e.to_string())?;
        let root = routing::home(&policy)?;
        let mut env = BTreeMap::new();
        let path = if id == "cargo" {
            let hash = blake3::hash(repo.as_os_str().as_encoded_bytes()).to_hex();
            let path = root.join("builds/cargo").join(&hash[..24]);
            env.insert("CARGO_TARGET_DIR".into(), path.display().to_string());
            path
        } else if let Some(var) = tools::variable(id) {
            let path = root.join("cache").join(id);
            env.insert(var.into(), path.display().to_string());
            path
        } else {
            let path = root
                .join("temp")
                .join(id)
                .join(revision().replace(':', "-"));
            for name in ["TMP", "TEMP", "TMPDIR"] {
                env.insert(name.into(), path.join("tmp").display().to_string());
            }
            path
        };
        routing::directory(root, &path, false)?;
        Ok(Self {
            env,
            repo,
            path,
            id: id.into(),
            policy,
            lease: None,
            identity: None,
        })
    }
    pub(super) fn volume(&self) -> Result<String> {
        Ok(key(routing::home(&self.policy)?)?.0)
    }
    pub(super) fn prepare(&mut self, store: &ManagedStore) -> Result<()> {
        let _guard = store.lock_writer().map_err(|e| e.to_string())?;
        if policy(&store.dir)? != self.policy {
            return Err("Tool settings changed before launch. Retry.".into());
        }
        let root = routing::home(&self.policy)?;
        if self.env.contains_key("TMP") {
            let parent = self.path.parent().ok_or("Missing session folder")?;
            routing::directory(root, parent, true)?;
            fs::create_dir(&self.path).map_err(|e| e.to_string())?;
            check_path(&self.path)?;
            self.identity = Some(key(&self.path)?);
            let pid = std::process::id();
            let lease = Lease::for_session(
                self.path.display().to_string(),
                "tmp".into(),
                None,
                revision(),
                &self.id,
                now(),
                quickthorn_platform::process_identity::start_time(pid).map(|t| (pid, t)),
            )
            .map_err(|e| e.to_string())?;
            new_lease_file(&self.path, &lease).map_err(|e| e.to_string())?;
            routing::directory(root, &self.path.join("tmp"), true)?;
            self.lease = Some(lease);
        } else {
            routing::directory(root, &self.path, true)?;
        }
        Ok(())
    }
    pub(super) fn finish(&mut self, code: i32, lost: Option<&str>) -> Result<()> {
        let Some(lease) = &mut self.lease else {
            return Ok(());
        };
        check_path(&self.path)?;
        if Some(key(&self.path)?) != self.identity {
            return Err("Session folder replaced.".into());
        }
        let saved = super::super::lease::read_disk(&super::super::lease::path_in(&self.path))
            .map_err(|e| e.to_string())?
            .ok_or("Session record missing")?;
        if saved.session != lease.session
            || saved.encode().map_err(|e| e.to_string())?
                != lease.encode().map_err(|e| e.to_string())?
        {
            return Err("Session record changed.".into());
        }
        if let Some(reason) = lost {
            lease.record_supervision_lost(reason.into(), Some(code))
        } else {
            lease.end_with_exit_code(now(), code)
        }
        .map_err(|e| e.to_string())?;
        new_lease_file(&self.path, lease).map_err(|e| e.to_string())
    }
}
impl ManagedStore {
    pub fn preview_tool(&self, id: &str, repo: &Path) -> Result<BTreeMap<String, String>> {
        Ok(Launch::plan(self, id, repo)?.env)
    }
    pub fn run_tool(
        &self,
        volumes: &[PathBuf],
        growth: &[String],
        argv: &[OsString],
        wait: u64,
        id: &str,
        repo: &Path,
    ) -> Result<i32> {
        let launch = Launch::plan(self, id, repo)?;
        self.admit(volumes, growth, argv, wait, Some(launch))
    }
}
