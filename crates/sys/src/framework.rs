//! Dependency-based framework detection (port of
//! `electron/lib/frameworkSniff.ts`), shared by project import and Build &
//! Setup. Also provides [`PackageJsonLike`], a lenient view of package.json.

use std::path::Path;

use serde::Serialize;
use serde_json::{Map, Value};

use crate::types::Framework;

/// Lenient view of a package.json (`PackageJsonLike`). Missing or
/// wrongly-typed sections become empty instead of failing the whole parse.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PackageJsonLike {
    pub name: Option<String>,
    /// `scripts` (values are normally strings).
    pub scripts: Map<String, Value>,
    pub dependencies: Map<String, Value>,
    pub dev_dependencies: Map<String, Value>,
    /// `engines.node` when it is a string.
    pub engines_node: Option<String>,
    /// `packageManager` (corepack field) when it is a string.
    pub package_manager: Option<String>,
}

fn obj(v: &Value, key: &str) -> Map<String, Value> {
    v.get(key).and_then(Value::as_object).cloned().unwrap_or_default()
}

/// JavaScript truthiness of a JSON value.
pub fn js_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

impl PackageJsonLike {
    /// Build from parsed JSON.
    pub fn from_value(v: &Value) -> Self {
        Self {
            name: v.get("name").and_then(Value::as_str).map(str::to_string),
            scripts: obj(v, "scripts"),
            dependencies: obj(v, "dependencies"),
            dev_dependencies: obj(v, "devDependencies"),
            engines_node: v.get("engines").and_then(|e| e.get("node")).and_then(Value::as_str).map(str::to_string),
            package_manager: v.get("packageManager").and_then(Value::as_str).map(str::to_string),
        }
    }

    /// Read and parse `<dir>/package.json` (`None` when missing or invalid JSON).
    pub fn read(dir: &Path) -> Option<Self> {
        read_package_json(dir).map(|v| Self::from_value(&v))
    }

    /// `{ ...dependencies, ...devDependencies }[name]` is truthy.
    pub fn has_dep(&self, name: &str) -> bool {
        self.dev_dependencies.get(name).or_else(|| self.dependencies.get(name)).is_some_and(js_truthy)
    }

    /// `scripts[name]` is truthy.
    pub fn has_script(&self, name: &str) -> bool {
        self.scripts.get(name).is_some_and(js_truthy)
    }

    /// `scripts[name]` as a string.
    pub fn script(&self, name: &str) -> Option<&str> {
        self.scripts.get(name).and_then(Value::as_str)
    }
}

/// `JSON.parse(fs.readFileSync(path.join(dir, 'package.json'), 'utf-8'))`.
/// Like `JSON.parse`, a UTF-8 BOM makes the file invalid.
pub fn read_package_json(dir: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(dir.join("package.json")).ok()?;
    serde_json::from_str(&text).ok()
}

/// `FrameworkSniffResult`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameworkSniffResult {
    pub framework: Framework,
    /// Display labels, de-duplicated in insertion order (`["Next.js", "React", "Tailwind"]`).
    pub frameworks: Vec<String>,
    pub default_port: u16,
    pub output_dir: String,
}

