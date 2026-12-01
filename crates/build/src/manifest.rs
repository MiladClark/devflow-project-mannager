//! build-manifest.json / build-log.txt / checksums.txt (port of `electron/lib/buildManifestGen.ts`).

use std::fs;
use std::io;
use std::path::PathBuf;

use devflow_sys::{LogLine, LogStream};
use serde_json::{Map, Value};

use crate::nodepath;
use crate::types::{BuildManifest, BuildManifestChecksums, BuildOutputFile};

/// `process.platform` of this build of the app.
pub fn node_platform() -> &'static str {
    match std::env::consts::OS {
        "windows" => "win32",
        "macos" => "darwin",
        other => other,
    }
}

/// `process.arch` of this build of the app.
pub fn node_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "x64",
        "x86" => "ia32",
        "aarch64" => "arm64",
        "arm" => "arm",
        other => other,
    }
}

/// `new Date(ms).toISOString()`.
pub fn iso_date(ms: u64) -> String {
    chrono::DateTime::<chrono::Utc>::from_timestamp_millis(ms as i64)
        .unwrap_or_default()
        .format("%Y-%m-%dT%H:%M:%S%.3fZ")
        .to_string()
}

fn stream_str(s: LogStream) -> &'static str {
    match s {
        LogStream::Out => "out",
        LogStream::Err => "err",
        LogStream::Sys => "sys",
    }
}

/// `ManifestInput`.
pub struct ManifestInput<'a> {
    pub export_dir: &'a str,
    pub app_name: &'a str,
    pub package_name: &'a str,
    pub version: &'a str,
    pub framework: &'a str,
    pub build_command: &'a str,
    pub installer_type: Vec<String>,
    pub output_files: &'a [BuildOutputFile],
    pub logs: &'a [LogLine],
}

/// Paths written by [`write_manifest_files`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestPaths {
    pub manifest_path: String,
    pub log_path: String,
    pub checksums_path: String,
}

/// The manifest object (`buildDate` = `now_ms`).
pub fn render_manifest(input: &ManifestInput, now_ms: u64) -> BuildManifest {
    let mut sha = Map::new();
    for f in input.output_files {
        sha.insert(f.name.clone(), Value::String(f.sha256.clone()));
    }
    BuildManifest {
        app_name: input.app_name.into(),
        package_name: input.package_name.into(),
        version: input.version.into(),
        framework: input.framework.into(),
        platform: node_platform().into(),
        architecture: node_arch().into(),
        build_date: iso_date(now_ms),
        build_command: input.build_command.into(),
        installer_type: input.installer_type.clone(),
        output_files: input.output_files.iter().map(|f| f.name.clone()).collect(),
        output_directory: input.export_dir.into(),
        checksums: BuildManifestChecksums { sha256: sha },
    }
}

/// build-log.txt: `[ISO] [stream] text` per line, joined by `\n`.
pub fn render_log_text(logs: &[LogLine]) -> String {
    logs.iter()
        .map(|l| format!("[{}] [{}] {}", iso_date(l.ts), stream_str(l.stream), l.text))
        .collect::<Vec<_>>()
        .join("\n")
}

/// checksums.txt: `<sha256>  <name>` per file, joined by `\n`.
pub fn render_checksums(files: &[BuildOutputFile]) -> String {
    files.iter().map(|f| format!("{}  {}", f.sha256, f.name)).collect::<Vec<_>>().join("\n")
}

