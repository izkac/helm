//! Quickthorn test harness utilities.

mod aged;
pub mod archive_fixtures;
mod clock;
pub mod conformance;
mod dynamic_inputs;
pub mod env;
mod fake_vfs;
mod hostile;
mod memory;
mod name_index;
mod path_taken;
pub mod process_probe;
pub mod remote_fixture;
pub mod storage;
mod stress;
pub mod suggestions_corpus;
mod trash_fixture;
mod wait;

pub use aged::age_folder;
pub use clock::TestClock;
pub use dynamic_inputs::{FakeEnvLookup, FakeKnownFolders, FakeLocalCalendar};
pub use fake_vfs::{
    ElevationScript, FakeElevationPort, FakeVfs, FakeVfsBuilder, FakeVfsError, Fault, FaultReport,
    FaultRule, HangGate, MediumSnapshot, NodeAttributes, OpKind, StagedWrite, WatchScript,
};
pub use hostile::{
    apply_to_fake, fixtures, materialize, Applicability, AppliedFixture, HostileFixture, Os,
};
pub use memory::{current_rss_bytes, MemoryProbeError};
pub use name_index::{FakeNameIndex, FakeNameIndexError, NameIndexCalls, QueryFault};
pub use path_taken::{CopyPathTaken, PathTakenLog};
pub use stress::{materialize_stress_forest, materialize_stress_tree, ForestSpec, ForestSummary};
pub use trash_fixture::{
    hostile_lossy_alias_pair, BuiltTrashFixture, InjectedPurgeFault, InjectedRestoreFault,
    TrashFixture, TrashFixtureError, TrashFixtureItem,
};
pub use wait::tries;
