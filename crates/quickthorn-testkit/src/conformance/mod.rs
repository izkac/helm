//! The shared write-side conformance suite (`vfs-write`).
//!
//! **One** suite, parameterised over a provider factory, run against every
//! implementation. The alternative — a test set per provider — is what
//! produces an engine that passes every in-memory test and then corrupts real
//! files, because the semantic that differs is precisely the one nobody
//! happened to write the same assertion for twice.
//!
//! ```no_run
//! use quickthorn_testkit::conformance::{self, Expectations, ProviderInstance, ProviderUnderTest};
//! use quickthorn_testkit::FakeVfs;
//!
//! let under_test = ProviderUnderTest::new("FakeVfs", Expectations::default(), || {
//!     ProviderInstance::new(Box::new(FakeVfs::empty()))
//! });
//! conformance::run(&under_test).assert_conformant();
//! ```
//!
//! # How it is shaped, and why
//!
//! - **A factory, not an instance.** Every case builds its provider from
//!   scratch, so no case can be made to pass by an earlier one's leftovers,
//!   and a real-filesystem provider gets a fresh temporary directory it owns
//!   and removes — see [`ProviderInstance::owning`].
//! - **Expected differences, never omitted cases.** Where a platform forces a
//!   provider's hand, the registration *declares* what it does
//!   ([`Expectations`]) and the case asserts **that** outcome. A case that
//!   quietly disappears on one platform is a case nobody notices is gone.
//! - **No silent skips.** A case with nothing to assert reports
//!   [`CaseStatus::Skipped`] carrying the reason, and
//!   [`ConformanceReport::assert_conformant`] refuses a report containing any
//!   skip at all: a caller that expects skips has to name them, via
//!   [`ConformanceReport::assert_conformant_with_skips`].
//! - **Every failure names its provider, its case, and the requirement it
//!   discharges.** The runner collects them all; a suite that panics on the
//!   first failure tells you least at the moment you need it most.
//!
//! # What the suite deliberately does not assert
//!
//! - **Listing order.** It is not part of the write-side contract — `FakeVfs`
//!   sorts, a real `read_dir` yields whatever the filesystem hands back — so
//!   every listing comparison here sorts first. Asserting raw order would
//!   fail a conformant provider over a difference the contract does not have
//!   an opinion about.
//! - **The path string carried inside an error.** The trait specifies which
//!   [`VfsError`](quickthorn_vfs::VfsError) *variant* each failure returns; it does
//!   not say whether, say, a `NotADirectory` names the offending component or
//!   the whole path. The suite asserts the variant, which is the part the
//!   operation engine branches on.

mod cases;

use std::any::Any;

use quickthorn_vfs::{Capabilities, DirEntry, ListOptions, VPath, VfsName, VfsProvider};

pub use cases::Case;
use cases::{Verdict, CASES};

/// One [`Capabilities`] flag, named so a case can declare what it needs and a
/// skip can say which flag turned it off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capability {
    List,
    Metadata,
    MetadataNoFollow,
    Read,
    ReadBoundedNoFollow,
    Write,
    Mkdir,
    Delete,
    Rename,
    Watch,
    AtomicPublish,
    FastCopy,
    StrongMutationProof,
    UndoBackup,
    SetMtime,
    SetWindowsAttrs,
    SetPosixMode,
}

