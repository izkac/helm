#![no_main]

#[path = "support/archive.rs"]
mod archive;

use quickthorn_vfs::ArchiveKind;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| archive::list(data, "/seed.tar.bz2", ArchiveKind::TarBzip2));
