//! Streaming SHA-256 for file operations.

use sha2::{Digest, Sha256};

pub(crate) struct Sha256Hasher(Sha256);

impl Sha256Hasher {
    pub(crate) fn new() -> Self {
        Self(Sha256::new())
    }

    pub(crate) fn update(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }

    pub(crate) fn finalize(self) -> [u8; 32] {
        self.0.finalize().into()
    }
}

#[cfg(test)]
mod tests {
    use super::Sha256Hasher;

    #[test]
    fn sha256_matches_nist_vectors() {
        // NIST SHA-256 one- and two-block examples:
        // https://csrc.nist.gov/csrc/media/projects/cryptographic-standards-and-guidelines/documents/examples/sha256.pdf
        let vectors: [(&[u8], [u8; 32]); 2] = [
            (
                b"abc",
                [
                    0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d,
                    0xae, 0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10,
                    0xff, 0x61, 0xf2, 0x00, 0x15, 0xad,
                ],
            ),
            (
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq",
                [
                    0x24, 0x8d, 0x6a, 0x61, 0xd2, 0x06, 0x38, 0xb8, 0xe5, 0xc0, 0x26, 0x93, 0x0c,
                    0x3e, 0x60, 0x39, 0xa3, 0x3c, 0xe4, 0x59, 0x64, 0xff, 0x21, 0x67, 0xf6, 0xec,
                    0xed, 0xd4, 0x19, 0xdb, 0x06, 0xc1,
                ],
            ),
        ];
        for (bytes, expected) in vectors {
            let mut hasher = Sha256Hasher::new();
            hasher.update(bytes);
            assert_eq!(hasher.finalize(), expected);
        }
    }

    #[test]
    fn sha256_digest_is_independent_of_chunk_boundaries() {
        let bytes: Vec<_> = (0..=u8::MAX).cycle().take(513).collect();
        let mut whole = Sha256Hasher::new();
        whole.update(&bytes);
        let expected = whole.finalize();

        for chunk_size in [1, 17, 64, 256] {
            let mut chunked = Sha256Hasher::new();
            for chunk in bytes.chunks(chunk_size) {
                chunked.update(chunk);
            }
            assert_eq!(chunked.finalize(), expected, "chunk size {chunk_size}");
        }
    }
}
