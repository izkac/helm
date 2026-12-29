//! CLI subcommands for `attributes` (`chmod-attr`), `split`, and `combine`.

use std::path::{Path, PathBuf};

use clap::{Args, ValueEnum};
use quickthorn_api::{ChangeAttributesArgs, ConflictPolicy, JobId};
use quickthorn_ops::{CombineSource, JobRequest, SplitManifestKind};

use crate::{
    queued_line, wire_path, wire_paths, CliConflictPolicy, CliError, QueueArgs, QueueSession, VPath,
};

/// Integrity manifest format accepted by `quickthorn-cli split --manifest`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum)]
pub enum CliSplitManifestKind {
    #[default]
    None,
    Crc,
    Sha256,
}

impl From<CliSplitManifestKind> for SplitManifestKind {
    fn from(kind: CliSplitManifestKind) -> Self {
        match kind {
            CliSplitManifestKind::None => Self::None,
            CliSplitManifestKind::Crc => Self::Crc,
            CliSplitManifestKind::Sha256 => Self::Sha256,
        }
    }
}

/// Arguments for `quickthorn-cli attributes` (alias `chmod-attr`).
#[derive(Debug, Clone, Args)]
pub struct AttributesArgs {
    /// Target file or directory paths to update.
    #[arg(required = true, num_args = 1.., value_name = "PATH")]
    pub targets: Vec<PathBuf>,
    /// Recurse into real directories (symlinks are never followed).
    #[arg(long)]
    pub recursive: bool,
    /// Modification time as Unix epoch seconds or `now`.
    #[arg(long, allow_hyphen_values = true, value_name = "EPOCH|now")]
    pub mtime: Option<String>,
    /// Access time as Unix epoch seconds or `now`.
    #[arg(long, allow_hyphen_values = true, value_name = "EPOCH|now")]
    pub atime: Option<String>,
    /// Copy modification time from an existing reference file or directory.
    #[arg(long, value_name = "PATH")]
    pub reference: Option<PathBuf>,
    /// Set or clear the Windows read-only attribute.
    #[arg(long, value_name = "BOOL")]
    pub read_only: Option<bool>,
    /// Set or clear the Windows hidden attribute.
    #[arg(long, value_name = "BOOL")]
    pub hidden: Option<bool>,
    /// Set or clear the Windows archive attribute.
    #[arg(long, value_name = "BOOL")]
    pub archive: Option<bool>,
    /// POSIX permission mode in octal (e.g. `644`, `0755`, `0o640`).
    #[arg(long, value_name = "OCTAL")]
    pub mode: Option<String>,
    #[command(flatten)]
    pub queue: QueueArgs,
    /// Emit structured JSON summary on stdout.
    #[arg(long)]
    pub json: bool,
}

/// Arguments for `quickthorn-cli split`.
#[derive(Debug, Clone, Args)]
pub struct SplitArgs {
    /// Source regular file to split.
    pub source: PathBuf,
    /// Existing destination directory where numbered parts and manifest land.
    pub destination_dir: PathBuf,
    /// Part size in bytes or with a binary suffix (`K`/`KiB`/`M`/`MiB`/`G`/`GiB`).
    #[arg(long, value_name = "SIZE")]
    pub part_size: String,
    /// Companion integrity manifest to emit alongside the split parts.
    #[arg(long, value_enum, default_value_t = CliSplitManifestKind::None)]
    pub manifest: CliSplitManifestKind,
    /// What to do when an output part or manifest already exists.
    #[arg(
        long = "conflict",
        alias = "on-conflict",
        value_enum,
        default_value_t = CliConflictPolicy::default()
    )]
    pub conflict: CliConflictPolicy,
    #[command(flatten)]
    pub queue: QueueArgs,
    /// Emit structured JSON summary on stdout.
    #[arg(long)]
    pub json: bool,
}

