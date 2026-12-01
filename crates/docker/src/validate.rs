//! Input validation: every id / name / reference coming from the renderer is
//! checked against Docker's own grammar before it reaches the engine API or
//! a `docker` command line (which never goes through a shell anyway).

use std::sync::LazyLock;

use regex::Regex;

fn re(p: &str) -> Regex {
    Regex::new(p).expect("static regex")
}

/// Container id (hex) or name: `[a-zA-Z0-9][a-zA-Z0-9_.-]*` (Docker's name
/// grammar; ids are hex so they match too).
static CONTAINER_REF: LazyLock<Regex> = LazyLock::new(|| re(r"^[A-Za-z0-9][A-Za-z0-9_.-]{0,254}$"));
/// Volume names share the container-name grammar.
static VOLUME_NAME: LazyLock<Regex> = LazyLock::new(|| re(r"^[A-Za-z0-9][A-Za-z0-9_.-]{0,254}$"));
/// Image id: `sha256:<64 hex>` or a (short) hex id.
static IMAGE_ID: LazyLock<Regex> = LazyLock::new(|| re(r"^(?:sha256:[0-9a-f]{64}|[0-9a-f]{12,64})$"));
/// Compose project names (compose-spec): lowercase letters, digits, `-`, `_`.
static COMPOSE_PROJECT: LazyLock<Regex> = LazyLock::new(|| re(r"^[a-z0-9][a-z0-9_-]{0,127}$"));
/// A shell / program inside a container: `bash`, `sh`, `/bin/ash`, `psql`.
static SHELL: LazyLock<Regex> = LazyLock::new(|| re(r"^/?[A-Za-z0-9_][A-Za-z0-9_./+-]{0,63}$"));

/// distribution/reference grammar (`reference.ReferenceRegexp`).
static REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    let alnum = r"[a-z0-9]+";
    let sep = r"(?:[._]|__|[-]+)";
    let path_component = format!("{alnum}(?:{sep}{alnum})*");
    let domain_component = r"(?:[a-zA-Z0-9]|[a-zA-Z0-9][a-zA-Z0-9-]*[a-zA-Z0-9])";
    let domain_name = format!(r"{domain_component}(?:\.{domain_component})*");
    let host = format!(r"(?:{domain_name}|\[[a-fA-F0-9:]+\])");
    let domain = format!(r"{host}(?::[0-9]+)?");
    let name = format!(r"(?:{domain}/)?{path_component}(?:/{path_component})*");
    let tag = r"[\w][\w.-]{0,127}";
    let digest = r"[A-Za-z][A-Za-z0-9]*(?:[-_+.][A-Za-z][A-Za-z0-9]*)*:[0-9a-fA-F]{32,}";
    re(&format!(r"^(?P<name>{name})(?::(?P<tag>{tag}))?(?:@(?P<digest>{digest}))?$"))
});

const NAME_TOTAL_LENGTH_MAX: usize = 255;

pub fn container_ref(s: &str) -> Result<String, String> {
    let t = s.trim();
    let t = t.strip_prefix('/').unwrap_or(t);
    if CONTAINER_REF.is_match(t) {
        Ok(t.to_string())
    } else {
        Err("Invalid container id".to_string())
    }
}

pub fn volume_name(s: &str) -> Result<String, String> {
    let t = s.trim();
    if VOLUME_NAME.is_match(t) {
        Ok(t.to_string())
    } else {
        Err("Invalid volume name".to_string())
    }
}

pub fn compose_project(s: &str) -> Result<String, String> {
    let t = s.trim();
    if COMPOSE_PROJECT.is_match(t) {
        Ok(t.to_string())
    } else {
        Err("Invalid compose project name".to_string())
    }
}

pub fn shell(s: &str) -> Result<String, String> {
    let t = s.trim();
    if SHELL.is_match(t) && !t.contains("..") {
        Ok(t.to_string())
    } else {
        Err("Invalid shell".to_string())
    }
}

/// A parsed image reference (`[domain/]path[:tag][@digest]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageRef {
    pub name: String,
    pub tag: Option<String>,
    pub digest: Option<String>,
}

impl ImageRef {
    /// What the engine API's `tag` parameter needs for a pull: the digest when
    /// pinned, else the tag, else `latest` (an empty tag would pull EVERY tag).
    pub fn pull_tag(&self) -> String {
        self.digest.clone().or_else(|| self.tag.clone()).unwrap_or_else(|| "latest".to_string())
    }
    /// Canonical display form (`redis` → `redis:latest`).
    pub fn display(&self) -> String {
        match (&self.tag, &self.digest) {
            (_, Some(d)) => format!("{}@{d}", self.name),
            (Some(t), None) => format!("{}:{t}", self.name),
            (None, None) => format!("{}:latest", self.name),
        }
    }
}

