//! External VCS GUI client discovery and TortoiseGit / TortoiseSVN argv builders.
//!
//! All `#[cfg(target_os)]` branching for external VCS client detection lives here
//! inside `quickthorn-platform`. Detection of `TortoiseGitProc.exe` and `TortoiseProc.exe`
//! is completely independent of `git.exe` / `svn.exe` CLI availability.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::process_runner::{
    format_prefix_quoted_arg, ListFileEncoding, ProcessSpec, TempListFileSpec, VCS_PATH_LIST_PREFIX,
};

/// Optional environment override for the TortoiseGit executable path (documented in `.env.example`).
pub const ENV_TORTOISEGIT_PROC: &str = "QUICKTHORN_VCS_TORTOISEGIT_PROC";
/// Optional environment override for the TortoiseSVN executable path (documented in `.env.example`).
pub const ENV_TORTOISESVN_PROC: &str = "QUICKTHORN_VCS_TORTOISESVN_PROC";

/// Supported external VCS GUI clients.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VcsClientKind {
    TortoiseGit,
    TortoiseSvn,
}

impl VcsClientKind {
    /// Plain-language product name shown in hints and errors.
    pub fn display_name(self) -> &'static str {
        match self {
            Self::TortoiseGit => "TortoiseGit",
            Self::TortoiseSvn => "TortoiseSVN",
        }
    }

    #[cfg(windows)]
    fn executable_name(self) -> &'static str {
        match self {
            Self::TortoiseGit => "TortoiseGitProc.exe",
            Self::TortoiseSvn => "TortoiseProc.exe",
        }
    }

    fn env_override(self) -> &'static str {
        match self {
            Self::TortoiseGit => ENV_TORTOISEGIT_PROC,
            Self::TortoiseSvn => ENV_TORTOISESVN_PROC,
        }
    }
}

/// Discovery result for an external VCS GUI client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VcsClientAvailability {
    Available(PathBuf),
    Unavailable { reason: String },
}

impl VcsClientAvailability {
    pub fn is_available(&self) -> bool {
        matches!(self, Self::Available(_))
    }

    pub fn executable(&self) -> Option<&Path> {
        match self {
            Self::Available(path) => Some(path),
            Self::Unavailable { .. } => None,
        }
    }
}

/// Injectable seam for detecting installed external VCS GUI clients.
pub trait VcsClientProbe: Send + Sync {
    fn detect(&self, kind: VcsClientKind) -> VcsClientAvailability;
}

/// Production OS probe with process-lifetime lazy caching so hot paths never hit
/// the Windows registry or filesystem repeatedly.
#[derive(Debug, Default)]
pub struct OsVcsClientProbe {
    git: OnceLock<VcsClientAvailability>,
    svn: OnceLock<VcsClientAvailability>,
}

impl OsVcsClientProbe {
    pub fn new() -> Self {
        Self::default()
    }
}

impl VcsClientProbe for OsVcsClientProbe {
    fn detect(&self, kind: VcsClientKind) -> VcsClientAvailability {
        let slot = match kind {
            VcsClientKind::TortoiseGit => &self.git,
            VcsClientKind::TortoiseSvn => &self.svn,
        };
        slot.get_or_init(|| detect_os_client(kind)).clone()
    }
}

fn detect_os_client(kind: VcsClientKind) -> VcsClientAvailability {
    if let Some(raw) = std::env::var_os(kind.env_override()) {
        let text = raw.to_string_lossy();
        let trimmed = text.trim();
        if trimmed.eq_ignore_ascii_case("none") || trimmed.eq_ignore_ascii_case("off") {
            return unavailable_hint(kind);
        }
        if !trimmed.is_empty() {
            let candidate = PathBuf::from(trimmed);
            if candidate.is_file() {
                return VcsClientAvailability::Available(candidate);
            }
            return VcsClientAvailability::Unavailable {
                reason: format!(
                    "{} path configured in {} does not exist: {}",
                    kind.display_name(),
                    kind.env_override(),
                    candidate.display()
                ),
            };
        }
    }

    #[cfg(windows)]
    {
        if let Some(found) = detect_windows_tortoise(kind) {
            return VcsClientAvailability::Available(found);
        }
        unavailable_hint(kind)
    }

    #[cfg(not(windows))]
    {
        VcsClientAvailability::Unavailable {
            reason: format!(
                "No external {} GUI client is configured on this platform yet.",
                match kind {
                    VcsClientKind::TortoiseGit => "Git",
                    VcsClientKind::TortoiseSvn => "SVN",
                }
            ),
        }
    }
}

fn unavailable_hint(kind: VcsClientKind) -> VcsClientAvailability {
    let provider = match kind {
        VcsClientKind::TortoiseGit => "Git",
        VcsClientKind::TortoiseSvn => "SVN",
    };
    VcsClientAvailability::Unavailable {
        reason: format!(
            "Install {} (or enable Quick VCS actions in Settings → Version control) to run {} quick actions.",
            kind.display_name(),
            provider
        ),
    }
}