/// Arguments for `quickthorn-cli combine`.
#[derive(Debug, Clone, Args)]
pub struct CombineArgs {
    /// Starter `.001` part (single path) or explicit ordered part list (2+ paths).
    #[arg(value_name = "PATH")]
    pub inputs: Vec<PathBuf>,
    /// Explicit `.001` starter part for contiguous auto-discovery.
    #[arg(long, value_name = "PATH", conflicts_with = "inputs")]
    pub starter: Option<PathBuf>,
    /// Destination file path; omitted derives `<dir>/<stem>` from the starter/first part.
    #[arg(short = 'o', long = "output", value_name = "PATH")]
    pub output: Option<PathBuf>,
    /// Skip companion `.crc` / `.sha256` manifest verification.
    #[arg(long)]
    pub no_verify: bool,
    /// What to do when the output destination already exists.
    #[arg(
        long = "conflict",
        alias = "on-conflict",
        value_enum,
        default_value_t = CliConflictPolicy::default()
    )]
    pub conflict: CliConflictPolicy,
    #[command(flatten)]
    pub queue: QueueArgs,
    /// Emit structured JSON summary on stdout.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TimestampSpec {
    Now,
    Epoch(i64),
}

fn current_unix_epoch_secs() -> i64 {
    match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(elapsed) => i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX),
        Err(err) => i64::try_from(err.duration().as_secs())
            .unwrap_or(i64::MAX)
            .saturating_neg(),
    }
}

fn parse_epoch_or_now(flag: &str, raw: &str) -> Result<TimestampSpec, CliError> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("now") {
        return Ok(TimestampSpec::Now);
    }
    let epoch = trimmed.parse::<i64>().map_err(|_| {
        CliError::Msg(format!(
            "{flag} must be a Unix epoch integer or `now`, got `{raw}`"
        ))
    })?;
    Ok(TimestampSpec::Epoch(epoch))
}

/// Parse an octal POSIX mode string (`644`, `0644`, `0o644`, `4755`).
pub fn parse_octal_mode(raw: &str) -> Result<u32, CliError> {
    let trimmed = raw.trim();
    let digits = trimmed
        .strip_prefix("0o")
        .or_else(|| trimmed.strip_prefix("0O"))
        .unwrap_or(trimmed);
    if digits.is_empty() || !digits.bytes().all(|b| matches!(b, b'0'..=b'7')) {
        return Err(CliError::Msg(format!(
            "--mode must be an octal value like `644` or `0755`, got `{raw}`"
        )));
    }
    let mode = u32::from_str_radix(digits, 8)
        .map_err(|_| CliError::Msg(format!("--mode `{raw}` is out of range")))?;
    if mode > 0o7777 {
        return Err(CliError::Msg(format!(
            "--mode `{raw}` ({mode:#o}) exceeds maximum allowed 0o7777"
        )));
    }
    Ok(mode)
}

/// Parse a byte size with optional case-insensitive binary suffix
/// (`B`, `K`/`KB`/`KiB`, `M`/`MB`/`MiB`, `G`/`GB`/`GiB`).
pub fn parse_byte_size(raw: &str) -> Result<u64, CliError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CliError::Msg("--part-size cannot be empty".to_owned()));
    }
    let digit_end = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digit_end == 0 {
        return Err(CliError::Msg(format!(
            "--part-size must start with a positive integer, got `{raw}`"
        )));
    }
    let number: u64 = trimmed[..digit_end]
        .parse()
        .map_err(|_| CliError::Msg(format!("--part-size numeric prefix overflows u64: `{raw}`")))?;
    let suffix = trimmed[digit_end..].trim().to_ascii_lowercase();
    let multiplier: u64 = match suffix.as_str() {
        "" | "b" => 1,
        "k" | "kb" | "kib" => 1024,
        "m" | "mb" | "mib" => 1024 * 1024,
        "g" | "gb" | "gib" => 1024 * 1024 * 1024,
        _ => {
            return Err(CliError::Msg(format!(
                "unknown --part-size suffix `{}` (expected bytes or K/KiB/M/MiB/G/GiB)",
                trimmed[digit_end..].trim()
            )));
        }
    };
    number
        .checked_mul(multiplier)
        .ok_or_else(|| CliError::Msg(format!("--part-size `{raw}` overflows u64")))
}

