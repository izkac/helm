//! Mutable, counting dynamic-target inputs. Never read the host environment,
//! user-directory configuration or clock; values stay in their native encoding.
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Mutex;

use quickthorn_core::{
    EnvLookup, KnownFolderError, KnownFolders, LocalCalendar, LocalDate, LocalDateError,
    NativeKnownFolder,
};

#[derive(Default)]
struct EnvironmentState {
    values: Vec<(String, OsString)>,
    calls: Vec<String>,
}

/// In-memory environment with the same name equality as native lookup.
#[derive(Default)]
pub struct FakeEnvLookup {
    state: Mutex<EnvironmentState>,
}

impl FakeEnvLookup {
    /// Replace or remove a variable without performing a counted lookup.
    pub fn set(&self, name: &str, value: Option<OsString>) {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        state
            .values
            .retain(|(key, _)| !quickthorn_platform::environment::names_equal(key, name));
        if let Some(value) = value {
            state.values.push((name.to_owned(), value));
        }
    }

    pub fn calls(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .calls
            .clone()
    }
}

impl EnvLookup for FakeEnvLookup {
    fn var_os(&self, name: &str) -> Option<OsString> {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        state.calls.push(name.to_owned());
        state
            .values
            .iter()
            .find(|(key, _)| quickthorn_platform::environment::names_equal(key, name))
            .map(|(_, value)| value.clone())
    }
}

#[derive(Default)]
struct FolderState {
    values: Vec<(NativeKnownFolder, Result<PathBuf, KnownFolderError>)>,
    calls: Vec<NativeKnownFolder>,
}

/// Unconfigured folders return the platform's typed unavailable error.
#[derive(Default)]
pub struct FakeKnownFolders {
    state: Mutex<FolderState>,
}

impl FakeKnownFolders {
    pub fn set(&self, folder: NativeKnownFolder, result: Result<PathBuf, KnownFolderError>) {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        state.values.retain(|(key, _)| *key != folder);
        state.values.push((folder, result));
    }

    pub fn calls(&self) -> Vec<NativeKnownFolder> {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .calls
            .clone()
    }
}

impl KnownFolders for FakeKnownFolders {
    fn resolve(&self, folder: NativeKnownFolder) -> Result<PathBuf, KnownFolderError> {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        state.calls.push(folder);
        state
            .values
            .iter()
            .find(|(key, _)| *key == folder)
            .map(|(_, value)| value.clone())
            .unwrap_or(Err(KnownFolderError::Unavailable { folder }))
    }
}

struct CalendarState {
    result: Result<LocalDate, LocalDateError>,
    calls: usize,
}

/// A checked date or explicit failure, changed only by the test.
pub struct FakeLocalCalendar {
    state: Mutex<CalendarState>,
}

impl FakeLocalCalendar {
    pub fn new(result: Result<LocalDate, LocalDateError>) -> Self {
        Self {
            state: Mutex::new(CalendarState { result, calls: 0 }),
        }
    }

    pub fn set(&self, result: Result<LocalDate, LocalDateError>) {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).result = result;
    }

    pub fn calls(&self) -> usize {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).calls
    }
}

impl LocalCalendar for FakeLocalCalendar {
    fn snapshot(&self) -> Result<LocalDate, LocalDateError> {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        state.calls += 1;
        state.result
    }
}
