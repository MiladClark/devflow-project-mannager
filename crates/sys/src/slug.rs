//! Local HTTPS domain helpers (pure parts of electron/lib/proxy.ts).

use devflow_core::{handle, store, Args};

/// HTTPS port the local proxy listens on (8443 on Windows: no admin needed).
pub fn https_port() -> u16 {
    if cfg!(windows) {
        8443
    } else {
        443
    }
}

/// "My App!" → "my-app" (max 48 chars, never empty).
pub fn sanitize_slug(name: &str) -> String {
    let lower = name.to_lowercase();
    let mut out = String::new();
    let mut dash = false;
    for c in lower.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
            dash = false;
        } else if !dash {
            out.push('-');
            dash = true;
        }
    }
    let trimmed: String = out.trim_matches('-').chars().take(48).collect();
    if trimmed.is_empty() {
        "app".into()
    } else {
        trimmed
    }
}

fn slug_of(p: &devflow_core::types::Project) -> String {
    p.local_slug
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| sanitize_slug(&p.name))
}

/// `<slug>.<suffix>` for a project when local domains are enabled.
pub fn project_domain(project_id: &str) -> Option<String> {
    let p = store::project(project_id)?;
    let settings = store::settings();
    if !settings.local_domains_enabled {
        return None;
    }
    let suffix = match settings.local_domain_suffix.trim() {
        "" => "test",
        s => s,
    };
    Some(format!("{}.{suffix}", slug_of(&p)))
}

/// `None` when valid, else a user-facing error message.
pub fn validate_local_slug(slug: &str, exclude_project_id: Option<&str>) -> Option<String> {
    let s = slug.trim().to_lowercase();
    let re = regex::Regex::new(r"^[a-z0-9]([a-z0-9-]{0,46}[a-z0-9])?$").expect("static regex");
    if !re.is_match(&s) {
        return Some("Slug must be 2–48 characters: lowercase letters, numbers and hyphens.".into());
    }
    let settings = store::settings();
    let suffix = if settings.local_domain_suffix.is_empty() { "test".to_string() } else { settings.local_domain_suffix };
    let domain = format!("{s}.{suffix}");
    for p in store::projects() {
        if Some(p.id.as_str()) == exclude_project_id {
            continue;
        }
        if format!("{}.{suffix}", slug_of(&p)) == domain {
            return Some(format!("Domain {domain} is already used by \"{}\".", p.name));
        }
    }
    None
}

pub(crate) fn register() {
    handle("proxy:validateSlug", |a: Args| async move {
        let slug = a.str(0)?;
        let exclude = a.opt_str(1);
        Ok(validate_local_slug(&slug, exclude.as_deref()))
    });
    handle("proxy:domain", |a: Args| async move {
        let id = a.str(0)?;
        Ok(project_domain(&id))
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn slugs() {
        assert_eq!(sanitize_slug("My Cool App!"), "my-cool-app");
        assert_eq!(sanitize_slug("---"), "app");
        assert_eq!(sanitize_slug("a__b"), "a-b");
    }
}