fn derive_combine_output_path(first_part: &Path) -> Result<PathBuf, CliError> {
    let name = first_part
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| {
            CliError::Msg(format!(
                "cannot derive output name from {}; pass --output explicitly",
                first_part.display()
            ))
        })?;
    let Some(dot) = name.rfind('.') else {
        return Err(CliError::Msg(format!(
            "cannot derive output name from `{name}`; pass --output explicitly"
        )));
    };
    if dot == 0 {
        return Err(CliError::Msg(format!(
            "cannot derive output name from `{name}`; pass --output explicitly"
        )));
    }
    let stem = &name[..dot];
    let ext = &name[dot + 1..];
    let valid_part = ext.len() >= 3
        && ext.bytes().all(|b| b.is_ascii_digit())
        && ext
            .parse::<u64>()
            .ok()
            .is_some_and(|idx| idx > 0 && format!("{idx:03}") == ext);
    if !valid_part {
        return Err(CliError::Msg(format!(
            "`{name}` does not end with a canonical part suffix (.001..); pass --output explicitly"
        )));
    }
    let parent = first_part
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    Ok(parent.join(stem))
}

fn format_output(
    session: &mut QueueSession,
    id: JobId,
    waited: bool,
    json: bool,
) -> Result<String, CliError> {
    if json {
        session.job_summary_json(id)
    } else {
        Ok(queued_line(id, waited))
    }
}

/// Run `quickthorn-cli attributes` / `quickthorn-cli chmod-attr`.
pub fn run_attributes(args: AttributesArgs) -> Result<String, CliError> {
    let parsed_mtime = args
        .mtime
        .as_deref()
        .map(|raw| parse_epoch_or_now("--mtime", raw))
        .transpose()?;
    let parsed_atime = args
        .atime
        .as_deref()
        .map(|raw| parse_epoch_or_now("--atime", raw))
        .transpose()?;
    let posix_mode = args.mode.as_deref().map(parse_octal_mode).transpose()?;
    let reference_path = args.reference.as_deref().map(wire_path).transpose()?;

    let (set_now, mtime, atime) = match (parsed_mtime, parsed_atime) {
        (Some(TimestampSpec::Now), None) => (true, None, None),
        (Some(TimestampSpec::Now), Some(TimestampSpec::Now)) => {
            let now = current_unix_epoch_secs();
            (false, Some(now), Some(now))
        }
        (Some(TimestampSpec::Now), Some(TimestampSpec::Epoch(a))) => {
            (false, Some(current_unix_epoch_secs()), Some(a))
        }
        (Some(TimestampSpec::Epoch(m)), Some(TimestampSpec::Now)) => {
            (false, Some(m), Some(current_unix_epoch_secs()))
        }
        (None, Some(TimestampSpec::Now)) => (false, None, Some(current_unix_epoch_secs())),
        (Some(TimestampSpec::Epoch(m)), Some(TimestampSpec::Epoch(a))) => (false, Some(m), Some(a)),
        (Some(TimestampSpec::Epoch(m)), None) => (false, Some(m), None),
        (None, Some(TimestampSpec::Epoch(a))) => (false, None, Some(a)),
        (None, None) => (false, None, None),
    };

    let wire_args = ChangeAttributesArgs {
        targets: wire_paths(&args.targets)?,
        recursive: args.recursive,
        mtime,
        atime,
        set_now,
        reference_path,
        read_only: args.read_only,
        hidden: args.hidden,
        archive: args.archive,
        posix_mode,
    };

    let queue = args.queue.options();
    let mut session = QueueSession::open(queue.location)?;
    let wait = queue.waits();
    let id = session.submit_change_attributes(wire_args, wait)?;
    format_output(&mut session, id, wait, args.json)
}

