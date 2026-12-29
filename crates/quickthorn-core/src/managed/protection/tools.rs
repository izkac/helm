//! Evidence of installation is independent of observed build folders and permissions.
use super::*;
use quickthorn_api::StorageTool;

pub(super) const CATALOG: [(&str, &str, &str); 11] = [
    ("cargo", "Cargo", ""),
    ("sccache", "sccache", "SCCACHE_DIR"),
    ("go", "Go", "GOCACHE"),
    ("gradle", "Gradle", "GRADLE_USER_HOME"),
    ("npm", "npm", "npm_config_cache"),
    ("pnpm", "pnpm", "pnpm_config_store_dir"),
    ("pip", "pip", "PIP_CACHE_DIR"),
    ("uv", "uv", "UV_CACHE_DIR"),
    ("jest", "Jest", ""),
    ("vitest", "Vitest", ""),
    ("playwright", "Playwright", "PLAYWRIGHT_BROWSERS_PATH"),
];

pub(super) fn variable(id: &str) -> Option<&'static str> {
    CATALOG
        .iter()
        .find(|t| t.0 == id && !t.2.is_empty())
        .map(|t| t.2)
}

fn bounded_text(path: &Path) -> Option<String> {
    check_path(path.parent()?).ok()?;
    let file = fs_no_follow::open_regular_file(path).ok()?;
    let mut text = String::new();
    file.take(65536).read_to_string(&mut text).ok()?;
    Some(text)
}

fn overrides(root: &Path, out: &mut Vec<String>) {
    for file in [
        "AGENTS.md",
        "CLAUDE.md",
        "package.json",
        "scripts/test.ps1",
        "scripts/test.sh",
        "scripts/test.cmd",
    ] {
        let path = root.join(file);

        let Some(text) = bounded_text(&path) else {
            continue;
        };
        for (i, line) in text.lines().enumerate() {
            let lower = line.to_ascii_lowercase().replace('\\', "/");
            for (name, tool) in [("jest-tmp", "jest"), ("cargo-tgt", "cargo")] {
                if out.len() < 16 && lower.contains(&format!("/{name}")) {
                    out.push(format!("{}:{} overrides the {} path. For a participating command use quickthorn-cli managed protect run --volume . --growth 1G --tool {} --repo . -- <command> with the correct growth estimate.",path.display(),i+1,tool,tool));
                }
            }
        }
    }
}

// pnpm links are untrusted. Read only the bounded local package store.
fn local_packages(project: &Path) -> Vec<PathBuf> {
    let store = project.join("node_modules/.pnpm");
    if check_path(&store).is_err() {
        return Vec::new();
    }
    let Ok(items) = fs::read_dir(&store) else {
        return Vec::new();
    };
    items
        .take(256)
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let package = [
                "jest",
                "vitest",
                "playwright",
                "@playwright/test",
                "npm",
                "pnpm",
            ]
            .into_iter()
            .find(|pkg| name.starts_with(&format!("{}@", pkg.replace('/', "+"))))?;
            let path = e
                .path()
                .join("node_modules")
                .join(package)
                .join("package.json");
            if check_path(path.parent()?).is_ok() {
                Some(path)
            } else {
                None
            }
        })
        .take(24)
        .collect()
}

fn installations(p: &Policy, notes: &mut Vec<String>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    // Only descend into known installation locations inside approved projects.
    for scope in p.scopes.iter().take(32) {
        if let Err(e) = scope.verify() {
            notes.push(e);
            continue;
        }
        dirs.push(scope.path.clone());
        let Ok(entries) = fs::read_dir(&scope.path) else {
            notes.push(format!("Cannot inspect {}", scope.path.display()));
            continue;
        };
        for e in entries.take(64).flatten() {
            if dirs.len() >= 128 {
                break;
            }
            if e.file_type().is_ok_and(|f| f.is_dir() && !f.is_symlink())
                && check_path(&e.path()).is_ok()
                && (e.path().join("package.json").is_file()
                    || e.path().join("AGENTS.md").is_file()
                    || e.path().join("Cargo.toml").is_file())
            {
                dirs.push(e.path());
            }
        }
    }
    dirs
}