#[cfg(windows)]
fn detect_windows_tortoise(kind: VcsClientKind) -> Option<PathBuf> {
    use windows::core::w;

    let reg_paths = match kind {
        VcsClientKind::TortoiseGit => [
            w!("SOFTWARE\\TortoiseGit"),
            w!("SOFTWARE\\WOW6432Node\\TortoiseGit"),
        ],
        VcsClientKind::TortoiseSvn => [
            w!("SOFTWARE\\TortoiseSVN"),
            w!("SOFTWARE\\WOW6432Node\\TortoiseSVN"),
        ],
    };
    for subkey in reg_paths {
        if let Some(path) = read_hklm_string(subkey, w!("ProcPath")) {
            let candidate = PathBuf::from(path);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    let folder_name = match kind {
        VcsClientKind::TortoiseGit => "TortoiseGit",
        VcsClientKind::TortoiseSvn => "TortoiseSVN",
    };
    for env_key in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(base) = std::env::var_os(env_key) {
            let candidate = PathBuf::from(base)
                .join(folder_name)
                .join("bin")
                .join(kind.executable_name());
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    find_in_path(kind.executable_name())
}

#[cfg(windows)]
fn read_hklm_string(
    subkey: windows::core::PCWSTR,
    value_name: windows::core::PCWSTR,
) -> Option<OsString> {
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};

    let mut byte_len: u32 = 0;
    // SAFETY: Querying required byte length with null output pointer per Win32 RegGetValueW docs.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            subkey,
            value_name,
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut byte_len),
        )
    };
    if status.is_err() || byte_len < 2 {
        return None;
    }

    let mut units = vec![0u16; (byte_len as usize).div_ceil(2)];
    let mut out_len = u32::try_from(units.len() * 2).ok()?;
    // SAFETY: `units` owns `out_len` writable bytes and is restricted to REG_SZ UTF-16 data.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            subkey,
            value_name,
            RRF_RT_REG_SZ,
            None,
            Some(units.as_mut_ptr().cast()),
            Some(&mut out_len),
        )
    };
    if status.is_err() {
        return None;
    }
    let valid_units = (out_len as usize) / 2;
    let slice = units.get(..valid_units)?;
    let trimmed = match slice.iter().position(|&c| c == 0) {
        Some(pos) => &slice[..pos],
        None => slice,
    };
    if trimmed.is_empty() {
        return None;
    }
    Some(OsString::from_wide(trimmed))
}

#[cfg(windows)]
fn find_in_path(executable: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    find_in_path_var(executable, &path_var)
}

