use super::{text_key, Action, KeyCode, KeyEvent, KeyEventKind};
use quickthorn_api::{StorageAction as Op, StorageReport, StorageRequest};

#[derive(Default, Debug, Clone)]
pub(super) struct Storage {
    current: Option<StorageReport>,
    request: Option<StorageRequest>,
    preview: Option<StorageRequest>,
    previous: Option<StorageReport>,
    folder: String,
    tool_index: Option<usize>,
    excluded: Vec<String>,
    routes: Vec<String>,
    restore: Vec<String>,
    home: String,
    home_focus: bool,
    drive: usize,
    removed: Vec<std::path::PathBuf>,
    protected: Vec<std::path::PathBuf>,
    size: String,
    editing: bool,
    size_focus: bool,
    automatic: bool,
    manual: bool,
    page: usize,
    refreshed: Option<std::time::Instant>,
}

impl Storage {
    pub fn refresh_due(&mut self) -> Option<Action> {
        if self.editing
            || self.preview.is_some()
            || self.request.is_some()
            || self.current.as_ref()?.total > 0
        {
            return None;
        }
        (self.refreshed?.elapsed().as_secs() >= 30).then(|| self.status())
    }
    pub fn status(&mut self) -> Action {
        self.send(StorageRequest::default())
    }
    fn send(&mut self, req: StorageRequest) -> Action {
        self.request = Some(req.clone());
        Action::Storage(Box::new(req))
    }
    pub fn report(&mut self, report: StorageReport) {
        let Some(mut req) = self.request.take() else {
            return;
        };
        if req.dry_run {
            req.plan = report.plan.clone();
            req.yes = true;
            req.dry_run = false;
            self.preview = Some(req);
            self.previous = self.current.take();
        } else {
            self.preview = None;
            self.previous = None;
            self.editing = !report.enabled;
            self.size = if report.enabled {
                String::new()
            } else {
                "15G".into()
            };
            self.folder.clear();
            self.automatic = report.automatic;
            self.manual = report.enabled && !report.scheduled_requested;
            self.page = req.offset;
            self.tool_index = None;
            self.excluded = report.preferences.excluded_tools.clone();
            self.routes = report.preferences.routes.clone();
            self.restore.clear();
            self.protected = report.preferences.protect_folders.clone();
            self.home = report
                .preferences
                .home
                .as_ref()
                .or(report.suggested_home.as_ref())
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            self.home_focus = false;
            self.removed.clear();
        }
        self.current = Some(report);
        self.refreshed = Some(std::time::Instant::now());
    }
    pub fn back(&mut self) -> bool {
        if self.request.is_some() {
            return false;
        }
        if self.preview.take().is_some() {
            self.current = self.previous.take();
            return true;
        }
        if self.tool_index.take().is_some() {
            return true;
        }
        if self.editing && self.current.as_ref().is_some_and(|r| r.enabled) {
            self.request = Some(StorageRequest::default());
            if let Some(saved) = self.current.take() {
                self.report(saved);
            }
            return true;
        }
        false
    }
    pub fn handle(&mut self, event: KeyEvent) -> Option<Action> {
        if event.kind != KeyEventKind::Press {
            return None;
        }
        if let Some(req) = self.request.as_ref() {
            if req.action == Op::Clean && req.yes && event.code == KeyCode::Char('c') {
                return Some(self.send(StorageRequest {
                    action: Op::Cancel,
                    yes: true,
                    ..Default::default()
                }));
            }
            return None;
        }
        if let Some(req) = self.preview.as_ref() {
            if event.code == KeyCode::Enter
                && (req.action != Op::Clean || self.current.as_ref()?.estimated > 0)
            {
                let pending = self.preview.take()?;
                return Some(self.send(pending));
            }
            return None;
        }
        let mut req = StorageRequest {
            limit: 3,
            ..Default::default()
        };
        let current = self.current.as_ref()?;
        if let Some(i) = self.tool_index {
            let n = current.tools.len();
            match event.code {
                KeyCode::Up => self.tool_index = Some(i.saturating_sub(1)),
                KeyCode::Down => self.tool_index = Some((i + 1).min(n.saturating_sub(1))),
                KeyCode::Char('r') if current.tools.get(i)?.routed => {
                    let id = &current.tools.get(i)?.id;
                    if self.restore.contains(id) {
                        self.restore.retain(|v| v != id);
                    } else {
                        self.restore.push(id.clone());
                    }
                }
                KeyCode::Char(' ') | KeyCode::Char('o') => {
                    let tool = current.tools.get(i)?;
                    let values = if event.code == KeyCode::Char('o') {
                        if !tool.can_route || self.excluded.contains(&tool.id) {
                            return None;
                        }
                        &mut self.routes
                    } else {
                        &mut self.excluded
                    };
                    if values.contains(&tool.id) {
                        values.retain(|v| v != &tool.id);
                    } else {
                        values.push(tool.id.clone());
                    }
                }
                KeyCode::Char('a') => {
                    let installed = current
                        .tools
                        .iter()
                        .filter(|t| t.installed)
                        .map(|t| t.id.clone())
                        .collect::<Vec<_>>();
                    let all = installed.iter().all(|id| !self.excluded.contains(id));
                    self.excluded.retain(|id| !installed.contains(id));
                    if all {
                        self.excluded.extend(installed);
                    }
                }
                KeyCode::Tab | KeyCode::F(4) => self.tool_index = None,
                KeyCode::Enter => self.tool_index = None,
                _ => {}
            }
            self.routes.retain(|id| {
                !self.excluded.contains(id) || current.preferences.routes.contains(id)
            });
            return None;
        }
        if self.editing {
            match event.code {
                KeyCode::F(4) => self.tool_index = Some(0),
                KeyCode::F(5) => self.home_focus = !self.home_focus,
                KeyCode::F(6) => {
                    let paths = current
                        .drives
                        .iter()
                        .flat_map(|d| d.folders.iter().map(|p| (p, d.reserve)))
                        .collect::<Vec<_>>();
                    if !paths.is_empty() {
                        let (path, reserve) = paths[self.drive % paths.len()];
                        self.drive += 1;
                        self.folder = path.display().to_string();
                        self.size = reserve.to_string();
                    }
                }
                KeyCode::F(7) if !self.folder.is_empty() => {
                    let path = std::path::PathBuf::from(&self.folder);
                    if self.protected.contains(&path) {
                        self.protected.retain(|v| v != &path);
                    } else {
                        self.protected.push(path);
                    }
                }
                KeyCode::F(8) if !self.folder.is_empty() => {
                    self.removed.push(std::mem::take(&mut self.folder).into())
                }
                KeyCode::Tab => self.size_focus = !self.size_focus,
                KeyCode::F(2) if !self.manual => self.automatic = !self.automatic,
                KeyCode::F(3) => {
                    self.manual = !self.manual;
                    self.automatic = false;
                }
                KeyCode::Enter => {
                    req.action = Op::Configure;
                    req.dry_run = true;
                    if !self.folder.is_empty() {
                        req.watch.push(self.folder.clone().into());
                    }
                    req.forget = self.removed.clone();
                    req.protect_folders = Some(self.protected.clone());
                    req.excluded_tools = Some(self.excluded.clone());
                    if self.routes != current.preferences.routes
                        || !self.routes.is_empty()
                            && current
                                .preferences
                                .home
                                .as_ref()
                                .is_none_or(|p| p.to_string_lossy() != self.home)
                    {
                        req.restore = current
                            .preferences
                            .routes
                            .iter()
                            .filter(|v| !self.routes.contains(v))
                            .cloned()
                            .collect();
                        req.routes = Some(self.routes.clone());
                        if !self.home.is_empty() {
                            req.home = Some(self.home.clone().into());
                        }
                    }
                    for id in &self.restore {
                        if !req.restore.contains(id) {
                            req.restore.push(id.clone());
                        }
                    }
                    if self.automatic && !current.automatic {
                        req.cleanup_tools = Some(
                            current
                                .tools
                                .iter()
                                .filter(|t| {
                                    t.id == "cargo" && t.installed && !self.excluded.contains(&t.id)
                                })
                                .map(|t| t.id.clone())
                                .collect(),
                        );
                    }
                    req.keep_free = self.size.clone();
                    req.manual = self.manual;
                    req.automatic = self.automatic;
                    return Some(self.send(req));
                }
                _ => {
                    text_key(
                        if self.home_focus {
                            &mut self.home
                        } else if self.size_focus {
                            &mut self.size
                        } else {
                            &mut self.folder
                        },
                        &mut false,
                        event,
                    );
                }
            }
            return None;
        }
        req.action = match event.code {
            KeyCode::Char('t') => {
                self.editing = true;
                self.tool_index = Some(0);
                return None;
            }
            KeyCode::Char('a') => {
                self.editing = true;
                return None;
            }
            KeyCode::Char('r') => Op::Scan,
            KeyCode::Char('f') => Op::Clean,
            KeyCode::Char('d') => Op::Disable,
            KeyCode::Char('p') => Op::Repair,
            KeyCode::Char('c') => Op::Cancel,
            KeyCode::PageUp => {
                req.offset = self.page.saturating_sub(3);
                Op::Scan
            }
            KeyCode::PageDown if self.page + 3 < self.current.as_ref()?.total => {
                req.offset = self.page + 3;
                Op::Scan
            }
            KeyCode::Enter => Op::Status,
            _ => return None,
        };
        req.dry_run = !matches!(req.action, Op::Status | Op::Scan);
        Some(self.send(req))
    }
    pub fn failed(&mut self) {
        self.request = None;
        self.preview = None;
        self.refreshed = Some(std::time::Instant::now());
    }
    pub fn lines(&self) -> Vec<String> {
        let mut lines = vec!["Developer Storage · Protect free space without moving files.".into()];
        if self.request.is_some() {
            lines.push(
                if self
                    .request
                    .as_ref()
                    .is_some_and(|r| r.action == Op::Clean && r.yes)
                {
                    "Removing reviewed files. Press C to stop after the current batch."
                } else {
                    "Checking storage…"
                }
                .into(),
            );
            return lines;
        }
        let Some(r) = &self.current else { return lines };
        if self.editing && self.preview.is_none() {
            let installed = r.tools.iter().filter(|t| t.installed).count();
            let selected = r
                .tools
                .iter()
                .filter(|t| t.installed && !self.excluded.contains(&t.id))
                .count();
            let mark = if selected == 0 {
                " "
            } else if selected == installed {
                "x"
            } else {
                "-"
            };
            let all = format!("A [{mark}] All · {selected} of {installed} detected");
            if let Some(i) = self.tool_index {
                lines.clear();
                lines.push("Developer Storage · Tools".into());
                lines.push("↑/↓ Select · Space Monitor · Esc Back".into());
                lines.push(all);
                if r.tools.is_empty() {
                    lines.push("No tools detected".into());
                }
                for (j, t) in r.tools.iter().enumerate().skip(i.saturating_sub(3)).take(6) {
                    lines.push(format!(
                        "{} [{}] {} · {} {}",
                        if i == j { ">" } else { " " },
                        if self.excluded.contains(&t.id) {
                            " "
                        } else {
                            "x"
                        },
                        t.name,
                        t.capability,
                        if self.restore.contains(&t.id) {
                            "· restore"
                        } else if self.routes.contains(&t.id) {
                            "· organize"
                        } else {
                            ""
                        }
                    ));
                    if i == j {
                        if let Some(path) = &t.path {
                            lines.push(format!("Cache · {}", path.display()));
                        }
                        if let Some(source) = t.evidence.first() {
                            lines.push(format!("Found · {}", source.display()));
                        }
                    }
                }
                return lines;
            }
            lines.push(format!(
                "{} Monitor folder: {}",
                if self.size_focus || self.home_focus {
                    " "
                } else {
                    ">"
                },
                self.folder
            ));
            lines.push(format!(
                "{} Keep free: {}",
                if self.size_focus && !self.home_focus {
                    ">"
                } else {
                    " "
                },
                if self.size.is_empty() {
                    "Existing goal or 15G"
                } else {
                    &self.size
                }
            ));
            lines.push(
                if self.manual {
                    "Manual checks only"
                } else {
                    "Check every five minutes"
                }
                .into(),
            );
            lines.push(
                if self.automatic {
                    "Permanently remove idle build files and expired disposable sessions"
                } else {
                    "Monitor only"
                }
                .into(),
            );
            lines.push(format!(
                "{} Home · {}",
                if self.home_focus { ">" } else { " " },
                self.home
            ));
            lines.push("F4 Tools · F5 Home · F6 Next folder · F7 Protect · F8 Forget".into());
            if !self.protected.is_empty() {
                lines.push(format!(
                    "Always keep · {}",
                    self.protected
                        .iter()
                        .map(|p| p.display().to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            lines.push(format!("F4 Tools · {selected} of {installed} detected"));
            for t in r.tools.iter().take(5) {
                lines.push(format!(
                    "[{}] {} · {}",
                    if self.excluded.contains(&t.id) {
                        " "
                    } else {
                        "x"
                    },
                    t.name,
                    t.capability
                ));
            }
            return lines;
        }
        lines.push(r.health.clone());
        if r.inventory.state == "scanning" || r.in_progress {
            lines.push("Scanning folders".into());
        }
        lines.extend(r.inventory.blocked.iter().chain(&r.overrides).cloned());
        let names = r
            .tools
            .iter()
            .filter(|t| t.installed && t.selected)
            .map(|t| t.name.as_str())
            .collect::<Vec<_>>();
        let summary = match names.len() {
            0 => "No tools selected".into(),
            n if n > 4 => format!("{} +{} more", names[..4].join(", "), n - 4),
            _ => names.join(", "),
        };
        lines.push(format!("T Edit tools ({}) · {summary}", names.len()));
        lines.push(
            if r.automatic {
                "Cleanup · Automatic"
            } else {
                "Cleanup · Manual"
            }
            .into(),
        );
        if let Some(home) = &r.preferences.home {
            lines.push(format!("Developer files · {}", home.display()));
        }
        if !r.preferences.excluded_tools.is_empty() {
            lines.push(format!(
                "Excluded · {}",
                r.preferences
                    .excluded_tools
                    .iter()
                    .map(|id| r
                        .tools
                        .iter()
                        .find(|t| &t.id == id)
                        .map_or(id.as_str(), |t| &t.name))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        let bytes = |n: u64| format!("{:.2} GiB", n as f64 / 1073741824.);
        for d in &r.drives {
            lines.push(format!(
                "{} · {} {} · {} free · keep {} · {} reserved · {} short",
                d.folders
                    .first()
                    .and_then(|path| path.components().next())
                    .map(|part| part.as_os_str().to_string_lossy())
                    .unwrap_or_else(|| d.volume.as_str().into()),
                d.folders.len(),
                if d.folders.len() == 1 {
                    "folder"
                } else {
                    "folders"
                },
                d.free.map(bytes).unwrap_or_else(|| "unknown".into()),
                bytes(d.reserve),
                bytes(d.reserved),
                bytes(d.shortfall)
            ));
            lines.extend(d.folders.iter().map(|p| p.display().to_string()));
        }
        if let Some(t) = r.last_check {
            lines.push(format!(
                "Last check {t} · last recovery {}",
                r.last_recovered.map(bytes).unwrap_or_else(|| "none".into())
            ));
        }
        if r.total > 0 || r.incomplete {
            lines.push(format!(
                "{} items · {} pending · {} eligible{}",
                r.total,
                r.pending_count,
                bytes(r.estimated),
                if r.incomplete { " · partial" } else { "" }
            ));
            for i in &r.items {
                lines.push(format!("{} · {}", i.kind, i.path.display()));
                lines.push(i.reason.clone());
            }
        }
        if r.removed > 0 {
            lines.push(format!(
                "{} removed · {} observed gain",
                r.removed,
                bytes(r.recovered)
            ));
        }
        lines.extend(r.notes.iter().cloned());
        if let Some(req) = &self.preview {
            lines.insert(
                1,
                match req.action {
                    Op::Clean => "Permanently delete eligible output on this page? No undo.",
                    Op::Configure if req.automatic => {
                        "Enable automatic permanent cleanup in all listed folders?"
                    }
                    Op::Configure => "Enable monitoring only? No automatic deletion.",
                    Op::Disable => "Turn off protection and keep existing files?",
                    Op::Repair => "Restore five-minute scheduling?",
                    _ => "Stop ongoing cleanup after the current batch?",
                }
                .into(),
            );
        }
        lines
    }
    pub fn footer(&self) -> &'static str {
        if self.request.is_some() {
            return "Working…  Esc Back";
        }
        if self.tool_index.is_some() {
            "Space Monitor  A All  O Organize  R Restore  Esc Back"
        } else if self.preview.is_some() {
            "Enter Confirm  Esc Back"
        } else if self.editing {
            "Tab Field  F2 Auto cleanup  F3 Manual  Enter Review  Esc Back"
        } else {
            "T Tools  A Edit  R Review  F Free space now  P Repair  C Cancel  D Disable  Enter Refresh"
        }
    }
}
