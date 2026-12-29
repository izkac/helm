use std::time::{Duration, Instant};

use quickthorn_api::{FileColorRule, FileColorSlot};
use quickthorn_core::file_colors::{FileColorStore, MAX_NAME_PATTERNS, MAX_RULES};
use quickthorn_core::{CoreError, PaneSide};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::VPath;

use crate::{
    active_tab_id, content_window_offset, query_list_window, wait_workspace_ready, CliError,
    DispatchContext,
};

pub(super) fn measure(samples: usize) -> Result<Duration, CliError> {
    const ROWS: u32 = 200;
    let mut fixture = FakeVfs::builder().dir("/listing").dir("/idle");
    for row in 0..ROWS {
        fixture = fixture.file(&format!("/listing/report-{row:06}.dat"), 1);
    }

    // Every row goes through all 128 enabled rules and all 256 globs.
    // The failed globs share a prefix and only the final pattern matches.
    let winning_id = format!("rule-{}", MAX_RULES - 1);
    let slot = FileColorSlot::Orange;
    let rules: Vec<_> = (0..MAX_RULES)
        .map(|index| {
            let start = index * MAX_NAME_PATTERNS / MAX_RULES;
            let end = (index + 1) * MAX_NAME_PATTERNS / MAX_RULES;
            let names = (start..end)
                .map(|pattern| {
                    if pattern + 1 == MAX_NAME_PATTERNS {
                        "report-*.dat".into()
                    } else {
                        format!("report-*.dat-{pattern}")
                    }
                })
                .collect();
            FileColorRule {
                id: format!("rule-{index}"),
                name: format!("Report rule {index}"),
                color: slot,
                enabled: true,
                names,
                extensions: Vec::new(),
                kind: None,
                hidden: None,
                readonly: None,
                system: None,
                executable: None,
                min_size: None,
                max_size: None,
                newer_than: None,
                older_than: None,
            }
        })
        .collect();
    let temp = tempfile::tempdir()?;
    let store = FileColorStore::at(temp.path().join("file-colors.toml"));
    store
        .save(store.load().revision(), &rules, false, false)
        .map_err(CoreError::from)?;

    let path = |value| VPath::parse(value).map_err(|error| CliError::Path(error.to_string()));
    let mut workspace = fixture
        .build()
        .into_workspace(path("/listing")?, path("/idle")?)?;
    workspace.set_file_color_store(store);
    let ctx = DispatchContext::with_stores(None, None)?;
    wait_workspace_ready(&mut workspace, &ctx)?;
    let tab = active_tab_id(&mut workspace, &ctx, PaneSide::Left)?;
    let offset = content_window_offset(&mut workspace, &ctx, tab, 0)?;
    let mut sample = || {
        let start = Instant::now();
        let window = query_list_window(&mut workspace, &ctx, tab, offset, ROWS)?;
        let elapsed = start.elapsed();
        if window.rows.len() != ROWS as usize
            || window.rows.iter().any(|row| {
                !row.file_color
                    .as_ref()
                    .is_some_and(|color| color.slot == slot && color.rule_id == winning_id)
            })
        {
            return Err(CliError::Msg(
                "The file colours benchmark expected the last pattern to colour every row.".into(),
            ));
        }
        Ok(elapsed)
    };
    sample()?; // Warm the same dispatch path before timing.
    let mut fastest = Duration::MAX;
    for _ in 0..samples {
        fastest = fastest.min(sample()?);
    }
    Ok(fastest)
}