/// `sniffFramework(pkg)`.
pub fn sniff_framework(pkg: &PackageJsonLike) -> FrameworkSniffResult {
    let dep = |n: &str| pkg.has_dep(n);
    let mut frameworks: Vec<&str> = Vec::new();
    let mut framework = Framework::Unknown;
    let mut default_port: u16 = 3000;
    let mut output_dir = "dist";

    if dep("payload") {
        framework = Framework::Next;
        frameworks.extend(["Next.js", "Payload CMS"]);
        default_port = 3000;
        output_dir = ".next";
    } else if dep("@strapi/strapi") {
        framework = Framework::Node;
        frameworks.push("Strapi");
        default_port = 1337;
        output_dir = "dist";
    } else if dep("next") {
        framework = Framework::Next;
        frameworks.push("Next.js");
        default_port = 3000;
        output_dir = ".next";
    } else if dep("electron") {
        framework = Framework::Electron;
        frameworks.push("Electron");
        default_port = 5173;
        output_dir = "out";
        if dep("react") {
            frameworks.push("React");
        }
        if dep("vite") {
            frameworks.push("Vite");
        }
    } else if dep("vite") {
        framework = Framework::Vite;
        frameworks.push("Vite");
        default_port = 5173;
        output_dir = "dist";
    } else if dep("react-scripts") {
        framework = Framework::React;
        frameworks.push("React (CRA)");
        default_port = 3000;
        output_dir = "build";
    } else if dep("react") {
        framework = Framework::React;
        frameworks.push("React");
    } else if dep("vue") {
        framework = Framework::Vue;
        frameworks.push("Vue.js");
    } else if pkg.has_script("dev") || pkg.has_script("start") {
        framework = Framework::Node;
        frameworks.push("Node");
    }

    if dep("react") && framework != Framework::React {
        frameworks.push("React");
    }
    if dep("vue") && framework != Framework::Vue {
        frameworks.push("Vue.js");
    }
    if dep("tailwindcss") {
        frameworks.push("Tailwind");
        if framework == Framework::Unknown {
            framework = Framework::Tailwind;
        }
    }
    if framework == Framework::Unknown && frameworks.is_empty() {
        frameworks.push("Unknown");
    }

    let mut unique: Vec<String> = Vec::with_capacity(frameworks.len());
    for f in frameworks {
        if !unique.iter().any(|u| u == f) {
            unique.push(f.to_string());
        }
    }
    FrameworkSniffResult { framework, frameworks: unique, default_port, output_dir: output_dir.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sniff(v: Value) -> FrameworkSniffResult {
        sniff_framework(&PackageJsonLike::from_value(&v))
    }

    #[test]
    fn next_and_payload() {
        let r = sniff(json!({ "dependencies": { "next": "15", "react": "19", "tailwindcss": "4" } }));
        assert_eq!(r.framework, Framework::Next);
        assert_eq!(r.frameworks, ["Next.js", "React", "Tailwind"]);
        assert_eq!((r.default_port, r.output_dir.as_str()), (3000, ".next"));
        let r = sniff(json!({ "dependencies": { "payload": "3", "next": "15" } }));
        assert_eq!(r.frameworks, ["Next.js", "Payload CMS"]);
    }

    #[test]
    fn electron_dedupes_react() {
        let r = sniff(json!({ "devDependencies": { "electron": "33", "vite": "6" }, "dependencies": { "react": "19" } }));
        assert_eq!(r.framework, Framework::Electron);
        assert_eq!(r.frameworks, ["Electron", "React", "Vite"]);
        assert_eq!((r.default_port, r.output_dir.as_str()), (5173, "out"));
    }

    #[test]
    fn others() {
        let r = sniff(json!({ "dependencies": { "@strapi/strapi": "5" } }));
        assert_eq!((r.framework, r.default_port), (Framework::Node, 1337));
        let r = sniff(json!({ "dependencies": { "react-scripts": "5", "react": "18" } }));
        assert_eq!(r.framework, Framework::React);
        assert_eq!(r.frameworks, ["React (CRA)"]);
        assert_eq!(r.output_dir, "build");
        let r = sniff(json!({ "dependencies": { "vue": "3", "vite": "5" } }));
        assert_eq!(r.framework, Framework::Vite);
        assert_eq!(r.frameworks, ["Vite", "Vue.js"]);
        let r = sniff(json!({ "dependencies": { "vue": "3" } }));
        assert_eq!((r.framework, r.default_port, r.output_dir.as_str()), (Framework::Vue, 3000, "dist"));
        let r = sniff(json!({ "scripts": { "start": "node index.js" } }));
        assert_eq!(r.framework, Framework::Node);
        assert_eq!(r.frameworks, ["Node"]);
        let r = sniff(json!({ "devDependencies": { "tailwindcss": "4" } }));
        assert_eq!(r.framework, Framework::Tailwind);
        assert_eq!(r.frameworks, ["Tailwind"]);
        let r = sniff(json!({}));
        assert_eq!(r.framework, Framework::Unknown);
        assert_eq!(r.frameworks, ["Unknown"]);
    }

    #[test]
    fn js_truthiness_of_deps() {
        // devDependencies override dependencies, like the TS object spread
        let r = sniff(json!({ "dependencies": { "next": "15" }, "devDependencies": { "next": "" } }));
        assert_eq!(r.framework, Framework::Unknown);
        let r = sniff(json!({ "dependencies": "garbage", "scripts": { "dev": "" } }));
        assert_eq!(r.frameworks, ["Unknown"]);
    }
}
