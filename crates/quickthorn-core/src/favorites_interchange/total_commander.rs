use std::collections::BTreeMap;

use quickthorn_api::{
    FavoritesImportBound, FavoritesImportNoteKind, FavoritesImportOptions, FavoritesImportSource,
    FavoritesInterchangeError,
};

use super::{note, MenuBuilder, ParsedFavoritesSource, SafeImportText, MAX_FOREIGN_SOURCE_BYTES};

#[derive(Default)]
pub(super) struct IniRecord {
    pub menu: Option<Result<String, ()>>,
    pub command: Option<Result<String, ()>>,
    pub path: Option<Result<String, ()>>,
}

pub(super) struct DirMenu {
    pub records: BTreeMap<usize, IniRecord>,
    pub redirect: Option<Result<String, ()>>,
}

pub fn parse_total_commander(
    bytes: &[u8],
    options: &FavoritesImportOptions,
) -> Result<ParsedFavoritesSource, FavoritesInterchangeError> {
    if bytes.len() as u64 > MAX_FOREIGN_SOURCE_BYTES {
        return Err(FavoritesInterchangeError::LimitExceeded {
            bound: FavoritesImportBound::SourceBytes,
            limit: MAX_FOREIGN_SOURCE_BYTES,
        });
    }
    let menu = super::tc_encoding::decode_menu(bytes, &options.encoding)?;
    let mut builder = MenuBuilder::new(FavoritesImportSource::TotalCommander);
    if let Some(value) = menu.redirect {
        let value = SafeImportText::new(value.as_deref().unwrap_or("[undecodable redirect]"));
        let detail = value.as_str().chars().take(256).collect();
        builder.parsed.reports.push(note(
            FavoritesImportNoteKind::RedirectNotFollowed,
            Some(detail),
        ));
    }
    let mut expected = 1;
    let mut ignored = Vec::new();
    let mut gap = None;
    for (number, record) in menu.records {
        if number != expected || gap.is_some() || record.menu.is_none() {
            gap.get_or_insert(expected);
            let keys = [
                ("menu", record.menu.is_some()),
                ("cmd", record.command.is_some()),
                ("path", record.path.is_some()),
            ]
            .into_iter()
            .filter(|(_, present)| *present)
            .map(|(prefix, _)| format!("{prefix}{number}"))
            .collect::<Vec<_>>()
            .join("/");
            ignored.push(keys);
            continue;
        }
        let Some(label) = record.menu else {
            continue;
        };
        expected = expected.saturating_add(1);
        builder.push(
            format!("menu{number}"),
            label,
            record.command.unwrap_or_else(|| Ok(String::new())),
            record.path,
            true,
            false,
        )?;
    }
    if let (Some(gap), Some(first), Some(last)) = (gap, ignored.first(), ignored.last()) {
        builder.parsed.reports.push(note(
            FavoritesImportNoteKind::IgnoredAfterGap,
            Some(format!(
                "Ignored {} numbered entries after missing menu{gap}; first {first}, last {last}",
                ignored.len()
            )),
        ));
    }
    Ok(builder.finish())
}

pub(super) fn insert_value(menu: &mut DirMenu, key: &str, value: Result<String, ()>) {
    if key.eq_ignore_ascii_case("RedirectSection") {
        menu.redirect = Some(value);
        return;
    }
    for prefix in ["menu", "cmd", "path"] {
        if key
            .get(..prefix.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
        {
            let Some(number) = key
                .get(prefix.len()..)
                .and_then(|number| number.parse::<usize>().ok())
            else {
                return;
            };
            if number == 0 {
                return;
            }
            let record = menu.records.entry(number).or_default();
            match prefix {
                "menu" => record.menu = Some(value),
                "cmd" => record.command = Some(value),
                _ => record.path = Some(value),
            }
            return;
        }
    }
}
