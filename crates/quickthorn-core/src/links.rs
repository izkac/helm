use crate::{CoreError, Result};
use quickthorn_api::{CreateLinkArgs, LinkAvailability, LinkKind, LinkOptions, LinkTargetForm};
use quickthorn_vfs::{FileType, VPath, VfsProvider};

fn invalid(message: &str) -> CoreError {
    CoreError::InvalidArguments {
        id: "file.create_link".into(),
        message: message.into(),
    }
}

pub fn request(
    targets: Vec<VPath>,
    destination: VPath,
    args: &CreateLinkArgs,
) -> Result<quickthorn_ops::JobRequest> {
    if targets.is_empty() {
        return Err(CoreError::NothingChosen);
    }
    if args.target_form.is_some() && args.kind != LinkKind::Symlink {
        return Err(invalid("Only symbolic links accept a target form."));
    }
    if let Some(name) = &args.name {
        if targets.len() != 1 || !crate::multi_rename::valid_rename_basename(name) {
            return Err(invalid("Enter one file name for a single link."));
        }
    }
    let kind = match args.kind {
        LinkKind::Symlink => quickthorn_vfs::LinkKind::Symlink,
        LinkKind::Hardlink => quickthorn_vfs::LinkKind::Hardlink,
        LinkKind::Junction => quickthorn_vfs::LinkKind::Junction,
    };
    let mut pairs = Vec::with_capacity(targets.len());
    for path in targets {
        let mut link = destination.clone();
        let name = match &args.name {
            Some(name) => quickthorn_vfs::VfsName::from(name.as_str()),
            None => path
                .segments()
                .last()
                .cloned()
                .ok_or_else(|| invalid("A root requires a link name."))?,
        };
        link.push(name);
        pairs.push((path, link));
    }
    Ok(quickthorn_ops::JobRequest::CreateLinks {
        pairs,
        kind,
        relative: args.target_form == Some(LinkTargetForm::Relative),
    })
}

/// Read-only query for headless callers without an open workspace or queue.
pub fn local_link_options(targets: &[VPath], destination: &VPath) -> Result<LinkOptions> {
    link_options(
        &quickthorn_vfs::MountedProvider::platform_local(),
        targets,
        destination,
    )
}

pub fn link_options(
    provider: &dyn VfsProvider,
    targets: &[VPath],
    destination: &VPath,
) -> Result<LinkOptions> {
    if targets.is_empty() {
        return Err(CoreError::NothingChosen);
    }
    let caps = provider.capabilities_at(destination)?;
    let checked = targets.len().min(1024) as u32;
    let (mut files, mut dirs, mut existing) = (0, 0, 0);
    for source in targets.iter().take(1024) {
        if !provider.same_link_provider(destination, source) {
            continue;
        }
        if let Ok(meta) = provider.metadata_no_follow(source) {
            existing += 1;
            match meta.file_type {
                FileType::File if !provider.different_link_volumes(destination, source) => {
                    files += 1
                }
                FileType::Dir => dirs += 1,
                _ => {}
            }
        }
    }
    let availability = |supported: bool, compatible: u32, reason: &str| {
        if !supported {
            LinkAvailability::Unavailable {
                reason: "This destination does not support this link kind.".into(),
            }
        } else if compatible == 0 {
            LinkAvailability::Unavailable {
                reason: reason.into(),
            }
        } else if compatible < checked {
            LinkAvailability::Partial {
                incompatible_count: checked - compatible,
            }
        } else {
            LinkAvailability::Available
        }
    };
    let symlink = availability(
        caps.create_symlink,
        existing,
        "Choose existing targets on the same connection.",
    );
    #[cfg(windows)]
    let symlink = if caps.create_symlink
        && provider.project_os_path(destination).is_ok()
        && !quickthorn_platform::links::symlink_privilege()
    {
        LinkAvailability::Unavailable {
            reason: "Enable Developer Mode or request the Create symbolic links privilege. Try a hard link for files or a junction for folders.".into(),
        }
    } else {
        symlink
    };
    let hardlink = availability(
        caps.create_hardlink,
        files,
        "Choose regular files on the same volume.",
    );
    let junction = availability(caps.create_junction, dirs, "Choose local folders.");
    let preferred = if cfg!(windows)
        && matches!(symlink, LinkAvailability::Unavailable { .. })
        && targets.len() == checked as usize
    {
        if junction == LinkAvailability::Available {
            LinkKind::Junction
        } else if hardlink == LinkAvailability::Available {
            LinkKind::Hardlink
        } else {
            LinkKind::Symlink
        }
    } else {
        LinkKind::Symlink
    };
    let single = if targets.len() == 1 {
        targets.first()
    } else {
        None
    };
    let name = single
        .and_then(|s| s.segments().last())
        .map(|n| n.display());
    let relative = single.and_then(|s| {
        if !provider.same_link_provider(destination, s)
            || (cfg!(windows) && provider.different_link_volumes(destination, s))
        {
            return None;
        }
        let mut link = destination.clone();
        link.push(s.segments().last()?.clone());
        quickthorn_vfs::relative_link_text(&link, s)
            .ok()
            .map(|text| {
                if cfg!(windows) && provider.project_os_path(&link).is_ok() {
                    text.replace('/', std::path::MAIN_SEPARATOR_STR)
                } else {
                    text
                }
            })
    });
    Ok(LinkOptions {
        symlink,
        hardlink,
        junction,
        preferred,
        checked_items: checked,
        count: targets.len() as u64,
        destination: destination.display(),
        name,
        absolute: single.map(|s| {
            provider
                .project_os_path(s)
                .map(|p| p.display().to_string())
                .unwrap_or_else(|_| s.display())
        }),
        relative,
    })
}

impl crate::Workspace {
    pub fn capture_link_options(
        &self,
    ) -> Result<impl FnOnce() -> Result<LinkOptions> + Send + 'static> {
        let targets = self.chosen_paths()?;
        let destination = self.other_pane_path()?;
        let provider = self.vfs_provider();
        Ok(move || link_options(provider.as_ref(), &targets, &destination))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quickthorn_testkit::{FakeVfs, OpKind};
    #[test]
    fn link_contract_options_refuse_a_different_hardlink_volume() {
        let dest = VPath::parse("/out").unwrap();
        let fs = FakeVfs::builder()
            .dir("/out")
            .file("/a", 1)
            .build()
            .with_volume(&dest, 2);
        let options = link_options(&fs, &[VPath::parse("/a").unwrap()], &dest).unwrap();
        assert!(matches!(
            options.hardlink,
            LinkAvailability::Unavailable { .. }
        ));
        assert_eq!(fs.call_count(OpKind::CreateLink), 0);
    }

    #[test]
    fn link_contract_options_are_bounded_and_read_only() {
        let fs = FakeVfs::builder().dir("/dst").file("/a", 1).build();
        let paths = vec![VPath::parse("/a").unwrap(); 1025];
        let dest = VPath::parse("/dst").unwrap();
        let options = link_options(&fs, &paths, &dest).unwrap();
        assert_eq!(options.checked_items, 1024);
        assert_eq!(fs.call_count(OpKind::MetadataNoFollow), 1024);
        assert_eq!(options, link_options(&fs, &paths, &dest).unwrap());
        assert_eq!(fs.call_count(OpKind::CreateLink), 0);
    }
}
