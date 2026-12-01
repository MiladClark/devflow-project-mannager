//! Streaming SHA-256 for potentially large build artifacts (port of `electron/lib/buildChecksum.ts`).

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use sha2::{Digest, Sha256};

/// `sha256File(path)` → lowercase hex digest. Blocking — call off the async runtime.
pub fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    #[test]
    fn known_digests() {
        let t = TempDir::new("sha");
        let empty = t.write("empty.bin", "");
        assert_eq!(sha256_file(&empty).unwrap(), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        let abc = t.write("abc.txt", "abc");
        assert_eq!(sha256_file(&abc).unwrap(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        // larger than one read buffer
        let big = t.write_bytes("big.bin", &vec![b'a'; 1_000_000]);
        assert_eq!(sha256_file(&big).unwrap(), "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0");
        assert!(sha256_file(&t.path().join("missing")).is_err());
    }
}
