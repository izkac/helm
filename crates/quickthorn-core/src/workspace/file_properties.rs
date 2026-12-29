//! Which Properties dialog a chosen set opens — decided here, opened elsewhere.
//!
//! Runtime caller: `Query::PropertiesRoute` (`crate::dispatch::handle_query`),
//! which the desktop shell asks before it opens anything and `quickthorn-cli` asks
//! headlessly. Deciding in core is what keeps one definition of "the chosen
//! set" across every file tool: the answer comes from the same
//! [`Workspace::export_files`] snapshot the clipboard and drag handoffs use.
//!
//! Nothing in this module opens, reads, stats or mutates a file, and by
//! default it makes **no native call at all**: the decision comes from the
//! captured entries' OS paths and the platform's item bound, both of which are
//! pure data. Availability is a bounded native call
//! ([`SystemProperties::support`], guarded at 5 s on Linux), and a shell
//! answers this query holding its one workspace lock — so probing here would
//! park navigation and the panel poll behind it. Only a caller that holds no
//! UI lock asks for it (`probe_support`, which `quickthorn-cli` sets and the desktop
//! does not).
//!
//! The handoff itself belongs to the shell, off the workspace lock. That is
//! also where the desktop learns an absent route: a failed handoff carries the
//! platform's own reason into the same fallback dialog this decision would
//! have named.

use std::{path::PathBuf, sync::Arc};

use quickthorn_api::{FileExport, FileSource, FolderTarget, PropertiesRoute, PropertiesRouteKind};
use quickthorn_platform::file_properties::{
    OsSystemProperties, PropertiesError, PropertiesRequest, Support, SystemProperties,
};

use crate::Result;

use super::Workspace;

/// Every fallback reason opens with this sentence, so the shell always shows
/// the same "why" whatever the cause was — a missing OS path, a route this
/// system does not have, or a set too large for the platform dialog.
pub(crate) const FALLBACK_REASON: &str = "System dialog unavailable for these files";

/// Default production route for new workspaces.
pub(super) fn default_system_properties() -> Arc<dyn SystemProperties> {
    Arc::new(OsSystemProperties)
}

fn fallback(detail: impl std::fmt::Display) -> PropertiesRoute {
    PropertiesRoute {
        route: PropertiesRouteKind::Fallback,
        reason: Some(format!("{FALLBACK_REASON}: {detail}")),
        paths: Vec::new(),
    }
}

impl Workspace {
    /// Replace the system properties route (tests inject
    /// [`quickthorn_platform::file_properties::FakeSystemProperties`]).
    pub fn set_system_properties(&mut self, properties: Arc<dyn SystemProperties>) {
        self.system_properties = properties;
    }

    /// Borrow the workspace system properties route.
    pub fn system_properties(&self) -> &dyn SystemProperties {
        self.system_properties.as_ref()
    }

    /// Decide the Properties route for `source`'s chosen set.
    ///
    /// The system dialog is chosen only when **every** entry has an OS path
    /// and the set fits the platform's item bound. Anything else falls back to
    /// Quickthorn's own dialog with a stated reason and an empty path list — the set
    /// is never split and no entry is ever dropped to make the system route
    /// apply.
    ///
    /// `probe_support` additionally asks the platform whether the route exists
    /// on this machine. It is a bounded **native call**, so only a caller that
    /// holds no UI lock passes `true` (`quickthorn-cli`); the desktop passes `false`
    /// and learns an absent route from the handoff, off its lock. Whichever
    /// way the caller asks, a set that cannot take the system route still gets
    /// the same fallback with a stated reason.
    ///
    /// # Errors
    /// Whatever [`Workspace::export_files`] refuses: a stale identity, an
    /// empty pane ([`crate::CoreError::NothingChosen`]) or a name that cannot
    /// be represented exactly. A refusal to *capture* is not a fallback — the
    /// question "which route" has no answer when there is no chosen set.
    pub fn properties_route(
        &self,
        source: FileSource,
        probe_support: bool,
    ) -> Result<PropertiesRoute> {
        let capture = self.export_files(
            source.source_id,
            source.pane,
            source.tab,
            source.generation,
            source.fallback_index,
            // The system route needs OS paths, but a set that lacks them is a
            // fallback, never a refusal — so capture the way Quickthorn's own dialog
            // does and decide from what came back.
            false,
        )?;
        Ok(self.route_for_capture(&capture, probe_support))
    }

    /// Decide the Properties route for a background menu's captured folder
    /// itself — the same decision as [`Self::properties_route`], over a
    /// one-entry capture of that folder, so marked files never reach it.
    ///
    /// # Errors
    /// [`crate::CoreError::ContextScopeStale`] once the pane no longer shows
    /// that folder from the captured listing (see
    /// [`Workspace::export_folder`]); never a route for another folder.
    pub fn folder_properties_route(
        &self,
        folder: &FolderTarget,
        probe_support: bool,
    ) -> Result<PropertiesRoute> {
        let capture = self.export_folder(folder)?;
        Ok(self.route_for_capture(&capture, probe_support))
    }

    fn route_for_capture(&self, capture: &FileExport, probe_support: bool) -> PropertiesRoute {
        // Bound the set before materialising any path, exactly as the platform
        // port intends: several file managers open one window per item.
        if let Err(PropertiesError::Refused(reason) | PropertiesError::Unavailable(reason)) =
            PropertiesRequest::check_count(capture.entries.len())
        {
            return fallback(reason);
        }
        let mut paths = Vec::with_capacity(capture.entries.len());
        for entry in &capture.entries {
            match &entry.os_path {
                Some(path) => paths.push(PathBuf::from(path)),
                // All-or-nothing: one archive member or remote entry sends the
                // whole set to Quickthorn's dialog, and the entry is named so the
                // reason is about a file the user can recognise.
                None => {
                    return fallback(format!(
                        "{} has no OS path Quickthorn can hand over",
                        entry.name
                    ))
                }
            }
        }
        // The one native call this decision can make, and only for a caller
        // that asked for it while holding no UI lock.
        if probe_support {
            if let Support::Unavailable(reason) = self.system_properties.support() {
                return fallback(reason);
            }
        }
        // Validate through the platform's own bounded request type, so a path
        // the platform would refuse falls back here instead of failing later
        // with the dialog already promised.
        let request = match PropertiesRequest::new(paths) {
            Ok(request) => request,
            Err(PropertiesError::Refused(reason) | PropertiesError::Unavailable(reason)) => {
                return fallback(reason)
            }
        };
        let mut exact = Vec::with_capacity(request.paths().len());
        for path in request.paths() {
            match path.to_str() {
                Some(text) => exact.push(text.to_owned()),
                None => {
                    return fallback(format!(
                        "{} has no exactly representable OS path",
                        path.display()
                    ))
                }
            }
        }
        PropertiesRoute {
            route: PropertiesRouteKind::System,
            reason: None,
            paths: exact,
        }
    }
}
