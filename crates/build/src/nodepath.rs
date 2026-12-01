//! Node `path.win32` helpers so paths shown to the user (icon path, test-file
//! paths) are spelled exactly like the Electron build produced them.

/// `path.win32.join(base, rel)`.
pub fn join(base: &str, rel: &str) -> String {
    if base.is_empty() {
        return normalize(rel);
    }
    if rel.is_empty() {
        return normalize(base);
    }
    normalize(&format!("{base}\\{rel}"))
}

fn is_sep(c: char) -> bool {
    c == '\\' || c == '/'
}

/// `path.win32.normalize(p)`: `/` → `\`, duplicate separators collapsed,
/// `.`/`..` resolved, trailing separator kept, `""` → `"."`.
pub fn normalize(p: &str) -> String {
    if p.is_empty() {
        return ".".into();
    }
    let s: String = p.chars().map(|c| if c == '/' { '\\' } else { c }).collect();
    let chars: Vec<char> = s.chars().collect();

    // root: UNC (\\server\share), drive (C: / C:\), or rooted (\)
    let mut device = String::new();
    let mut absolute = false;
    let mut rest_start = 0usize;
    if chars.len() >= 2 && chars[0] == '\\' && chars[1] == '\\' {
        // \\server\share[\...]
        let mut i = 2;
        let server_start = i;
        while i < chars.len() && chars[i] != '\\' {
            i += 1;
        }
        if i > server_start && i < chars.len() {
            let server: String = chars[server_start..i].iter().collect();
            while i < chars.len() && chars[i] == '\\' {
                i += 1;
            }
            let share_start = i;
            while i < chars.len() && chars[i] != '\\' {
                i += 1;
            }
            if i > share_start {
                let share: String = chars[share_start..i].iter().collect();
                device = format!("\\\\{server}\\{share}");
                absolute = true;
                rest_start = i;
            }
        }
        if device.is_empty() {
            absolute = true;
            rest_start = 0;
        }
    } else if chars.len() >= 2 && chars[0].is_ascii_alphabetic() && chars[1] == ':' {
        device = chars[..2].iter().collect();
        rest_start = 2;
        absolute = chars.len() > 2 && chars[2] == '\\';
    } else if chars[0] == '\\' {
        absolute = true;
    }

    let rest: String = chars[rest_start..].iter().collect();
    let trailing = s.ends_with('\\');
    let mut segs: Vec<&str> = Vec::new();
    for seg in rest.split('\\') {
        match seg {
            "" | "." => {}
            ".." => {
                if segs.last().is_some_and(|s| *s != "..") {
                    segs.pop();
                } else if !absolute {
                    segs.push("..");
                }
            }
            other => segs.push(other),
        }
    }
    let mut tail = segs.join("\\");
    if tail.is_empty() && !absolute {
        tail = ".".into();
    }
    if !tail.is_empty() && trailing {
        tail.push('\\');
    }
    if absolute {
        format!("{device}\\{tail}")
    } else {
        format!("{device}{tail}")
    }
}

/// `path.basename(p)` (win32: trailing separators ignored).
pub fn basename(p: &str) -> String {
    let trimmed = p.trim_end_matches(is_sep);
    // a bare drive ("C:" / "C:\") has no basename
    if trimmed.len() == 2 && trimmed.as_bytes()[1] == b':' {
        return String::new();
    }
    trimmed.rsplit(is_sep).next().unwrap_or("").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_like_node() {
        assert_eq!(join("D:\\dev\\app", "build/icon.ico"), "D:\\dev\\app\\build\\icon.ico");
        assert_eq!(join("D:/dev/app/", "public/icon.png"), "D:\\dev\\app\\public\\icon.png");
        assert_eq!(join("D:\\dev\\app\\", "dist"), "D:\\dev\\app\\dist");
        assert_eq!(join("D:\\dev\\app", ".\\out\\..\\release"), "D:\\dev\\app\\release");
        assert_eq!(join("\\\\srv\\share\\app", "x"), "\\\\srv\\share\\app\\x");
        assert_eq!(join("rel", "a/b"), "rel\\a\\b");
        assert_eq!(normalize("C:\\"), "C:\\");
        assert_eq!(normalize("a\\..\\..\\b"), "..\\b");
        assert_eq!(normalize("D:\\x\\y\\"), "D:\\x\\y\\");
    }

    #[test]
    fn basename_like_node() {
        assert_eq!(basename("D:\\dev\\My App"), "My App");
        assert_eq!(basename("D:\\dev\\my-app\\"), "my-app");
        assert_eq!(basename("D:/dev/x"), "x");
        assert_eq!(basename("D:\\"), "");
    }
}
