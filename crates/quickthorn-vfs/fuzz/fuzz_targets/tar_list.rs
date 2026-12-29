#![no_main]

#[path = "support/tar.rs"]
mod tar;

use quickthorn_vfs::ArchiveKind;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| tar::list(data, ArchiveKind::Tar));