/// Run `quickthorn-cli split`.
pub fn run_split(args: SplitArgs) -> Result<String, CliError> {
    let part_size_bytes = parse_byte_size(&args.part_size)?;
    let source_repr = wire_path(&args.source)?;
    let dest_repr = wire_path(&args.destination_dir)?;
    let source = VPath::parse(source_repr.as_str())
        .map_err(|e| CliError::Path(format!("split source: {e}")))?;
    let destination_dir = VPath::parse(dest_repr.as_str())
        .map_err(|e| CliError::Path(format!("split destination: {e}")))?;

    let request = JobRequest::SplitFile {
        source,
        destination_dir,
        part_size_bytes,
        manifest: args.manifest.into(),
    };
    let conflict: ConflictPolicy = args.conflict.into();
    let queue = args.queue.options();
    let mut session = QueueSession::open(queue.location)?;
    let wait = queue.waits();
    let id = session.submit_ops_request(request, conflict, wait)?;
    format_output(&mut session, id, wait, args.json)
}

/// Run `quickthorn-cli combine`.
pub fn run_combine(args: CombineArgs) -> Result<String, CliError> {
    let (source, first_part_os): (CombineSource, &Path) = if let Some(starter) = &args.starter {
        let repr = wire_path(starter)?;
        let vp = VPath::parse(repr.as_str())
            .map_err(|e| CliError::Path(format!("combine starter: {e}")))?;
        (CombineSource::Starter(vp), starter.as_path())
    } else if args.inputs.len() == 1 {
        let starter = &args.inputs[0];
        let repr = wire_path(starter)?;
        let vp = VPath::parse(repr.as_str())
            .map_err(|e| CliError::Path(format!("combine starter: {e}")))?;
        (CombineSource::Starter(vp), starter.as_path())
    } else if args.inputs.len() > 1 {
        let reprs = wire_paths(&args.inputs)?;
        let mut vpaths = Vec::with_capacity(reprs.len());
        for repr in &reprs {
            vpaths.push(
                VPath::parse(repr.as_str())
                    .map_err(|e| CliError::Path(format!("combine part: {e}")))?,
            );
        }
        (CombineSource::Parts(vpaths), args.inputs[0].as_path())
    } else {
        return Err(CliError::Msg(
            "combine requires --starter <PATH> or one or more input part paths".to_owned(),
        ));
    };

    let output_os = match args.output {
        Some(path) => path,
        None => derive_combine_output_path(first_part_os)?,
    };
    let dest_repr = wire_path(&output_os)?;
    let destination = VPath::parse(dest_repr.as_str())
        .map_err(|e| CliError::Path(format!("combine output: {e}")))?;

    let request = JobRequest::CombineFiles {
        source,
        destination,
        verify_manifest: !args.no_verify,
    };
    let conflict: ConflictPolicy = args.conflict.into();
    let queue = args.queue.options();
    let mut session = QueueSession::open(queue.location)?;
    let wait = queue.waits();
    let id = session.submit_ops_request(request, conflict, wait)?;
    format_output(&mut session, id, wait, args.json)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_byte_size_handles_plain_and_suffixed_units() {
        assert_eq!(parse_byte_size("102400").unwrap(), 102_400);
        assert_eq!(parse_byte_size("64K").unwrap(), 65_536);
        assert_eq!(parse_byte_size("64KiB").unwrap(), 65_536);
        assert_eq!(parse_byte_size("100kb").unwrap(), 102_400);
        assert_eq!(parse_byte_size("2M").unwrap(), 2 * 1024 * 1024);
        assert_eq!(parse_byte_size("2MiB").unwrap(), 2 * 1024 * 1024);
        assert_eq!(parse_byte_size("1G").unwrap(), 1024 * 1024 * 1024);
        assert_eq!(parse_byte_size("1GiB").unwrap(), 1024 * 1024 * 1024);
        assert!(parse_byte_size("").is_err());
        assert!(parse_byte_size("abc").is_err());
        assert!(parse_byte_size("10TB").is_err());
    }

    #[test]
    fn parse_octal_mode_validates_format_and_range() {
        assert_eq!(parse_octal_mode("644").unwrap(), 0o644);
        assert_eq!(parse_octal_mode("0755").unwrap(), 0o755);
        assert_eq!(parse_octal_mode("0o4755").unwrap(), 0o4755);
        assert!(parse_octal_mode("0888").is_err());
        assert!(parse_octal_mode("10000").is_err());
        assert!(parse_octal_mode("").is_err());
    }
}