impl Capability {
    /// The flag's name as it is spelled on [`Capabilities`].
    pub fn flag(self) -> &'static str {
        match self {
            Self::List => "list",
            Self::Metadata => "metadata",
            Self::MetadataNoFollow => "metadata_no_follow",
            Self::Read => "read",
            Self::ReadBoundedNoFollow => "read_bounded_no_follow",
            Self::Write => "write",
            Self::Mkdir => "mkdir",
            Self::Delete => "delete",
            Self::Rename => "rename",
            Self::Watch => "watch",
            Self::AtomicPublish => "atomic_publish",
            Self::FastCopy => "fast_copy",
            Self::StrongMutationProof => "strong_mutation_proof",
            Self::UndoBackup => "undo_backup",
            Self::SetMtime => "set_mtime",
            Self::SetWindowsAttrs => "set_windows_attrs",
            Self::SetPosixMode => "set_posix_mode",
        }
    }

    /// Whether `caps` reports this flag as true.
    pub fn is_set(self, caps: &Capabilities) -> bool {
        match self {
            Self::List => caps.list,
            Self::Metadata => caps.metadata,
            Self::MetadataNoFollow => caps.metadata_no_follow,
            Self::Read => caps.read,
            Self::ReadBoundedNoFollow => caps.read_bounded_no_follow,
            Self::Write => caps.write,
            Self::Mkdir => caps.mkdir,
            Self::Delete => caps.delete,
            Self::Rename => caps.rename,
            Self::Watch => caps.watch,
            Self::AtomicPublish => caps.atomic_publish,
            Self::FastCopy => caps.fast_copy,
            Self::StrongMutationProof => caps.strong_mutation_proof,
            Self::UndoBackup => caps.undo_backup,
            Self::SetMtime => caps.set_mtime,
            Self::SetWindowsAttrs => caps.set_windows_attrs,
            Self::SetPosixMode => caps.set_posix_mode,
        }
    }

    /// Every flag, in [`Capabilities`] declaration order.
    ///
    /// Exhaustive on purpose: adding a flag without deciding what the suite
    /// does about it should be a visible omission here, not a silent one.
    pub const ALL: &'static [Self] = &[
        Self::List,
        Self::Metadata,
        Self::MetadataNoFollow,
        Self::Read,
        Self::ReadBoundedNoFollow,
        Self::Write,
        Self::Mkdir,
        Self::Delete,
        Self::Rename,
        Self::Watch,
        Self::AtomicPublish,
        Self::FastCopy,
        Self::StrongMutationProof,
        Self::UndoBackup,
        Self::SetMtime,
        Self::SetWindowsAttrs,
        Self::SetPosixMode,
    ];
}

/// Whether names differing only in case address one entry or two.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaseSensitivity {
    /// `File.txt` and `file.txt` are two distinct entries — the typical Linux
    /// filesystem, and what `FakeVfs` does (it stores the [`VfsName`] bytes
    /// it was handed, unfolded).
    Sensitive,
    /// `File.txt` and `file.txt` address the **same** entry — default APFS and
    /// default NTFS. Whether the medium then displays the original or the new
    /// spelling is *case preservation*, a separate axis this descriptor does
    /// not model: the suite asserts that one entry exists and that both
    /// spellings reach it, which is the part a caller can be hurt by.
    Insensitive,
}

/// What `rename` does when the destination exists and `overwrite` is not set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenameOverExisting {
    /// [`VfsError::AlreadyExists`](quickthorn_vfs::VfsError::AlreadyExists), both
    /// entries untouched. This is what the write-side contract **settles on**
    /// for every Quickthorn provider (see [`VfsProvider::rename`]); it is not a
    /// per-platform choice.
    Refuse,
    /// POSIX `rename(2)`'s default: the destination is silently replaced.
    ///
    /// **Not conformant.** It exists so the harness can *describe* a provider
    /// that inherited the platform default rather than implementing the
    /// contract — and so that the pair of cases below can catch it from both
    /// ends: `rename_over_an_existing_destination_matches_the_declaration`
    /// fails a provider whose behaviour contradicts what it declared, and
    /// `rename_over_existing_declaration_matches_the_settled_contract` fails a
    /// provider that declared this at all. A provider cannot declare its way
    /// out of the contract, only into a differently-named failure.
    ReplaceSilently,
}

/// What a provider declares about the write-side outcomes a platform can
/// force, so that a case can assert the *right* outcome instead of being
/// dropped.
///
/// An expected difference is an assertion about a different result. No field
/// here makes a case disappear; each one selects which assertion it makes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expectations {
    /// See [`CaseSensitivity`].
    pub case_sensitivity: CaseSensitivity,
    /// See [`RenameOverExisting`].
    pub rename_over_existing: RenameOverExisting,
    /// Names this provider refuses to create at all — Windows' `con`, `prn`,
    /// `nul`, `aux`, `com1`… device names being the reason this field exists.
    ///
    /// The suite probes a fixed set of such names against every provider: one
    /// listed here must be **refused with a typed error and left uncreated**,
    /// and one *not* listed here must round-trip like any other name. Both
    /// halves run for every provider, so declaring a name reserved is a
    /// promise, not an exemption.
    pub reserved_names: Vec<VfsName>,
    /// The longest path (display form, in characters) the provider accepts,
    /// when it has a limit at all. `None` means "no limit worth modelling",
    /// and the suite then asserts that a comfortably long path round-trips.
    pub max_path_len: Option<usize>,
}