#[cfg(windows)]
fn find_in_path_var(executable: &str, path_var: &std::ffi::OsStr) -> Option<PathBuf> {
    for dir in std::env::split_paths(path_var) {
        if !dir.is_absolute() {
            continue;
        }
        let candidate = dir.join(executable);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Injectable test probe for external VCS GUI clients.
#[derive(Debug, Clone, Default)]
pub struct FakeVcsClientProbe {
    git: Option<PathBuf>,
    svn: Option<PathBuf>,
}

impl FakeVcsClientProbe {
    pub fn with_clients(git: Option<PathBuf>, svn: Option<PathBuf>) -> Self {
        Self { git, svn }
    }
}

impl VcsClientProbe for FakeVcsClientProbe {
    fn detect(&self, kind: VcsClientKind) -> VcsClientAvailability {
        let found = match kind {
            VcsClientKind::TortoiseGit => &self.git,
            VcsClientKind::TortoiseSvn => &self.svn,
        };
        match found {
            Some(path) => VcsClientAvailability::Available(path.clone()),
            None => unavailable_hint(kind),
        }
    }
}

/// Returns `true` when passing a single path directly via `/path:<p>` is safe
/// from Tortoise `*`-delimiter splitting and Win32 quote-backslash escaping edge cases.
fn can_pass_single_direct_path(path: &Path) -> bool {
    let raw = path.to_string_lossy();
    !raw.is_empty()
        && !raw.ends_with('\\')
        && !raw.ends_with('/')
        && !raw.contains('*')
        && !raw.contains('"')
        && !raw.contains('\n')
        && !raw.contains('\r')
}

/// Build a shell-free [`ProcessSpec`] for `TortoiseGitProc.exe` or `TortoiseProc.exe`.
///
/// Tortoise's `CCmdLineParser` scans raw command lines for `/key:"value"` (with
/// the opening quote immediately after the colon) rather than `CommandLineToArgvW`
/// outer quoting `"/key:value"`. Single safe paths are therefore emitted as
/// `/path:"<p>"` via `windows_raw_args` (`CommandExt::raw_arg` on Windows), and
/// multi-selections or paths with trailing backslashes, quotes, or `*` use a
/// UTF-16LE BOM `/pathfile:"<temp>"` + `/deletepathfile` list file.
pub fn build_tortoise_spec(
    executable: &Path,
    tortoise_command: &str,
    paths: &[PathBuf],
    cwd: Option<PathBuf>,
) -> ProcessSpec {
    let args = vec![OsString::from(format!("/command:{tortoise_command}"))];
    let mut windows_raw_args = Vec::new();
    let temp_list_file = match paths {
        [single] if can_pass_single_direct_path(single) => {
            windows_raw_args.push(format_prefix_quoted_arg("/path:", single));
            None
        }
        [] => None,
        many => Some(TempListFileSpec {
            prefix: VCS_PATH_LIST_PREFIX.to_owned(),
            encoding: ListFileEncoding::Utf16LeBom,
            paths: many.to_vec(),
            arg_prefix: "/pathfile:".to_owned(),
            quote_after_prefix: true,
            trailing_args: vec!["/deletepathfile".to_owned()],
        }),
    };

    ProcessSpec {
        program: executable.to_path_buf(),
        args,
        windows_raw_args,
        cwd,
        temp_list_file,
        placeholder_list_file: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_probe_reports_git_and_svn_independently() {
        let probe = FakeVcsClientProbe::with_clients(
            None,
            Some(PathBuf::from(
                r"C:\Program Files\TortoiseSVN\bin\TortoiseProc.exe",
            )),
        );
        assert!(!probe.detect(VcsClientKind::TortoiseGit).is_available());
        assert_eq!(
            probe.detect(VcsClientKind::TortoiseSvn).executable(),
            Some(Path::new(
                r"C:\Program Files\TortoiseSVN\bin\TortoiseProc.exe"
            ))
        );
    }

    #[test]
    fn single_ordinary_path_uses_direct_path_arg_without_temp_file() {
        let exe = Path::new(r"C:\Program Files\TortoiseGit\bin\TortoiseGitProc.exe");
        let target = PathBuf::from(r"S:\Projects\my repo\file & notes;1.txt");
        let spec = build_tortoise_spec(
            exe,
            "commit",
            &[target],
            Some(PathBuf::from(r"S:\Projects\my repo")),
        );
        assert_eq!(spec.program, exe);
        assert_eq!(spec.args, vec![OsString::from("/command:commit")]);
        assert_eq!(
            spec.windows_raw_args,
            vec![OsString::from(
                r#"/path:"S:\Projects\my repo\file & notes;1.txt""#
            )]
        );
        assert!(spec.temp_list_file.is_none());
    }

    #[test]
    fn multi_path_and_tricky_paths_use_utf16_pathfile_with_deletepathfile() {
        let exe = Path::new(r"C:\Program Files\TortoiseSVN\bin\TortoiseProc.exe");
        let paths = vec![
            PathBuf::from(r"S:\Projects\čšž repo\a b.txt"),
            PathBuf::from(r"\\server\share\dir with spaces\c&d;e.rs"),
        ];
        let spec = build_tortoise_spec(exe, "commit", &paths, None);
        assert_eq!(spec.args, vec![OsString::from("/command:commit")]);
        let list = spec
            .temp_list_file
            .expect("multi-select must use temp list file");
        assert_eq!(list.prefix, VCS_PATH_LIST_PREFIX);
        assert_eq!(list.encoding, ListFileEncoding::Utf16LeBom);
        assert_eq!(list.arg_prefix, "/pathfile:");
        assert!(list.quote_after_prefix);
        assert_eq!(list.trailing_args, vec!["/deletepathfile".to_owned()]);
        assert_eq!(list.paths, paths);

        // Trailing backslash, quote, or '*' also uses pathfile to avoid CreateProcess/Tortoise edge cases.
        for tricky in [
            PathBuf::from(r"S:\"),
            PathBuf::from(r"S:\repo\dir\"),
            PathBuf::from(r#"S:\repo\a"b.txt"#),
            PathBuf::from(r"S:\repo\a*b.txt"),
        ] {
            let spec = build_tortoise_spec(exe, "log", std::slice::from_ref(&tricky), None);
            let list = spec
                .temp_list_file
                .expect("tricky single path must use temp list file");
            assert_eq!(list.paths, vec![tricky]);
        }
    }

    #[test]
    fn single_unc_path_without_trailing_slash_uses_direct_path_arg() {
        let exe = Path::new(r"C:\Program Files\TortoiseGit\bin\TortoiseGitProc.exe");
        let unc = PathBuf::from(r"\\server\share\repo\README.md");
        let spec = build_tortoise_spec(exe, "diff", &[unc], None);
        assert_eq!(spec.args, vec![OsString::from("/command:diff")]);
        assert_eq!(
            spec.windows_raw_args,
            vec![OsString::from(r#"/path:"\\server\share\repo\README.md""#)]
        );
        assert!(spec.temp_list_file.is_none());
    }

    #[cfg(windows)]
    #[test]
    fn path_lookup_ignores_relative_entries_and_finds_absolute_dir() {
        let dir = tempfile::tempdir().expect("tempdir");
        let exe_path = dir.path().join("TortoiseGitProc.exe");
        std::fs::write(&exe_path, b"").expect("dummy exe");

        let only_relative = std::env::join_paths([Path::new("."), Path::new("relative\\bin")])
            .expect("join relative paths");
        assert_eq!(
            find_in_path_var("TortoiseGitProc.exe", &only_relative),
            None
        );

        let mixed = std::env::join_paths([Path::new("."), dir.path()]).expect("join mixed paths");
        assert_eq!(
            find_in_path_var("TortoiseGitProc.exe", &mixed),
            Some(exe_path)
        );
    }
}
