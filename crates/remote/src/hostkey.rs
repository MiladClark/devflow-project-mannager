//! Host keys: OpenSSH-style fingerprints, `known_hosts` rendering and the
//! pinned-key comparison used for trust-on-first-use.

use base64::Engine as _;
use russh::keys::PublicKey;
use sha2::{Digest, Sha256};

/// `SHA256:<base64 without padding>` of the key blob — what `ssh-keygen -lf`
/// and the OpenSSH "key fingerprint is" prompt show.
pub fn fingerprint_of_blob(blob: &[u8]) -> String {
    let digest = Sha256::digest(blob);
    format!("SHA256:{}", base64::engine::general_purpose::STANDARD_NO_PAD.encode(digest))
}

/// Wire encoding of the public key (the blob that is fingerprinted and that
/// appears base64-encoded in `known_hosts` / `authorized_keys`).
pub fn key_blob(key: &PublicKey) -> Vec<u8> {
    key.to_bytes().unwrap_or_default()
}

pub fn fingerprint(key: &PublicKey) -> String {
    fingerprint_of_blob(&key_blob(key))
}

/// Algorithm name as written in `known_hosts` (`ssh-ed25519`, `ssh-rsa`,
/// `ecdsa-sha2-nistp256`, …).
pub fn algorithm(key: &PublicKey) -> String {
    key.algorithm().as_str().to_string()
}

/// `<algorithm> <base64 blob>` — the stored pinned form (no comment).
pub fn to_openssh(key: &PublicKey) -> String {
    format!("{} {}", algorithm(key), base64::engine::general_purpose::STANDARD.encode(key_blob(key)))
}

pub fn parse_openssh(s: &str) -> Option<PublicKey> {
    PublicKey::from_openssh(s.trim()).ok()
}

/// Host pattern OpenSSH looks up in `known_hosts`: `host` for port 22,
/// `[host]:port` otherwise; names are matched lower-case.
pub fn known_hosts_pattern(host: &str, port: u16) -> String {
    let h = host.to_ascii_lowercase();
    if port == 22 {
        h
    } else {
        format!("[{h}]:{port}")
    }
}

/// One `known_hosts` line for the pinned key.
pub fn known_hosts_line(host: &str, port: u16, pinned_openssh: &str) -> String {
    let mut parts = pinned_openssh.split_whitespace();
    let alg = parts.next().unwrap_or_default();
    let b64 = parts.next().unwrap_or_default();
    format!("{} {alg} {b64}\n", known_hosts_pattern(host, port))
}

/// `-o HostKeyAlgorithms=` value that makes ssh.exe negotiate the pinned key's
/// type (RSA keys are signed with SHA-2 — `ssh-rsa`/SHA-1 stays disabled).
pub fn host_key_algorithms(alg: &str) -> Option<String> {
    match alg {
        "ssh-rsa" => Some("rsa-sha2-512,rsa-sha2-256".into()),
        "ssh-ed25519" | "ecdsa-sha2-nistp256" | "ecdsa-sha2-nistp384" | "ecdsa-sha2-nistp521" => Some(alg.into()),
        _ => None,
    }
}

/// How a presented key relates to what is pinned for the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyMatch {
    /// nothing pinned yet
    Unknown,
    Trusted,
    /// pinned key differs — possible man-in-the-middle
    Changed,
}

/// Compare a presented key with the pinned one (full key when we have it,
/// otherwise the fingerprint).
pub fn compare(presented: &PublicKey, pinned_openssh: Option<&str>, pinned_fp: Option<&str>) -> KeyMatch {
    if let Some(pinned) = pinned_openssh.and_then(parse_openssh) {
        return if key_blob(&pinned) == key_blob(presented) { KeyMatch::Trusted } else { KeyMatch::Changed };
    }
    match pinned_fp {
        Some(fp) if !fp.is_empty() => {
            if fp == fingerprint(presented) {
                KeyMatch::Trusted
            } else {
                KeyMatch::Changed
            }
        }
        _ => KeyMatch::Unknown,
    }
}