impl Default for Expectations {
    /// The contract's own position: case-sensitive, rename-over-existing
    /// refused, nothing reserved, no length limit. A provider whose platform
    /// differs overrides the field it differs on — and the difference is then
    /// asserted, not skipped.
    fn default() -> Self {
        Self {
            case_sensitivity: CaseSensitivity::Sensitive,
            rename_over_existing: RenameOverExisting::Refuse,
            reserved_names: Vec::new(),
            max_path_len: None,
        }
    }
}

/// One freshly built provider, together with whatever it owns for the life of
/// a single case.
pub struct ProviderInstance {
    provider: Box<dyn VfsProvider>,
    /// Resources this instance owns and must release when the case ends — for
    /// `LocalProvider` that is the `TempDir` guard whose `Drop` removes the
    /// root the provider was pointed at. Held, never read: its `Drop` is the
    /// entire point.
    ///
    /// Declared **after** `provider` deliberately. Struct fields drop in
    /// declaration order, so the provider (and anything it still holds open)
    /// is gone before its directory is removed; the other order pulls the
    /// ground out from under a provider that may still have live handles.
    /// `instance_tests::the_provider_is_dropped_before_what_it_owns` fails if
    /// these two lines are ever swapped.
    _owned: Box<dyn Any>,
}

impl ProviderInstance {
    /// A provider that owns nothing beyond itself — the in-memory case.
    pub fn new(provider: Box<dyn VfsProvider>) -> Self {
        Self {
            provider,
            _owned: Box::new(()),
        }
    }

    /// A provider plus a value whose `Drop` cleans up after the case.
    ///
    /// This is the shape a real-filesystem provider needs: `owned` is the
    /// `TempDir` whose `Drop` removes the root, so "every case gets a fresh
    /// provider" and "no test writes outside a directory it owns" are the same
    /// mechanism rather than two conventions that can drift apart.
    pub fn owning(provider: Box<dyn VfsProvider>, owned: impl Any) -> Self {
        Self {
            provider,
            _owned: Box::new(owned),
        }
    }

    fn provider(&self) -> &dyn VfsProvider {
        self.provider.as_ref()
    }
}

/// A provider registered with the suite: what to call it, what it declares,
/// and how to build a fresh one.
pub struct ProviderUnderTest {
    name: String,
    expectations: Expectations,
    factory: Box<dyn Fn() -> ProviderInstance>,
}

impl ProviderUnderTest {
    /// Register a provider. `factory` is called once per case and must hand
    /// back a provider over an **empty** medium; the cases build every fixture
    /// they need through the provider's own write side, which is what keeps
    /// the suite honest about providers whose builder differs.
    pub fn new(
        name: impl Into<String>,
        expectations: Expectations,
        factory: impl Fn() -> ProviderInstance + 'static,
    ) -> Self {
        Self {
            name: name.into(),
            expectations,
            factory: Box::new(factory),
        }
    }
}

/// How one case ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaseStatus {
    Passed,
    /// The case had nothing to assert against this provider, and says why.
    ///
    /// A skip is a *reported* non-result. A silently omitted case reads
    /// exactly like a passing one, which is why nothing in this suite is
    /// allowed to disappear quietly.
    Skipped {
        reason: String,
    },
    /// The case ran and the provider's behaviour contradicted the contract.
    Failed {
        detail: String,
    },
}

/// One case's result for one provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaseOutcome {
    /// The case's name, stable enough for a caller to assert on.
    pub case: &'static str,
    /// The `vfs-write` requirement this case discharges, so a failure points
    /// at the contract rather than only at the code.
    pub requirement: &'static str,
    pub status: CaseStatus,
}

/// Every case's outcome for one provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConformanceReport {
    /// The registered provider's name, repeated into every rendered failure.
    pub provider: String,
    pub outcomes: Vec<CaseOutcome>,
}

impl ConformanceReport {
    /// Every case that failed, in case-table order.
    pub fn failures(&self) -> Vec<&CaseOutcome> {
        self.outcomes
            .iter()
            .filter(|outcome| matches!(outcome.status, CaseStatus::Failed { .. }))
            .collect()
    }

    /// Every case that reported a skip, in case-table order.
    pub fn skips(&self) -> Vec<&CaseOutcome> {
        self.outcomes
            .iter()
            .filter(|outcome| matches!(outcome.status, CaseStatus::Skipped { .. }))
            .collect()
    }

