//! Files the scaffolder writes or patches after the `create-*` CLI finished
//! (Tailwind wiring, Decap CMS admin, Prettier/ESLint/Vitest configs,
//! package.json script/packageManager pins). Contents are byte-for-byte the
//! ones `electron/ipc/scaffold.ts` wrote.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use devflow_sys::LogStream;
use regex::Regex;
use serde_json::{Map, Value};

use super::slog;
use crate::text::{json_pretty, last_two_segments};

pub const DECAP_INDEX_HTML: &str = r#"<!doctype html>
<html>
  <head>
    <meta charset="utf-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1.0" />
    <title>Content Manager</title>
  </head>
  <body>
    <script src="https://unpkg.com/decap-cms@^3.0.0/dist/decap-cms.js"></script>
  </body>
</html>
"#;

pub const DECAP_CONFIG_YML: &str = r#"backend:
  name: git-gateway
  branch: main

media_folder: "public/uploads"
public_folder: "/uploads"

collections:
  - name: "posts"
    label: "Posts"
    folder: "content/posts"
    create: true
    slug: "{{slug}}"
    fields:
      - { label: "Title", name: "title", widget: "string" }
      - { label: "Publish Date", name: "date", widget: "datetime" }
      - { label: "Body", name: "body", widget: "markdown" }
"#;

pub const ESLINT_VUE_CONFIG: &str = r#"import js from '@eslint/js'
import pluginVue from 'eslint-plugin-vue'
import tseslint from 'typescript-eslint'
import globals from 'globals'

export default tseslint.config(
  { ignores: ['dist'] },
  js.configs.recommended,
  ...pluginVue.configs['flat/essential'],
  ...tseslint.configs.recommended,
  { languageOptions: { globals: globals.browser } },
)
"#;

pub const ESLINT_REACT_CONFIG: &str = r#"import js from '@eslint/js'
import reactHooks from 'eslint-plugin-react-hooks'
import reactRefresh from 'eslint-plugin-react-refresh'
import tseslint from 'typescript-eslint'
import globals from 'globals'

export default tseslint.config(
  { ignores: ['dist'] },
  js.configs.recommended,
  ...tseslint.configs.recommended,
  {
    files: ['**/*.{ts,tsx,js,jsx}'],
    languageOptions: { globals: globals.browser },
    plugins: { 'react-hooks': reactHooks, 'react-refresh': reactRefresh },
    rules: {
      ...reactHooks.configs.recommended.rules,
      'react-refresh/only-export-components': ['warn', { allowConstantExport: true }],
    },
  },
)
"#;

pub const VITEST_CONFIG: &str = r#"import { defineConfig } from 'vitest/config'

export default defineConfig({
  test: {
    environment: 'jsdom',
    globals: true,
  },
})
"#;

/// `JSON.stringify({ semi: false, singleQuote: true, trailingComma: 'all' }, null, 2)` (no trailing newline).
pub fn prettierrc() -> String {
    json_pretty(&serde_json::json!({ "semi": false, "singleQuote": true, "trailingComma": "all" }))
}

const TAILWIND_IMPORT: &str = "@import \"tailwindcss\"";

/// New CSS text with the Tailwind import prepended, or `None` when it is already there.
pub fn tailwind_css(css: &str) -> Option<String> {
    if css.contains(TAILWIND_IMPORT) {
        return None;
    }
    Some(format!("@import \"tailwindcss\";\n\n{css}"))
}

/// Patched Vite config text (import + `tailwindcss()` plugin), or `None` when
/// `@tailwindcss/vite` is already referenced. For electron-vite configs the
/// plugin goes into the `renderer` section.
pub fn tailwind_vite_config(cfg: &str, electron_renderer: bool) -> Option<String> {
    static RENDERER: OnceLock<Regex> = OnceLock::new();
    static PLUGINS: OnceLock<Regex> = OnceLock::new();
    if cfg.contains("@tailwindcss/vite") {
        return None;
    }
    let cfg = format!("import tailwindcss from '@tailwindcss/vite'\n{cfg}");
    let out = if electron_renderer && cfg.contains("renderer:") {
        let re = RENDERER.get_or_init(|| Regex::new(r"(renderer:\s*\{[\s\S]*?plugins:\s*)\[").expect("static regex"));
        re.replacen(&cfg, 1, "${1}[tailwindcss(), ").into_owned()
    } else {
        let re = PLUGINS.get_or_init(|| Regex::new(r"plugins:\s*\[").expect("static regex"));
        re.replacen(&cfg, 1, "plugins: [tailwindcss(), ").into_owned()
    };
    Some(out)
}

