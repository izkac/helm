use quickthorn_api::{LocationInfo, LocationKind, PaneSide};

const BINARY_UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LocationRow {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) kind: &'static str,
    pub(crate) root: String,
    pub(crate) capacity: String,
    pub(crate) group: &'static str,
    pub(crate) connection_id: Option<String>,
}

impl From<LocationInfo> for LocationRow {
    fn from(location: LocationInfo) -> Self {
        Self {
            id: location.id,
            label: location.label,
            kind: kind_label(location.kind),
            root: location.root.as_str().to_string(),
            capacity: if location.kind == LocationKind::GitWorktree
                && location.availability == quickthorn_api::LocationAvailability::Unavailable
            {
                "Missing".to_string()
            } else {
                capacity_text(location.total_bytes, location.available_bytes)
            },
            group: match location.kind {
                LocationKind::System | LocationKind::Local => "This device",
                LocationKind::Managed => "Managed",
                LocationKind::GitWorktree => "Git worktrees",
                LocationKind::Network | LocationKind::Remote => "Other connected",
            },
            connection_id: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LocationPickerState {
    target: PaneSide,
    rows: Vec<LocationRow>,
    selected: Option<usize>,
    pub(crate) capture: Option<(quickthorn_api::TabId, u64)>,
    pub(crate) filter: String,
}

impl LocationPickerState {
    pub(crate) fn new(target: PaneSide, locations: Vec<LocationInfo>) -> Self {
        let rows: Vec<_> = locations.into_iter().map(LocationRow::from).collect();
        let selected = (!rows.is_empty()).then_some(0);
        Self {
            target,
            rows,
            selected,
            capture: None,
            filter: String::new(),
        }
    }

    pub(crate) fn target(&self) -> PaneSide {
        self.target
    }

    #[cfg(test)]
    pub(crate) fn rows(&self) -> &[LocationRow] {
        &self.rows
    }

    #[cfg(test)]
    pub(crate) fn selected_index(&self) -> Option<usize> {
        self.selected
    }

    pub(crate) fn selected(&self) -> Option<&LocationRow> {
        self.selected.and_then(|index| self.rows.get(index))
    }

    pub(crate) fn move_up(&mut self) {
        if let Some(selected) = self.selected {
            self.selected = (0..selected)
                .rev()
                .find(|index| self.matches(&self.rows[*index]))
                .or(Some(selected));
        }
    }

    pub(crate) fn move_down(&mut self) {
        if let Some(selected) = self.selected {
            self.selected = (selected + 1..self.rows.len())
                .find(|index| self.matches(&self.rows[*index]))
                .or(Some(selected));
        }
    }

    pub(crate) fn visible_rows(&self, limit: usize) -> Vec<&LocationRow> {
        if limit == 0 {
            return Vec::new();
        }
        let start = self.selected.map_or(0, |selected| {
            selected.saturating_add(1).saturating_sub(limit)
        });
        self.rows
            .iter()
            .enumerate()
            .filter(|(_, row)| self.matches(row))
            .filter(|(index, _)| *index >= start)
            .map(|(_, row)| row)
            .take(limit)
            .collect()
    }

    fn matches(&self, row: &LocationRow) -> bool {
        format!("{} {}", row.label, row.root)
            .to_lowercase()
            .contains(&self.filter.to_lowercase())
    }

    pub(crate) fn search(&mut self, filter: String) {
        self.filter = filter;
        if self
            .selected
            .is_none_or(|index| !self.matches(&self.rows[index]))
        {
            self.selected = self.rows.iter().position(|row| self.matches(row));
        }
    }

    pub(crate) fn add_saved(&mut self, connections: Vec<quickthorn_api::ConnectionInfo>) {
        for connection in connections {
            if self.rows.iter().any(|row| row.id == connection.location_id) {
                continue;
            }
            self.rows.push(LocationRow {
                id: format!("saved:{}", connection.id),
                label: connection.nickname,
                kind: match connection.kind {
                    quickthorn_api::ConnectionKind::Smb => "SMB",
                    quickthorn_api::ConnectionKind::Sftp => "SFTP",
                    quickthorn_api::ConnectionKind::Ftp => "FTP (unencrypted)",
                    quickthorn_api::ConnectionKind::Ftps => "FTPS",
                    quickthorn_api::ConnectionKind::WebDav => {
                        if connection.transport.unencrypted == Some(true) {
                            "WebDAV (unencrypted)"
                        } else {
                            "WebDAV"
                        }
                    }
                },
                root: match connection.kind {
                    quickthorn_api::ConnectionKind::Smb => format!(
                        "smb://{}/{}",
                        connection.host,
                        connection.share.unwrap_or_default()
                    ),
                    kind => format!(
                        "{}://{}@{}:{}",
                        kind.as_str(),
                        connection.username,
                        connection.host,
                        connection.port
                    ),
                },
                capacity: if connection.connected {
                    "Connected".into()
                } else {
                    "Saved; not mounted".into()
                },
                group: "Saved",
                connection_id: Some(connection.id),
            });
        }
        if self.selected.is_none() && !self.rows.is_empty() {
            self.selected = Some(0);
        }
    }
}

fn kind_label(kind: LocationKind) -> &'static str {
    match kind {
        LocationKind::System => "System",
        LocationKind::Local => "Local",
        LocationKind::Network => "Network",
        LocationKind::Remote => "Remote",
        LocationKind::Managed => "Managed",
        LocationKind::GitWorktree => "Worktree",
    }
}

fn capacity_text(total: Option<u64>, available: Option<u64>) -> String {
    match (total, available) {
        (Some(total), Some(available)) => format!(
            "{} free of {}",
            format_binary_bytes(available, true),
            format_binary_bytes(total, false)
        ),
        _ => "Space unknown".to_string(),
    }
}

fn format_binary_bytes(bytes: u64, one_decimal: bool) -> String {
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < BINARY_UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        return format!("{bytes} {}", BINARY_UNITS[unit]);
    }
    if one_decimal || value.fract() != 0.0 {
        format!("{value:.1} {}", BINARY_UNITS[unit])
    } else {
        format!("{value:.0} {}", BINARY_UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use quickthorn_api::{LocationAvailability, LocationInfo, LocationKind, PaneSide, VPathRepr};

    use super::LocationPickerState;

    fn location(
        id: &str,
        label: &str,
        kind: LocationKind,
        root: &str,
        capacity: Option<(u64, u64)>,
    ) -> LocationInfo {
        LocationInfo {
            transport: Default::default(),
            id: id.to_string(),
            label: label.to_string(),
            kind,
            root: VPathRepr::new(root),
            availability: LocationAvailability::Available,
            total_bytes: capacity.map(|(total, _)| total),
            available_bytes: capacity.map(|(_, available)| available),
            smb_identity: None,
            capabilities: None,
        }
    }

    #[test]
    fn locations_projection_and_state_are_bounded() {
        let gib = 1024_u64.pow(3);
        let locations = vec![
            location(
                "system",
                "System",
                LocationKind::System,
                "/",
                Some((256 * gib, 12 * gib)),
            ),
            location("local", "Local", LocationKind::Local, "/mnt/local", None),
            location(
                "network",
                "Network",
                LocationKind::Network,
                "/mnt/network",
                None,
            ),
        ];

        let mut picker = LocationPickerState::new(PaneSide::Right, locations);

        assert_eq!(picker.target(), PaneSide::Right);
        assert_eq!(picker.rows()[0].kind, "System");
        assert_eq!(picker.rows()[0].root, "/");
        assert_eq!(picker.rows()[0].capacity, "12.0 GiB free of 256 GiB");
        assert_eq!(picker.rows()[1].capacity, "Space unknown");
        assert_eq!(picker.selected_index(), Some(0));

        picker.move_down();
        picker.move_down();
        picker.move_down();
        assert_eq!(picker.selected_index(), Some(2));

        let visible = picker.visible_rows(2);
        assert_eq!(visible.len(), 2);
        assert_eq!(visible[0].id, "local");
        assert_eq!(visible[1].id, "network");
    }

    #[test]
    fn managed_location_maps_to_managed_group_and_kind() {
        let picker = LocationPickerState::new(
            PaneSide::Left,
            vec![location(
                "managed:work",
                "Managed: work",
                LocationKind::Managed,
                "/mnt/work",
                None,
            )],
        );
        assert_eq!(picker.rows().len(), 1);
        assert_eq!(picker.rows()[0].group, "Managed");
        assert_eq!(picker.rows()[0].kind, "Managed");
    }
}
