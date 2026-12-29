//! Host-independent free-space snapshots and disposable producer fixtures.
use crate::TestClock;
use quickthorn_core::Clock;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use std::{fs, io};

pub struct Drive {
    pub identity: String,
    pub free: u64,
    pub owner_start: Option<u64>,
    clock: TestClock,
    origin: Instant,
}

impl Drive {
    pub fn new(identity: &str, free: u64) -> Self {
        let clock = TestClock::new(Duration::ZERO);
        Self {
            identity: identity.into(),
            free,
            owner_start: None,
            origin: clock.now(),
            clock,
        }
    }
    pub fn step(&mut self, seconds: u64, free: u64) -> i64 {
        self.clock.advance(Duration::from_secs(seconds));
        self.free = free;
        self.clock.now().duration_since(self.origin).as_secs() as i64
    }
}

pub fn cargo_session(root: &Path, objects: usize, mixed: bool) -> io::Result<PathBuf> {
    let path = root.join("repo/target/debug/incremental/crate-id/s-aaaa-bbbb-cccccccccccc");
    fs::create_dir_all(&path)?;
    fs::write(root.join("repo/Cargo.toml"), b"[workspace]")?;
    fs::write(
        root.join("repo/target/CACHEDIR.TAG"),
        b"Signature: 8a477f597d28d172789f06886806bc55",
    )?;
    fs::write(root.join("repo/target/.rustc_info.json"), b"{}")?;
    fs::write(path.with_file_name("s-aaaa-bbbb.lock"), b"")?;
    let old = std::time::SystemTime::now() - Duration::from_secs(2 * 86400);
    for name in ["dep-graph.bin", "query-cache.bin", "work-products.bin"]
        .into_iter()
        .map(String::from)
        .chain((0..objects).map(|i| format!("{i:016x}.o")))
    {
        let file = path.join(name);
        fs::write(&file, b"data")?;
        fs::File::options()
            .write(true)
            .open(file)?
            .set_modified(old)?;
    }
    if mixed {
        fs::write(path.join("important.txt"), "preserve")?;
    }
    Ok(path)
}