pub(super) fn detect(
    dir: &Path,
    p: &Policy,
    notes: &mut Vec<String>,
    warnings: &mut Vec<String>,
) -> Vec<StorageTool> {
    let pref = &p.preferences;
    let previous =
        match read::<super::super::wiring::WiringState>(dir, super::super::wiring::STATE_FILE) {
            Ok(state) => state.unwrap_or_default(),
            Err(e) => {
                notes.push(format!("Unable to inspect previous redirects: {e}"));
                Default::default()
            }
        };
    let projects = installations(p, notes);
    let local = projects
        .iter()
        .flat_map(|project| local_packages(project))
        .take(256)
        .collect::<Vec<_>>();
    for root in &projects {
        overrides(root, warnings);
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    let bins = std::env::split_paths(&path)
        .filter(|dir| dir.is_absolute() && !dir.to_string_lossy().starts_with(r"\\"))
        .take(96)
        .collect::<Vec<_>>();
    let stores = super::super::wiring::WiringStores::from_env();
    let mut result = vec![];
    for (id, name, var) in CATALOG {
        let mut evidence = vec![];
        for bin in &bins {
            let extensions: &[&str] = if cfg!(windows) {
                &[".exe", ".cmd", ".bat"]
            } else {
                &[""]
            };
            for ext in extensions {
                let exe = bin.join(format!("{id}{ext}"));
                if exe.is_file() {
                    evidence.push(exe);
                    break;
                }
            }
            if evidence.len() >= 4 {
                break;
            }
        }
        let packages: &[&str] = match id {
            "jest" => &["jest"],
            "vitest" => &["vitest"],
            "playwright" => &["@playwright/test", "playwright"],
            "npm" => &["npm"],
            "pnpm" => &["pnpm"],
            _ => &[],
        };
        for project in &projects {
            if evidence.len() >= 8 {
                break;
            }
            for pkg in packages {
                let manifest = project.join("node_modules").join(pkg).join("package.json");
                if manifest.parent().is_some_and(|p| check_path(p).is_ok()) {
                    if let Some(text) = bounded_text(&manifest) {
                        if serde_json::from_str::<serde_json::Value>(&text)
                            .is_ok_and(|m| m["name"] == *pkg && m["version"].is_string())
                        {
                            evidence.push(manifest);
                        }
                    }
                }
            }
        }
        for manifest in &local {
            if packages.is_empty() || evidence.len() >= 8 {
                break;
            }
            if !packages
                .iter()
                .any(|pkg| manifest.ends_with(Path::new(pkg).join("package.json")))
            {
                continue;
            }
            if bounded_text(manifest)
                .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
                .is_some_and(|m| {
                    m["name"]
                        .as_str()
                        .is_some_and(|name| packages.contains(&name))
                        && m["version"].is_string()
                })
            {
                evidence.push(manifest.clone());
            }
        }
        evidence.sort();
        evidence.dedup();
        let selected = !pref.excluded_tools.iter().any(|x| x == id);
        let owner = previous.user_env.get(var);
        let routed = pref.routes.iter().any(|x| x == id) || owner.is_some();
        let installed = !evidence.is_empty();
        let path = if var.is_empty() {
            None
        } else {
            match stores.user_env.get(var) {
                Ok(Some(value)) => Some(PathBuf::from(value.value)),
                Ok(None) if routed => None,
                Ok(None) => std::env::var_os(var).map(PathBuf::from),
                Err(_) => {
                    notes.push(format!("Cannot inspect the current {name} cache setting."));
                    None
                }
            }
        };
        if !installed && selected && !routed && path.is_none() {
            continue;
        }
        let can_route = var.is_empty() || cfg!(any(windows, target_os = "linux"));
        let capability = match id {
            _ if owner.is_some_and(|o| path.as_deref() != Some(Path::new(&o.written))) => {
                "Cache path changed outside Quickthorn"
            }
            _ if !selected => "Excluded",
            _ if !can_route => "Monitor only",
            "cargo" if routed => "Separate build per worktree",
            _ if var.is_empty() && routed => "Commands started through Quickthorn",
            _ if routed => "Cache path configured",
            _ if path.is_some() => "Existing cache unchanged",
            _ => "Monitor only",
        };
        result.push(StorageTool {
            id: id.into(),
            name: name.into(),
            selected,
            installed,
            evidence,
            capability: capability.into(),
            can_route,
            routed,
            path,
            cleanup: selected && p.automatic && pref.cleanup_tools.iter().any(|x| x == id),
        });
    }
    result
}

pub(super) fn update(p: &mut Policy, r: &StorageRequest) -> Result<()> {
    let prefs = &mut p.preferences;
    for ids in [&r.excluded_tools, &r.routes, &r.cleanup_tools]
        .into_iter()
        .flatten()
        .chain(std::iter::once(&r.restore))
    {
        if ids.iter().any(|id| !CATALOG.iter().any(|t| t.0 == id)) {
            return Err("Unknown developer tool. Refresh the detected list.".into());
        }
    }
    if let Some(ids) = &r.excluded_tools {
        prefs.excluded_tools = ids.clone();
    }
    if let Some(ids) = &r.cleanup_tools {
        if ids.iter().any(|id| id != "cargo") {
            return Err("Only verified Cargo intermediates support automatic tool cleanup.".into());
        }
        prefs.cleanup_tools = ids.clone();
    }
    prefs
        .cleanup_tools
        .retain(|id| !prefs.excluded_tools.contains(id));
    if let Some(paths) = &r.protect_folders {
        let mut protected = vec![];
        for path in paths {
            check_path(path)?;
            let absolute = canonicalize(path).map_err(|e| e.to_string())?;
            if !p.scopes.iter().any(|s| absolute.starts_with(&s.path)) {
                return Err("Protect a path inside a monitored folder.".into());
            }
            protected.push(absolute);
        }
        prefs.protect_folders = protected;
    }
    if let Some(home) = &r.home {
        if !prefs.routes.is_empty() && r.routes.is_none() && prefs.home.as_ref() != Some(home) {
            return Err(
                "Review the current tool routes along with the new developer folder.".into(),
            );
        }
        check_path(home)?;
        let path = canonicalize(home).map_err(|e| e.to_string())?;
        if super::super::is_volume_root(&path) {
            return Err("Choose a developer folder inside a local drive.".into());
        }
        p.home_identity = Some(key(&path)?);
        prefs.home = Some(path);
    }
    if let Some(routes) = &r.routes {
        for tool in routes {
            if !prefs.routes.contains(tool) && prefs.excluded_tools.contains(tool) {
                return Err("Select a tool before organizing its files.".into());
            }
        }
        prefs.routes = routes.clone();
    }
    prefs.routes.retain(|id| !r.restore.contains(id));
    if !prefs.routes.is_empty() && prefs.home.is_none() {
        return Err("Choose a developer folder before organizing new output.".into());
    }
    Ok(())
}

pub(super) fn skip(p: &Policy, path: &Path, kind: &str) -> bool {
    if p.preferences.protect_folders.iter().any(|f| {
        path.starts_with(f)
            || (matches!(kind, "Cargo incremental" | "Temporary session") && f.starts_with(path))
    }) {
        return true;
    }
    if kind == "Temporary session" && !p.preferences.excluded_tools.is_empty() {
        match super::super::lease::read_disk(&super::super::lease::path_in(&path)) {
            Ok(Some(lease)) => return p.preferences.excluded_tools.contains(&lease.producer),
            _ => return true,
        }
    }
    let id = match kind {
        "Cargo incremental" | "Cargo output" => "cargo",
        "Test output" if path.ends_with("jest-tmp") => "jest",
        "Test output" if path.ends_with("playwright-report") => "playwright",
        _ => kind,
    };
    p.preferences.excluded_tools.iter().any(|n| n == id)
}