pub fn changed_key_error(host: &str, port: u16, presented_fp: &str, pinned_fp: &str) -> String {
    format!(
        "HOST KEY CHANGED for {host}:{port}! The server presented {presented_fp}, but {pinned_fp} is pinned. \
         Someone could be intercepting this connection (man-in-the-middle attack), or the server was reinstalled. \
         Nothing was sent. Verify the new fingerprint with the server's administrator before trusting it."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    // Generated with OpenSSH_for_Windows_9.5p2 `ssh-keygen`; fingerprints are
    // the `ssh-keygen -lf <file>.pub` output for the same files.
    const ED25519: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAILeMcTvzl21FTXPEZf8H+d1jBONuSw0YGRRbUEosOV4j";
    const ED25519_FP: &str = "SHA256:qBN9EtuU2sBP7uOZ2Y8LJ01Lzbn2TF41MASmplICLZI";
    const RSA: &str = "ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAAAgQDGkHaXXrrQ0DiF1kVqXOFr+2cq+1KvfkcZIEmK9jYPrbMzoMJetGTnPIAfsepaks3ivR8K4J7yuG6pWNtFqR2rOEw2Nk8k6pR0opH4SoHdL1nNSnd2Ni18ZH4sBkOrhZtuQi96cBNyR8DDRLEQ9jUlccJNpBfO6F9VgMoHgip7HQ==";
    const RSA_FP: &str = "SHA256:Ff8YY9KojzuXMAHP46VoIvEYcr1YEieB/omdo6xsm6c";

    #[test]
    fn fingerprint_matches_openssh() {
        let k = parse_openssh(ED25519).unwrap();
        assert_eq!(fingerprint(&k), ED25519_FP);
        // and agrees with ssh-key's own implementation
        assert_eq!(k.fingerprint(russh::keys::HashAlg::Sha256).to_string(), ED25519_FP);
        assert_eq!(algorithm(&k), "ssh-ed25519");
        assert_eq!(to_openssh(&k), ED25519);
    }

    #[test]
    fn rsa_round_trip() {
        let k = parse_openssh(RSA).unwrap();
        assert_eq!(algorithm(&k), "ssh-rsa");
        assert_eq!(to_openssh(&k), RSA);
        assert_eq!(fingerprint(&k), RSA_FP);
        assert_eq!(fingerprint(&k), k.fingerprint(russh::keys::HashAlg::Sha256).to_string());
    }

    #[test]
    fn known_hosts_rendering() {
        assert_eq!(known_hosts_pattern("Example.COM", 22), "example.com");
        assert_eq!(known_hosts_pattern("10.0.0.5", 2222), "[10.0.0.5]:2222");
        assert_eq!(known_hosts_pattern("::1", 2222), "[::1]:2222");
        assert_eq!(known_hosts_line("h", 22, ED25519), format!("h {ED25519}\n"));
        assert_eq!(
            known_hosts_line("127.0.0.1", 49153, &format!("{ED25519} comment")),
            format!("[127.0.0.1]:49153 {ED25519}\n")
        );
    }

    #[test]
    fn host_key_algorithm_option() {
        assert_eq!(host_key_algorithms("ssh-rsa").unwrap(), "rsa-sha2-512,rsa-sha2-256");
        assert_eq!(host_key_algorithms("ssh-ed25519").unwrap(), "ssh-ed25519");
        assert_eq!(host_key_algorithms("sk-ssh-ed25519@openssh.com"), None);
    }

    #[test]
    fn pin_comparison() {
        let ed = parse_openssh(ED25519).unwrap();
        let rsa = parse_openssh(RSA).unwrap();
        assert_eq!(compare(&ed, None, None), KeyMatch::Unknown);
        assert_eq!(compare(&ed, Some(ED25519), None), KeyMatch::Trusted);
        assert_eq!(compare(&ed, Some(RSA), Some(ED25519_FP)), KeyMatch::Changed); // full key wins
        assert_eq!(compare(&ed, None, Some(ED25519_FP)), KeyMatch::Trusted);
        assert_eq!(compare(&rsa, None, Some(ED25519_FP)), KeyMatch::Changed);
        assert!(changed_key_error("h", 22, "SHA256:a", "SHA256:b").contains("man-in-the-middle"));
    }
}