    /// Names of the failed cases, sorted — the shape a caller asserts on when
    /// proving the suite discriminates.
    pub fn failed_case_names(&self) -> Vec<&'static str> {
        sorted_names(self.failures())
    }

    /// Names of the skipped cases, sorted.
    pub fn skipped_case_names(&self) -> Vec<&'static str> {
        sorted_names(self.skips())
    }

    /// Names of the cases that actually ran and passed, sorted.
    pub fn passed_case_names(&self) -> Vec<&'static str> {
        sorted_names(
            self.outcomes
                .iter()
                .filter(|outcome| outcome.status == CaseStatus::Passed)
                .collect(),
        )
    }

    /// A multi-line rendering of every failure and skip, each naming the
    /// provider, the case, and the requirement it discharges.
    pub fn render(&self) -> String {
        let mut out = format!("conformance report for provider {:?}:\n", self.provider);
        for outcome in &self.outcomes {
            match &outcome.status {
                CaseStatus::Passed => {}
                CaseStatus::Skipped { reason } => out.push_str(&format!(
                    "  SKIP {} [{}]\n       {}\n",
                    outcome.case, outcome.requirement, reason
                )),
                CaseStatus::Failed { detail } => out.push_str(&format!(
                    "  FAIL {} [{}]\n       {}\n",
                    outcome.case, outcome.requirement, detail
                )),
            }
        }
        out.push_str(&format!(
            "  {} passed, {} skipped, {} failed of {} cases\n",
            self.outcomes.len() - self.skips().len() - self.failures().len(),
            self.skips().len(),
            self.failures().len(),
            self.outcomes.len()
        ));
        out
    }

    /// Assert full conformance: no failures **and no skips**.
    ///
    /// Skips are refused here on purpose. A provider that genuinely cannot run
    /// some case has to say which ones through
    /// [`Self::assert_conformant_with_skips`], so that a case going missing —
    /// because a flag flipped, or a platform check bailed — surfaces as a
    /// failing test rather than as a quieter green run.
    pub fn assert_conformant(&self) {
        self.assert_conformant_with_skips(&[]);
    }

    /// Assert no failures, and that the skipped set is **exactly**
    /// `expected_skips` (order-insensitive).
    pub fn assert_conformant_with_skips(&self, expected_skips: &[&str]) {
        let failures = self.failures();
        assert!(
            failures.is_empty(),
            "{} conformance failure(s)\n{}",
            failures.len(),
            self.render()
        );

        let mut expected: Vec<&str> = expected_skips.to_vec();
        expected.sort_unstable();
        expected.dedup();
        let actual: Vec<&str> = self.skipped_case_names();
        assert!(
            actual == expected,
            "provider {:?} skipped a different set of cases than declared\n  \
             expected: {expected:?}\n  actual:   {actual:?}\n{}",
            self.provider,
            self.render()
        );
    }
}

fn sorted_names(outcomes: Vec<&CaseOutcome>) -> Vec<&'static str> {
    let mut names: Vec<&'static str> = outcomes.into_iter().map(|outcome| outcome.case).collect();
    names.sort_unstable();
    names
}

/// Every case the suite knows about, in execution order.
///
/// Exposed so a caller can see the whole covered surface — and so a test can
/// assert that a report accounts for *all* of them, which is the check that
/// makes "no silent skips" enforceable from outside.
pub fn cases() -> &'static [Case] {
    CASES
}

/// Run every case against a freshly built provider each time.
pub fn run(under_test: &ProviderUnderTest) -> ConformanceReport {
    let outcomes = CASES
        .iter()
        .map(|case| {
            // A fresh provider per case: no case may be made to pass by an
            // earlier one's leftovers, and a real-filesystem provider gets a
            // temporary directory it owns for exactly this long.
            let instance = (under_test.factory)();
            let provider = instance.provider();
            let caps = provider.capabilities();

            let status = match case
                .requires()
                .iter()
                .find(|capability| !capability.is_set(&caps))
            {
                Some(missing) => CaseStatus::Skipped {
                    reason: format!("provider reports capabilities().{} = false", missing.flag()),
                },
                None => match case.invoke(provider, &under_test.expectations) {
                    Ok(()) => CaseStatus::Passed,
                    Err(Verdict::Skip(reason)) => CaseStatus::Skipped { reason },
                    Err(Verdict::Fail(detail)) => CaseStatus::Failed { detail },
                },
            };

            CaseOutcome {
                case: case.name(),
                requirement: case.requirement(),
                status,
            }
        })
        .collect();

    ConformanceReport {
        provider: under_test.name.clone(),
        outcomes,
    }
}