/// `writeManifestFiles(input)` — writes build-manifest.json (2-space JSON),
/// build-log.txt and checksums.txt into the export directory.
pub fn write_manifest_files(input: &ManifestInput) -> io::Result<ManifestPaths> {
    fs::create_dir_all(PathBuf::from(input.export_dir))?;

    let manifest = render_manifest(input, devflow_core::now_ms());
    let manifest_path = nodepath::join(input.export_dir, "build-manifest.json");
    let json = serde_json::to_string_pretty(&manifest).map_err(io::Error::other)?;
    fs::write(&manifest_path, json)?;

    let log_path = nodepath::join(input.export_dir, "build-log.txt");
    fs::write(&log_path, render_log_text(input.logs))?;

    let checksums_path = nodepath::join(input.export_dir, "checksums.txt");
    fs::write(&checksums_path, render_checksums(input.output_files))?;

    Ok(ManifestPaths { manifest_path, log_path, checksums_path })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    fn files() -> Vec<BuildOutputFile> {
        vec![
            BuildOutputFile { name: "App 1.0.0.exe".into(), path: "X\\App 1.0.0.exe".into(), size_bytes: 10, sha256: "aa".repeat(32) },
            BuildOutputFile { name: "App-1.0.0-win.zip".into(), path: "X\\App-1.0.0-win.zip".into(), size_bytes: 5, sha256: "bb".repeat(32) },
        ]
    }

    #[test]
    fn iso_dates_match_js() {
        assert_eq!(iso_date(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso_date(1_764_590_400_123), "2025-12-01T12:00:00.123Z");
    }

    #[test]
    fn manifest_shape_matches_ts() {
        let f = files();
        let input = ManifestInput {
            export_dir: "D:\\p\\release\\App\\1.0.0",
            app_name: "App",
            package_name: "app",
            version: "1.0.0",
            framework: "electron",
            build_command: "npm run build",
            installer_type: vec!["win-portable".into(), "win-nsis".into()],
            output_files: &f,
            logs: &[],
        };
        let m = render_manifest(&input, 0);
        let json = serde_json::to_string_pretty(&m).unwrap();
        let expected = format!(
            r#"{{
  "appName": "App",
  "packageName": "app",
  "version": "1.0.0",
  "framework": "electron",
  "platform": "{}",
  "architecture": "{}",
  "buildDate": "1970-01-01T00:00:00.000Z",
  "buildCommand": "npm run build",
  "installerType": [
    "win-portable",
    "win-nsis"
  ],
  "outputFiles": [
    "App 1.0.0.exe",
    "App-1.0.0-win.zip"
  ],
  "outputDirectory": "D:\\p\\release\\App\\1.0.0",
  "checksums": {{
    "sha256": {{
      "App 1.0.0.exe": "{}",
      "App-1.0.0-win.zip": "{}"
    }}
  }}
}}"#,
            node_platform(),
            node_arch(),
            "aa".repeat(32),
            "bb".repeat(32)
        );
        assert_eq!(json, expected);
        if cfg!(all(windows, target_arch = "x86_64")) {
            assert_eq!((m.platform.as_str(), m.architecture.as_str()), ("win32", "x64"));
        }
    }

    #[test]
    fn empty_lists_render_like_json_stringify() {
        let input = ManifestInput {
            export_dir: "D:\\out",
            app_name: "a",
            package_name: "a",
            version: "1.0.0",
            framework: "vite",
            build_command: "npm run build",
            installer_type: vec![],
            output_files: &[],
            logs: &[],
        };
        let json = serde_json::to_string_pretty(&render_manifest(&input, 0)).unwrap();
        assert!(json.contains("\"installerType\": [],"));
        assert!(json.contains("\"sha256\": {}"));
    }

    #[test]
    fn writes_all_three_files() {
        let t = TempDir::new("manifest");
        let export = t.path_str() + "\\nested\\out";
        let f = files();
        let logs = vec![
            LogLine { ts: 0, stream: LogStream::Sys, text: "$ npm run build".into() },
            LogLine { ts: 1500, stream: LogStream::Err, text: "warn".into() },
        ];
        let input = ManifestInput {
            export_dir: &export,
            app_name: "App",
            package_name: "app",
            version: "1.0.0",
            framework: "vite",
            build_command: "npm run build",
            installer_type: vec!["static-build".into()],
            output_files: &f,
            logs: &logs,
        };
        let paths = write_manifest_files(&input).unwrap();
        assert_eq!(paths.manifest_path, nodepath::join(&export, "build-manifest.json"));
        let log = fs::read_to_string(&paths.log_path).unwrap();
        assert_eq!(log, "[1970-01-01T00:00:00.000Z] [sys] $ npm run build\n[1970-01-01T00:00:01.500Z] [err] warn");
        let sums = fs::read_to_string(&paths.checksums_path).unwrap();
        assert_eq!(sums, format!("{}  App 1.0.0.exe\n{}  App-1.0.0-win.zip", "aa".repeat(32), "bb".repeat(32)));
        let manifest: Value = serde_json::from_str(&fs::read_to_string(&paths.manifest_path).unwrap()).unwrap();
        assert_eq!(manifest["outputDirectory"], export.as_str());
        assert_eq!(manifest["installerType"][0], "static-build");
    }
}
