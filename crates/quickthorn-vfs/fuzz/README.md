# quickthorn-vfs archive fuzz targets

`cargo-fuzz` targets for zip/tar/7z/ISO `list` (same provider parse path as production).
In-repo corpus under `corpus/` includes truncated
and hostile fixtures.

## Prerequisites

Nightly Rust + [`cargo-fuzz`](https://github.com/rust-fuzz/cargo-fuzz):

```bash
rustup toolchain install nightly
cargo install cargo-fuzz
```

## Run

From this directory (`crates/quickthorn-vfs/fuzz`):

```bash
cargo +nightly fuzz run zip_list -- -max_total_time=60
cargo +nightly fuzz run tar_list -- -max_total_time=60
cargo +nightly fuzz run tar_xz_list -- -max_total_time=60
cargo +nightly fuzz run tar_zst_list -- -max_total_time=60
cargo +nightly fuzz run tar_bz2_list -- -max_total_time=60
cargo +nightly fuzz run sevenz_list -- -max_total_time=60
cargo +nightly fuzz run iso_list -- -max_total_time=60
```

Corpus-only replay (no mutation budget) uses `-runs=0` after the seed corpus loads.

## CI

PR CI on Linux replays the checked-in corpus via
`cargo test -p quickthorn-vfs --test integration archive_fuzz_corpus::` (stable toolchain — no
libFuzzer). Full `cargo fuzz` runs remain optional / local / nightly.

Regenerate the ISO fixture and corpus images with `python generate_iso_corpus.py`.