/// A deterministic rendering of everything a provider will show us.
///
/// Used to prove that a refused operation **performed no partial work**: the
/// fingerprint is taken before and after, and any difference is a change the
/// refusal was not allowed to make. Walks from the root through `list`,
/// recording kind, size, hidden flag and a content digest for every entry,
/// ordered by [`VfsName`] rather than by display form so that two distinct
/// non-UTF-8 names cannot collapse into one row.
///
/// Where an operation is itself unsupported the rendering records that fact,
/// which bounds how much the check can see:
///
/// - a provider that cannot **`list`** yields a constant fingerprint, so
///   "changed nothing" asserts nothing at all; for such a provider the
///   guarantee rests on the trait's default method bodies, which `quickthorn-vfs`
///   pins directly.
/// - a provider that can list but cannot **`read`** has every digest degrade
///   to `<unreadable: …>`. Entries appearing, disappearing, changing kind or
///   changing *length* are still caught — the `size` recorded on each entry
///   line is what catches the last of those — but a corruption that keeps a
///   file's length is invisible.
///
/// Neither hole can be closed from here: reading a medium you were told you
/// cannot read is not a check, it is a contradiction.
fn fingerprint(provider: &dyn VfsProvider) -> String {
    let mut out = String::new();
    match VPath::parse("/") {
        Ok(root) => render_dir(provider, &root, 0, &mut out),
        Err(err) => out.push_str(&format!("root path unparseable: {err}\n")),
    }
    out
}

fn render_dir(provider: &dyn VfsProvider, dir: &VPath, depth: usize, out: &mut String) {
    if depth > 8 {
        out.push_str(&format!("{}: depth limit\n", dir.display()));
        return;
    }
    let stream = match provider.list(dir, ListOptions::default()) {
        Ok(stream) => stream,
        Err(err) => {
            out.push_str(&format!("{}: list -> {err}\n", dir.display()));
            return;
        }
    };

    let mut entries: Vec<DirEntry> = Vec::new();
    for item in stream {
        match item {
            Ok(entry) => entries.push(entry),
            Err(err) => out.push_str(&format!("{}: entry -> {err}\n", dir.display())),
        }
    }
    entries.sort_by(|a, b| a.name.cmp(&b.name));

    for entry in entries {
        let mut child = dir.clone();
        child.push(entry.name.clone());
        out.push_str(&format!(
            "{} type={:?} size={} hidden={}\n",
            child.display(),
            entry.metadata.file_type,
            entry.metadata.size,
            entry.metadata.is_hidden
        ));
        if entry.metadata.is_dir() {
            render_dir(provider, &child, depth + 1, out);
        } else {
            out.push_str(&format!("  digest={}\n", content_digest(provider, &child)));
        }
    }
}

/// FNV-1a over a file's bytes, or the error that stopped us reading it.
///
/// A digest rather than the bytes themselves so the fingerprint stays a
/// sensible size next to a large payload, and a hash rather than a length so
/// that a same-length corruption still shows up.
fn content_digest(provider: &dyn VfsProvider, path: &VPath) -> String {
    let bytes = match provider
        .read(path)
        .and_then(|mut handle| handle.read_to_end())
    {
        Ok(bytes) => bytes,
        Err(err) => return format!("<unreadable: {err}>"),
    };
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in &bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x1000_0000_01b3);
    }
    format!("{:016x}/{}", hash, bytes.len())
}

/// [`ProviderInstance`]'s field order is a safety property, so it is pinned
/// rather than merely commented.
///
/// Mutation-testing finding: swapping the two fields changed nothing any test
/// could see, even though the comment on them claims a real-filesystem
/// provider depends on the order. Group 6 hands a `TempDir` to
/// [`ProviderInstance::owning`], and the wrong order removes that directory
/// while the provider may still hold open handles into it.
#[cfg(test)]
mod instance_tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// Records the order its two halves are dropped in.
    struct DropRecorder {
        who: &'static str,
        log: Arc<Mutex<Vec<&'static str>>>,
    }

    impl Drop for DropRecorder {
        fn drop(&mut self) {
            self.log
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .push(self.who);
        }
    }

    /// A provider that does nothing but record when it goes away. The
    /// recorder is held, never read: its `Drop` is the entire point.
    struct RecordingProvider {
        _recorder: DropRecorder,
    }

    impl VfsProvider for RecordingProvider {
        fn capabilities(&self) -> Capabilities {
            Capabilities::default()
        }
    }

    #[test]
    fn the_provider_is_dropped_before_what_it_owns() {
        let log: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));
        let instance = ProviderInstance::owning(
            Box::new(RecordingProvider {
                _recorder: DropRecorder {
                    who: "provider",
                    log: Arc::clone(&log),
                },
            }),
            DropRecorder {
                who: "owned",
                log: Arc::clone(&log),
            },
        );

        drop(instance);

        assert_eq!(
            *log.lock().unwrap_or_else(|err| err.into_inner()),
            vec!["provider", "owned"],
            "the provider must be gone before the resources it was pointed at: a `TempDir` \
             removed first pulls the ground out from under any handle still open"
        );
    }
}

