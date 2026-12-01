//! Wire types for Build & Setup — Rust mirrors of the `Build*` interfaces in
//! `src/shared/types.ts`. camelCase JSON; optional TS fields are omitted when
//! `None`.

use devflow_sys::{Framework, PackageManager};
use serde::{Deserialize, Serialize};

/// `BuildTargetId`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BuildTargetId {
    StaticBuild,
    ZipArchive,
    WinPortable,
    WinNsis,
    WinZip,
}

impl BuildTargetId {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::StaticBuild => "static-build",
            Self::ZipArchive => "zip-archive",
            Self::WinPortable => "win-portable",
            Self::WinNsis => "win-nsis",
            Self::WinZip => "win-zip",
        }
    }
}

/// `BuildHealthStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BuildHealthStatus {
    Ready,
    Warning,
    NeedsAttention,
    Blocked,
}

/// `BuildHealthIssue`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildHealthIssue {
    pub id: String,
    pub status: BuildHealthStatus,
    pub title: String,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix_hint: Option<String>,
}

/// `BuildExclusionCandidate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildExclusionCandidate {
    pub path: String,
    pub reason: String,
    pub approx_bytes: u64,
    pub approx_size: bool,
    pub is_dir: bool,
    pub recommended: bool,
}

/// `BuildDetection['existingBuilderConfig']` (serialized as a string or `null`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ExistingBuilderConfig {
    Yaml,
    Json,
    PackageJson,
}

/// `{ id, reason }` entry of `disabledTargets`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisabledTarget {
    pub id: BuildTargetId,
    pub reason: String,
}

/// `RawBuildDetection` — `BuildDetection` without health/exclusions/targets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawBuildDetection {
    pub project_path: String,
    pub app_name: String,
    pub package_name: String,
    pub version: String,
    pub framework: Framework,
    pub frameworks: Vec<String>,
    pub package_manager: PackageManager,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_version: Option<String>,
    pub build_command: String,
    pub dev_command: String,
    pub output_dir: String,
    pub is_electron: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub electron_version: Option<String>,
    pub has_icon_asset: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_path: Option<String>,
    /// Always serialized (`null` when there is no electron-builder config).
    pub existing_builder_config: Option<ExistingBuilderConfig>,
}

/// `BuildDetection`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildDetection {
    #[serde(flatten)]
    pub raw: RawBuildDetection,
    pub health: Vec<BuildHealthIssue>,
    pub exclusions: Vec<BuildExclusionCandidate>,
    pub supported_targets: Vec<BuildTargetId>,
    pub disabled_targets: Vec<DisabledTarget>,
}

/// `BuildConfig['versionSource']`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VersionSource {
    #[default]
    Package,
    Manual,
    Increment,
}

/// `BuildConfig['incrementType']`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IncrementType {
    Patch,
    Minor,
    Major,
    Prerelease,
}

/// `BuildConfig`. Lenient: missing fields take their defaults (the renderer
/// always sends a complete object; the store keeps the raw JSON).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BuildConfig {
    pub project_path: String,
    /// `Framework` — kept as the raw string; only written to the manifest.
    pub framework: String,
    pub is_electron: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub electron_version: Option<String>,
    pub app_name: String,
    pub package_name: String,
    pub version: String,
    pub version_source: VersionSource,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub increment_type: Option<IncrementType>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub publisher: Option<String>,
    pub build_command: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pre_build_command: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub post_build_command: Option<String>,
    pub package_manager: PackageManager,
    pub output_dir: String,
    pub clean_output_dir: bool,
    pub install_deps_before_build: bool,
    pub run_type_check: bool,
    pub run_lint: bool,
    pub run_tests: bool,
    pub targets: Vec<BuildTargetId>,
    pub excluded_paths: Vec<String>,
    pub export_dir: String,
    pub naming_template: String,
}

/// JS truthiness of an optional string (`undefined`/`''` are falsy).
pub(crate) fn truthy(s: &Option<String>) -> Option<&str> {
    s.as_deref().filter(|v| !v.is_empty())
}

/// `BuildStageId`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BuildStageId {
    Validating,
    Cleaning,
    Installing,
    Checks,
    Building,
    Packaging,
    Installer,
    Compressing,
    Manifest,
    Finalizing,
}

/// `BuildStageStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BuildStageStatus {
    Pending,
    Running,
    Complete,
    Warning,
    Failed,
    Skipped,
}

/// `BuildStageState`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildStageState {
    pub id: BuildStageId,
    pub label: String,
    pub status: BuildStageStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
}

/// `BuildRunState['phase']`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BuildPhase {
    Running,
    Done,
    Error,
    Cancelled,
}

/// `BuildOutputFile`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildOutputFile {
    pub name: String,
    pub path: String,
    pub size_bytes: u64,
    pub sha256: String,
}

/// `BuildRunState`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildRunState {
    pub build_id: String,
    pub project_path: String,
    pub stages: Vec<BuildStageState>,
    pub phase: BuildPhase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<BuildOutputFile>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_path: Option<String>,
}

/// `BuildManifest['checksums']`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildManifestChecksums {
    pub sha256: serde_json::Map<String, serde_json::Value>,
}

/// `BuildManifest` (written as build-manifest.json).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildManifest {
    pub app_name: String,
    pub package_name: String,
    pub version: String,
    pub framework: String,
    pub platform: String,
    pub architecture: String,
    pub build_date: String,
    pub build_command: String,
    pub installer_type: Vec<String>,
    pub output_files: Vec<String>,
    pub output_directory: String,
    pub checksums: BuildManifestChecksums,
}

/// `BuildPreflightIssue`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildPreflightIssue {
    pub id: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
}

/// `BuildPreflightResult`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildPreflightResult {
    pub ok: bool,
    pub errors: Vec<BuildPreflightIssue>,
    pub warnings: Vec<BuildPreflightIssue>,
}

/// `BuildEligibilityStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BuildEligibilityStatus {
    Ready,
    NeedsAttention,
    NotBuildable,
    ConfigMissing,
}

/// `BuildEligibility`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildEligibility {
    pub status: BuildEligibilityStatus,
    pub status_label: String,
    pub framework: Framework,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_manager: Option<PackageManager>,
    pub supported_targets: Vec<BuildTargetId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_build_at: Option<u64>,
}