fn read(p: &Path) -> Result<String, String> {
    fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))
}

fn write(p: &Path, contents: &str) -> Result<(), String> {
    fs::write(p, contents).map_err(|e| format!("{}: {e}", p.display()))
}

fn mkdirp(p: &Path) -> Result<(), String> {
    fs::create_dir_all(p).map_err(|e| format!("{}: {e}", p.display()))
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

fn patch_tailwind_import(css_path: &Path) -> Result<(), String> {
    if let Some(next) = tailwind_css(&read(css_path)?) {
        write(css_path, &next)?;
        slog(format!("Added Tailwind import to {}", last_two_segments(css_path)), LogStream::Sys);
    }
    Ok(())
}

fn patch_tailwind_vite_config(cfg_path: &Path, electron_renderer: bool) -> Result<(), String> {
    if let Some(next) = tailwind_vite_config(&read(cfg_path)?, electron_renderer) {
        write(cfg_path, &next)?;
        slog(format!("Patched {} with Tailwind plugin", file_name(cfg_path)), LogStream::Sys);
    }
    Ok(())
}

fn first_existing(dir: &Path, candidates: &[&str]) -> Option<PathBuf> {
    candidates.iter().map(|rel| dir.join(rel)).find(|p| p.exists())
}

/// `addTailwindToVite`.
pub fn add_tailwind_to_vite(project_dir: &Path) -> Result<(), String> {
    if let Some(cfg) = first_existing(project_dir, &["vite.config.ts", "vite.config.js"]) {
        patch_tailwind_vite_config(&cfg, false)?;
    }
    if let Some(css) = first_existing(project_dir, &["src/index.css", "src/style.css", "src/assets/main.css"]) {
        patch_tailwind_import(&css)?;
    }
    Ok(())
}

/// `addTailwindToElectron`.
pub fn add_tailwind_to_electron(project_dir: &Path) -> Result<(), String> {
    if let Some(cfg) =
        first_existing(project_dir, &["electron.vite.config.ts", "electron.vite.config.mjs", "electron.vite.config.js"])
    {
        patch_tailwind_vite_config(&cfg, true)?;
    }
    if let Some(css) = first_existing(
        project_dir,
        &[
            "src/renderer/src/assets/main.css",
            "src/renderer/src/assets/base.css",
            "src/renderer/src/index.css",
            "src/renderer/index.css",
        ],
    ) {
        patch_tailwind_import(&css)?;
    }
    Ok(())
}

/// `addDecapCms` — static admin page committed with the site; works with any framework.
pub fn add_decap_cms(project_dir: &Path, framework: &str) -> Result<(), String> {
    let public_root = if framework == "electron" {
        project_dir.join("src").join("renderer").join("public")
    } else {
        project_dir.join("public")
    };
    mkdirp(&public_root)?;
    let admin_dir = public_root.join("admin");
    mkdirp(&admin_dir)?;
    write(&admin_dir.join("index.html"), DECAP_INDEX_HTML)?;
    write(&admin_dir.join("config.yml"), DECAP_CONFIG_YML)?;
    mkdirp(&project_dir.join("content").join("posts"))?;
    slog(format!("Added Decap CMS admin at /admin (public/admin) for {framework}"), LogStream::Sys);
    Ok(())
}

fn parse_json(text: &str) -> Result<Value, String> {
    serde_json::from_str(text).map_err(|e| e.to_string())
}

/// `pkg.scripts = { ...(pkg.scripts ?? {}), ...scripts }` → `JSON.stringify(pkg, null, 2)`.
pub fn merge_scripts(pkg_text: &str, scripts: &[(&str, &str)]) -> Result<String, String> {
    let mut pkg = parse_json(pkg_text)?;
    let Some(obj) = pkg.as_object_mut() else {
        // JSON.parse gave a non-object (number/string/array…): assigning a
        // property is a no-op (or adds an index-less key on arrays) — keep it as is.
        return Ok(json_pretty(&pkg));
    };
    let mut merged = match obj.get("scripts") {
        Some(Value::Object(m)) => m.clone(),
        _ => Map::new(),
    };
    for (k, v) in scripts {
        merged.insert((*k).to_string(), Value::String((*v).to_string()));
    }
    obj.insert("scripts".into(), Value::Object(merged));
    Ok(json_pretty(&pkg))
}

/// `pkg.packageManager = '<pm>@<version>'` → `JSON.stringify(pkg, null, 2) + '\n'`.
pub fn pin_package_manager(pkg_text: &str, value: &str) -> Result<String, String> {
    let mut pkg = parse_json(pkg_text)?;
    if let Some(obj) = pkg.as_object_mut() {
        obj.insert("packageManager".into(), Value::String(value.to_string()));
    }
    Ok(format!("{}\n", json_pretty(&pkg)))
}

/// `patchPackageScripts` — no-op when there is no package.json.
pub fn patch_package_scripts(project_dir: &Path, scripts: &[(&str, &str)]) -> Result<(), String> {
    let pkg_path = project_dir.join("package.json");
    if !pkg_path.exists() {
        return Ok(());
    }
    let next = merge_scripts(&read(&pkg_path)?, scripts)?;
    write(&pkg_path, &next)
}

/// Pin the chosen package manager in package.json (when there is one).
pub fn patch_package_manager(project_dir: &Path, value: &str) -> Result<(), String> {
    let pkg_path = project_dir.join("package.json");
    if !pkg_path.exists() {
        return Ok(());
    }
    let next = pin_package_manager(&read(&pkg_path)?, value)?;
    write(&pkg_path, &next)
}

pub fn write_prettierrc(project_dir: &Path) -> Result<(), String> {
    write(&project_dir.join(".prettierrc"), &prettierrc())
}

pub fn write_eslint_config(project_dir: &Path, vue: bool) -> Result<(), String> {
    write(&project_dir.join("eslint.config.js"), if vue { ESLINT_VUE_CONFIG } else { ESLINT_REACT_CONFIG })
}

pub fn write_vitest_config(project_dir: &Path) -> Result<(), String> {
    write(&project_dir.join("vitest.config.ts"), VITEST_CONFIG)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("devflow-scaffold-test-{tag}-{}", devflow_core::new_id()));
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn prettierrc_text() {
        assert_eq!(prettierrc(), "{\n  \"semi\": false,\n  \"singleQuote\": true,\n  \"trailingComma\": \"all\"\n}");
    }

    #[test]
    fn tailwind_css_import() {
        assert_eq!(tailwind_css(":root {}\n").unwrap(), "@import \"tailwindcss\";\n\n:root {}\n");
        assert!(tailwind_css("@import \"tailwindcss\";\nbody{}").is_none());
    }

    #[test]
    fn tailwind_vite_patch() {
        let vite = "import { defineConfig } from 'vite'\nimport react from '@vitejs/plugin-react'\n\nexport default defineConfig({\n  plugins: [react()],\n})\n";
        assert_eq!(
            tailwind_vite_config(vite, false).unwrap(),
            "import tailwindcss from '@tailwindcss/vite'\nimport { defineConfig } from 'vite'\nimport react from '@vitejs/plugin-react'\n\nexport default defineConfig({\n  plugins: [tailwindcss(), react()],\n})\n"
        );
        assert!(tailwind_vite_config("import tailwindcss from '@tailwindcss/vite'\n", false).is_none());

        let electron = "export default defineConfig({\n  main: {\n    plugins: [externalizeDepsPlugin()]\n  },\n  renderer: {\n    resolve: { alias: {} },\n    plugins: [react()]\n  }\n})\n";
        let out = tailwind_vite_config(electron, true).unwrap();
        assert!(out.starts_with("import tailwindcss from '@tailwindcss/vite'\n"));
        assert!(out.contains("plugins: [externalizeDepsPlugin()]"));
        assert!(out.contains("    plugins: [tailwindcss(), react()]"));
        // no renderer section → first plugins array
        let out = tailwind_vite_config("x({ plugins:  [a()] , plugins: [b()] })", true).unwrap();
        assert!(out.ends_with("x({ plugins: [tailwindcss(), a()] , plugins: [b()] })"));
    }

    #[test]
    fn package_json_edits() {
        let pkg = "{\n  \"name\": \"app\",\n  \"version\": \"0.0.0\",\n  \"scripts\": {\n    \"dev\": \"vite\"\n  }\n}\n";
        assert_eq!(
            merge_scripts(pkg, &[("test", "vitest"), ("test:ui", "vitest --ui")]).unwrap(),
            "{\n  \"name\": \"app\",\n  \"version\": \"0.0.0\",\n  \"scripts\": {\n    \"dev\": \"vite\",\n    \"test\": \"vitest\",\n    \"test:ui\": \"vitest --ui\"\n  }\n}"
        );
        assert_eq!(
            merge_scripts("{\"name\":\"a\"}", &[("format", "prettier --write .")]).unwrap(),
            "{\n  \"name\": \"a\",\n  \"scripts\": {\n    \"format\": \"prettier --write .\"\n  }\n}"
        );
        assert_eq!(
            pin_package_manager("{\"name\":\"a\",\"packageManager\":\"npm@1\",\"x\":1}", "pnpm@9.1.0").unwrap(),
            "{\n  \"name\": \"a\",\n  \"packageManager\": \"pnpm@9.1.0\",\n  \"x\": 1\n}\n"
        );
        assert!(merge_scripts("{oops", &[]).is_err());
    }

    #[test]
    fn writes_files_on_disk() {
        let dir = temp_dir("files");
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(dir.join("vite.config.ts"), "export default defineConfig({\n  plugins: [vue()],\n})\n").unwrap();
        fs::write(dir.join("src/style.css"), "body {}\n").unwrap();
        fs::write(dir.join("package.json"), "{\"name\":\"x\"}").unwrap();
        add_tailwind_to_vite(&dir).unwrap();
        assert!(fs::read_to_string(dir.join("vite.config.ts")).unwrap().contains("plugins: [tailwindcss(), vue()]"));
        assert_eq!(fs::read_to_string(dir.join("src/style.css")).unwrap(), "@import \"tailwindcss\";\n\nbody {}\n");

        add_decap_cms(&dir, "vite-react").unwrap();
        assert_eq!(fs::read_to_string(dir.join("public/admin/index.html")).unwrap(), DECAP_INDEX_HTML);
        assert_eq!(fs::read_to_string(dir.join("public/admin/config.yml")).unwrap(), DECAP_CONFIG_YML);
        assert!(dir.join("content/posts").is_dir());
        add_decap_cms(&dir, "electron").unwrap();
        assert!(dir.join("src/renderer/public/admin/config.yml").is_file());

        write_prettierrc(&dir).unwrap();
        write_eslint_config(&dir, true).unwrap();
        write_vitest_config(&dir).unwrap();
        patch_package_scripts(&dir, &[("lint", "eslint .")]).unwrap();
        patch_package_manager(&dir, "npm@10.9.0").unwrap();
        assert_eq!(fs::read_to_string(dir.join("eslint.config.js")).unwrap(), ESLINT_VUE_CONFIG);
        assert_eq!(
            fs::read_to_string(dir.join("package.json")).unwrap(),
            "{\n  \"name\": \"x\",\n  \"scripts\": {\n    \"lint\": \"eslint .\"\n  },\n  \"packageManager\": \"npm@10.9.0\"\n}\n"
        );
        // no package.json → no-op
        let empty = temp_dir("nopkg");
        patch_package_scripts(&empty, &[("a", "b")]).unwrap();
        assert!(!empty.join("package.json").exists());
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&empty);
    }
}