/// The report API is itself load-bearing, so it is pinned here.
///
/// Mutation-testing finding: relaxing [`ConformanceReport::assert_conformant`]
/// to tolerate any skip survived the entire suite. Nothing else could catch it
/// — every registered provider either has no skips or declares them — and the
/// mechanism it defangs is the project's "no silent skips" rule, which is
/// exactly the kind of guarantee that fails quietly.
#[cfg(test)]
mod report_tests {
    use super::*;

    fn outcome(case: &'static str, status: CaseStatus) -> CaseOutcome {
        CaseOutcome {
            case,
            requirement: "vfs-write / a requirement",
            status,
        }
    }

    fn report(outcomes: Vec<CaseOutcome>) -> ConformanceReport {
        ConformanceReport {
            provider: "ProviderUnderTest".to_owned(),
            outcomes,
        }
    }

    #[test]
    fn a_clean_report_is_conformant() {
        report(vec![outcome("a_case", CaseStatus::Passed)]).assert_conformant();
    }

    #[test]
    #[should_panic(expected = "1 conformance failure(s)")]
    fn a_failure_is_refused() {
        report(vec![outcome(
            "a_case",
            CaseStatus::Failed {
                detail: "it did the wrong thing".to_owned(),
            },
        )])
        .assert_conformant();
    }

    /// The "no silent skips" rule: an undeclared skip is a failure of the run,
    /// not a quieter kind of pass.
    #[test]
    #[should_panic(expected = "skipped a different set of cases than declared")]
    fn an_undeclared_skip_is_refused() {
        report(vec![outcome(
            "a_case",
            CaseStatus::Skipped {
                reason: "nothing to assert".to_owned(),
            },
        )])
        .assert_conformant();
    }

    #[test]
    #[should_panic(expected = "skipped a different set of cases than declared")]
    fn a_declared_skip_that_did_not_happen_is_refused() {
        report(vec![outcome("a_case", CaseStatus::Passed)])
            .assert_conformant_with_skips(&["a_case"]);
    }

    #[test]
    fn a_declared_skip_that_did_happen_is_accepted() {
        report(vec![
            outcome("a_case", CaseStatus::Passed),
            outcome(
                "another_case",
                CaseStatus::Skipped {
                    reason: "nothing to assert".to_owned(),
                },
            ),
        ])
        .assert_conformant_with_skips(&["another_case"]);
    }

    /// A failure is only usable if it says which provider, which case, which
    /// requirement, and what went wrong.
    #[test]
    fn a_rendered_failure_names_provider_case_requirement_and_detail() {
        let rendered = report(vec![outcome(
            "the_failing_case",
            CaseStatus::Failed {
                detail: "expected AlreadyExists, got Ok(())".to_owned(),
            },
        )])
        .render();

        for expected in [
            "ProviderUnderTest",
            "the_failing_case",
            "vfs-write / a requirement",
            "expected AlreadyExists, got Ok(())",
        ] {
            assert!(
                rendered.contains(expected),
                "the rendered report must mention {expected:?}, got:\n{rendered}"
            );
        }
    }

    /// Both name lists are sorted, so a caller asserting on them is not
    /// exposed to the order cases happen to sit in the table.
    #[test]
    fn name_lists_are_sorted_and_partitioned() {
        let report = report(vec![
            outcome(
                "zeta",
                CaseStatus::Failed {
                    detail: "no".to_owned(),
                },
            ),
            outcome("alpha", CaseStatus::Passed),
            outcome(
                "mu",
                CaseStatus::Skipped {
                    reason: "why".to_owned(),
                },
            ),
            outcome(
                "beta",
                CaseStatus::Failed {
                    detail: "no".to_owned(),
                },
            ),
        ]);

        assert_eq!(report.failed_case_names(), vec!["beta", "zeta"]);
        assert_eq!(report.skipped_case_names(), vec!["mu"]);
        assert_eq!(report.passed_case_names(), vec!["alpha"]);
    }
}
