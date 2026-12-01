//! Supported/disabled build targets (port of `electron/lib/buildTargets.ts`).

use devflow_sys::Framework;

use crate::types::{BuildTargetId, DisabledTarget, RawBuildDetection};

const ELECTRON_ONLY_REASON: &str = "Windows Installer is available after Electron packaging is configured.";

fn disabled(id: BuildTargetId, reason: &str) -> DisabledTarget {
    DisabledTarget { id, reason: reason.to_string() }
}

/// `resolveTargets(detection)` → (supported, disabled).
pub fn resolve_targets(detection: &RawBuildDetection) -> (Vec<BuildTargetId>, Vec<DisabledTarget>) {
    resolve_targets_for(detection.is_electron, detection.framework)
}

pub fn resolve_targets_for(is_electron: bool, framework: Framework) -> (Vec<BuildTargetId>, Vec<DisabledTarget>) {
    use BuildTargetId::*;
    if is_electron {
        return (
            vec![WinPortable, WinNsis, WinZip],
            vec![
                disabled(StaticBuild, "This is a desktop app — use Windows Portable, Installer, or ZIP instead."),
                disabled(ZipArchive, "This is a desktop app — use Windows ZIP instead."),
            ],
        );
    }

    if framework == Framework::Unknown {
        return (
            vec![],
            vec![
                disabled(StaticBuild, "No recognized build script was found for this project."),
                disabled(ZipArchive, "No recognized build script was found for this project."),
                disabled(WinPortable, ELECTRON_ONLY_REASON),
                disabled(WinNsis, ELECTRON_ONLY_REASON),
                disabled(WinZip, ELECTRON_ONLY_REASON),
            ],
        );
    }

    (
        vec![StaticBuild, ZipArchive],
        vec![
            disabled(WinPortable, ELECTRON_ONLY_REASON),
            disabled(WinNsis, ELECTRON_ONLY_REASON),
            disabled(WinZip, ELECTRON_ONLY_REASON),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use BuildTargetId::*;

    #[test]
    fn electron_targets() {
        let (s, d) = resolve_targets_for(true, Framework::Electron);
        assert_eq!(s, vec![WinPortable, WinNsis, WinZip]);
        assert_eq!(d.iter().map(|t| t.id).collect::<Vec<_>>(), vec![StaticBuild, ZipArchive]);
        assert_eq!(d[1].reason, "This is a desktop app — use Windows ZIP instead.");
    }

    #[test]
    fn unknown_framework_has_no_targets() {
        let (s, d) = resolve_targets_for(false, Framework::Unknown);
        assert!(s.is_empty());
        assert_eq!(d.len(), 5);
        assert_eq!(d[0].reason, "No recognized build script was found for this project.");
        assert_eq!(d[4].reason, ELECTRON_ONLY_REASON);
    }

    #[test]
    fn web_targets() {
        for fw in [Framework::Vite, Framework::Next, Framework::React, Framework::Node, Framework::Tailwind] {
            let (s, d) = resolve_targets_for(false, fw);
            assert_eq!(s, vec![StaticBuild, ZipArchive]);
            assert_eq!(d.iter().map(|t| t.id).collect::<Vec<_>>(), vec![WinPortable, WinNsis, WinZip]);
        }
        let json = serde_json::to_value(resolve_targets_for(false, Framework::Vite).1).unwrap();
        assert_eq!(json[0]["id"], "win-portable");
    }
}