/// Validate + parse an image reference the way `docker pull` does.
pub fn image_ref(s: &str) -> Result<ImageRef, String> {
    let t = s.trim();
    let invalid = || format!("Invalid image reference: {t:?}");
    if t.is_empty() || t.len() > 512 {
        return Err(invalid());
    }
    let caps = REFERENCE.captures(t).ok_or_else(invalid)?;
    let name = caps.name("name").map(|m| m.as_str().to_string()).unwrap_or_default();
    if name.len() > NAME_TOTAL_LENGTH_MAX {
        return Err(invalid());
    }
    Ok(ImageRef {
        name,
        tag: caps.name("tag").map(|m| m.as_str().to_string()),
        digest: caps.name("digest").map(|m| m.as_str().to_string()),
    })
}

/// `docker:removeImage` target: an image id or a reference.
pub fn image_target(s: &str) -> Result<String, String> {
    let t = s.trim();
    if IMAGE_ID.is_match(t) || image_ref(t).is_ok() {
        Ok(t.to_string())
    } else {
        Err(format!("Invalid image: {t:?}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn container_refs() {
        let id = "4fc53aa1394c4d1a8f0b2d0f6d8a1b9e3c2e1f0a9b8c7d6e5f4a3b2c1d0e9f8a";
        assert_eq!(container_ref(id).unwrap(), id);
        assert_eq!(container_ref("4fc53aa1394c").unwrap(), "4fc53aa1394c");
        assert_eq!(container_ref("/hosh-postgres-1").unwrap(), "hosh-postgres-1");
        assert_eq!(container_ref(" my_db.1 ").unwrap(), "my_db.1");
        for bad in ["", "/", "-rf", ".hidden", "a b", "a;rm", "a/b", "../x", "x\0", "a$b", "näme", &"a".repeat(256)] {
            assert!(container_ref(bad).is_err(), "{bad:?} should be rejected");
        }
    }

    #[test]
    fn other_names() {
        assert!(volume_name("hosh_hosh-postgres").is_ok());
        assert!(volume_name("3f1a0b9c8d7e6f5a4b3c2d1e0f9a8b7c6d5e4f3a2b1c0d9e8f7a6b5c4d3e2f1a").is_ok());
        assert!(volume_name("../etc").is_err() && volume_name("-v").is_err() && volume_name("").is_err());
        assert!(compose_project("iranrender-devkit").is_ok() && compose_project("my_app2").is_ok());
        assert!(compose_project("My App").is_err() && compose_project("-p").is_err() && compose_project("").is_err());
        assert_eq!(shell("bash").unwrap(), "bash");
        assert_eq!(shell("/bin/ash").unwrap(), "/bin/ash");
        assert!(shell("redis-cli").is_ok() && shell("psql").is_ok());
        for bad in ["", "-c", "bash -c id", "sh;id", "$(id)", "/../bin/sh", "a`b`"] {
            assert!(shell(bad).is_err(), "{bad:?} should be rejected");
        }
    }

    #[test]
    fn image_references() {
        let r = image_ref("alpine:3.20").unwrap();
        assert_eq!((r.name.as_str(), r.tag.as_deref(), r.digest.as_deref()), ("alpine", Some("3.20"), None));
        assert_eq!(r.pull_tag(), "3.20");
        let r = image_ref("redis").unwrap();
        assert_eq!((r.pull_tag(), r.display()), ("latest".to_string(), "redis:latest".to_string()));
        let r = image_ref("localhost:5000/team/app:v1.2.3-rc.1").unwrap();
        assert_eq!((r.name.as_str(), r.tag.as_deref()), ("localhost:5000/team/app", Some("v1.2.3-rc.1")));
        let r = image_ref("docker.elastic.co/elasticsearch/elasticsearch:9.1.0").unwrap();
        assert_eq!(r.name, "docker.elastic.co/elasticsearch/elasticsearch");
        let d = "sha256:aa90e97ee862e558111d34cfb8b2c4bec768c2b039fb791341686928560263b3";
        let r = image_ref(&format!("postgres:17-alpine@{d}")).unwrap();
        assert_eq!((r.tag.as_deref(), r.digest.as_deref()), (Some("17-alpine"), Some(d)));
        assert_eq!(r.pull_tag(), d);
        assert!(image_ref("ghcr.io/owner/repo__x/sub-path_1").is_ok());
        assert!(image_ref("[::1]:5000/x:y").is_ok());
        for bad in [
            "",
            "Alpine",
            "alpine:",
            ":tag",
            "alpine:tag with space",
            "-alpine",
            "alpine;rm -rf /",
            "alpine:3.20 --privileged",
            "a//b",
            "alpine@sha256:xyz",
            "alpine:.bad",
            "http://evil/x",
            "$(whoami)",
        ] {
            assert!(image_ref(bad).is_err(), "{bad:?} should be rejected");
        }
        assert!(image_ref(&format!("{}:x", "a".repeat(300))).is_err());
        // removeImage accepts ids too
        assert!(image_target("sha256:b0f9560a2de0aa90e97ee862e558111d34cfb8b2c4bec768c2b039fb79134168").is_ok());
        assert!(image_target("b0f9560a2de0").is_ok());
        assert!(image_target("redis:7-alpine").is_ok());
        assert!(image_target("sha256:").is_err() && image_target("--force").is_err() && image_target("SHA256:ab").is_err());
    }
}
