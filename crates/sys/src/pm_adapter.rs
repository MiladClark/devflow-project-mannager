//! Package-manager command builders (port of
//! `electron/lib/packageManagerAdapter.ts`). Every function returns a
//! [`PackageManagerCommand`] (`executable` + `args`); [`render_command`] turns
//! one into a display/shell string.

use serde::Serialize;
use serde_json::Value;

use crate::tooldefs::is_safe_version_token;
use crate::types::PackageManager;

/// `{ executable, args }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PackageManagerCommand {
    pub executable: String,
    pub args: Vec<String>,
}

impl PackageManagerCommand {
    pub fn new<S: Into<String>>(executable: impl Into<String>, args: impl IntoIterator<Item = S>) -> Self {
        Self { executable: executable.into(), args: args.into_iter().map(Into::into).collect() }
    }

    /// `args` as `&str`s (handy for `devflow_core::proc::run`).
    pub fn arg_refs(&self) -> Vec<&str> {
        self.args.iter().map(String::as_str).collect()
    }

    /// Same as [`render_command`].
    pub fn render(&self) -> String {
        render_command(self)
    }
}

/// `PackageManagerMeta`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PackageManagerMeta {
    pub id: PackageManager,
    pub name: &'static str,
    pub description: &'static str,
    /// Apps & Tools id to install it (None for npm, which ships with Node).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_id: Option<&'static str>,
}

/// `PACKAGE_MANAGERS`, in UI order.
pub static PACKAGE_MANAGERS: &[PackageManagerMeta] = &[
    PackageManagerMeta {
        id: PackageManager::Npm,
        name: "npm",
        description: "Included with Node.js; widest compatibility.",
        tool_id: None,
    },
    PackageManagerMeta {
        id: PackageManager::Pnpm,
        name: "pnpm",
        description: "Fast and disk-efficient.",
        tool_id: Some("pnpm"),
    },
    PackageManagerMeta {
        id: PackageManager::Yarn,
        name: "Yarn",
        description: "Popular in existing workspaces.",
        tool_id: Some("yarn"),
    },
    PackageManagerMeta {
        id: PackageManager::Bun,
        name: "Bun",
        description: "Fast runtime and package manager.",
        tool_id: Some("bun"),
    },
];

/// `isPackageManager(value)` — true for the JSON strings `"npm" | "pnpm" | "yarn" | "bun"`.
pub fn is_package_manager(value: &Value) -> bool {
    value.as_str().and_then(PackageManager::parse).is_some()
}

/// `normalizeScaffoldVersion` — accept a single npm dist-tag or version token
/// (never a package name, URL, range or shell fragment). `null`/`""` →
/// `Some("latest")`; invalid → `None`.
pub fn normalize_scaffold_version(value: &Value) -> Option<String> {
    match value {
        Value::Null => Some("latest".into()),
        Value::String(s) if s.is_empty() => Some("latest".into()),
        Value::String(s) => {
            let trimmed = s.trim();
            is_safe_version_token(trimmed).then(|| trimmed.to_string())
        }
        _ => None,
    }
}

/// `packageManagerMeta(pm)`.
pub fn package_manager_meta(pm: PackageManager) -> &'static PackageManagerMeta {
    PACKAGE_MANAGERS.iter().find(|m| m.id == pm).unwrap_or(&PACKAGE_MANAGERS[0])
}

/// `packageManagerExecutable(pm)` — the executable name (`"npm"`, `"pnpm"`, …).
pub fn package_manager_executable(pm: PackageManager) -> &'static str {
    pm.as_str()
}

/// `<pm> install`.
pub fn install_dependencies_command(pm: PackageManager) -> PackageManagerCommand {
    PackageManagerCommand::new(package_manager_executable(pm), ["install"])
}

/// `npm install [--save-dev] …` / `pnpm add [--save-dev] …` /
/// `yarn add [--dev] …` / `bun add [--dev] …`.
pub fn add_packages_command(pm: PackageManager, packages: &[&str], dev: bool) -> PackageManagerCommand {
    let (verb, dev_flag) = match pm {
        PackageManager::Npm => ("install", "--save-dev"),
        PackageManager::Pnpm => ("add", "--save-dev"),
        PackageManager::Yarn => ("add", "--dev"),
        PackageManager::Bun => ("add", "--dev"),
    };
    let mut args = vec![verb.to_string()];
    if dev {
        args.push(dev_flag.to_string());
    }
    args.extend(packages.iter().map(|s| s.to_string()));
    PackageManagerCommand { executable: pm.as_str().to_string(), args }
}

/// `yarn <script>` or `<pm> run <script>`.
pub fn run_script_command(pm: PackageManager, script: &str) -> PackageManagerCommand {
    match pm {
        PackageManager::Yarn => PackageManagerCommand::new("yarn", [script]),
        _ => PackageManagerCommand::new(package_manager_executable(pm), ["run", script]),
    }
}

/// Execute a `create-*` package once: `npx --yes name@ver …`,
/// `pnpm dlx name@ver …`, `bunx name@ver …`, or `yarn create <short>@ver …`
/// (Yarn strips the `create-` prefix so Classic and modern Yarn both work).
pub fn create_package_command(
    pm: PackageManager,
    creator_name: &str,
    creator_version: &str,
    args: &[String],
) -> PackageManagerCommand {
    let versioned = format!("{creator_name}@{creator_version}");
    let (exe, mut head): (&str, Vec<String>) = match pm {
        PackageManager::Npm => ("npx", vec!["--yes".into(), versioned]),
        PackageManager::Pnpm => ("pnpm", vec!["dlx".into(), versioned]),
        PackageManager::Bun => ("bunx", vec![versioned]),
        PackageManager::Yarn => {
            let yarn_name = creator_name.strip_prefix("create-").unwrap_or(creator_name);
            ("yarn", vec!["create".into(), format!("{yarn_name}@{creator_version}")])
        }
    };
    head.extend(args.iter().cloned());
    PackageManagerCommand { executable: exe.to_string(), args: head }
}

/// `create-next-app` (`creator_version` defaults to `"latest"` in TS — pass it explicitly).
pub fn next_scaffold_command(pm: PackageManager, name: &str, flags: &[&str], creator_version: &str) -> PackageManagerCommand {
    let mut args = vec![name.to_string()];
    args.extend(flags.iter().map(|s| s.to_string()));
    args.push(format!("--use-{pm}"));
    args.push("--yes".into());
    create_package_command(pm, "create-next-app", creator_version, &args)
}

/// `create-vite <name> --template <template> --no-interactive`.
pub fn vite_scaffold_command(pm: PackageManager, name: &str, template: &str, creator_version: &str) -> PackageManagerCommand {
    let args = [name, "--template", template, "--no-interactive"].map(String::from);
    create_package_command(pm, "create-vite", creator_version, &args)
}

/// `create-payload-app -n <name> -t blank --db sqlite …`.
pub fn payload_scaffold_command(pm: PackageManager, name: &str, creator_version: &str) -> PackageManagerCommand {
    let args = vec![
        "-n".to_string(),
        name.to_string(),
        "-t".into(),
        "blank".into(),
        "--db".into(),
        "sqlite".into(),
        "--db-connection-string".into(),
        format!("file:./{name}.db"),
        "--no-agent".into(),
        format!("--use-{pm}"),
        "-y".into(),
    ];
    create_package_command(pm, "create-payload-app", creator_version, &args)
}

/// `create-strapi-app <name> --quickstart --no-run --skip-cloud --use-<pm> --typescript|--javascript`.
pub fn strapi_scaffold_command(
    pm: PackageManager,
    name: &str,
    typescript: bool,
    creator_version: &str,
) -> PackageManagerCommand {
    let args = vec![
        name.to_string(),
        "--quickstart".into(),
        "--no-run".into(),
        "--skip-cloud".into(),
        format!("--use-{pm}"),
        if typescript { "--typescript" } else { "--javascript" }.into(),
    ];
    create_package_command(pm, "create-strapi-app", creator_version, &args)
}

/// `<pm> create @quick-start/electron@ver <name> [--] --template <t> --skip`
/// (npm needs the `--` separator).
pub fn electron_scaffold_command(
    pm: PackageManager,
    name: &str,
    template: &str,
    creator_version: &str,
) -> PackageManagerCommand {
    let creator = format!("@quick-start/electron@{creator_version}");
    let mut args = vec!["create".to_string(), creator, name.to_string()];
    if pm == PackageManager::Npm {
        args.push("--".into());
    }
    args.extend(["--template".to_string(), template.to_string(), "--skip".to_string()]);
    PackageManagerCommand { executable: package_manager_executable(pm).to_string(), args }
}

/// `npm outdated --json` / `pnpm outdated --format json` / `yarn outdated --json`
/// (Yarn Classic only — `None` for Yarn ≥ 2) / `bun outdated`.
pub fn outdated_command(pm: PackageManager, yarn_major: Option<u32>) -> Option<PackageManagerCommand> {
    Some(match pm {
        PackageManager::Npm => PackageManagerCommand::new("npm", ["outdated", "--json"]),
        PackageManager::Pnpm => PackageManagerCommand::new("pnpm", ["outdated", "--format", "json"]),
        PackageManager::Yarn => {
            if yarn_major.is_some_and(|m| m >= 2) {
                return None;
            }
            PackageManagerCommand::new("yarn", ["outdated", "--json"])
        }
        PackageManager::Bun => PackageManagerCommand::new("bun", ["outdated"]),
    })
}

/// `<pm> audit --json` (`yarn npm audit --json` for Yarn ≥ 2).
pub fn audit_command(pm: PackageManager, yarn_major: Option<u32>) -> PackageManagerCommand {
    if pm == PackageManager::Yarn && yarn_major.is_some_and(|m| m >= 2) {
        return PackageManagerCommand::new("yarn", ["npm", "audit", "--json"]);
    }
    PackageManagerCommand::new(package_manager_executable(pm), ["audit", "--json"])
}

/// Update all dependencies within their wanted semver ranges (`<pm> update` / `yarn upgrade` / `yarn up`).
pub fn update_all_command(pm: PackageManager, yarn_major: Option<u32>) -> PackageManagerCommand {
    match pm {
        PackageManager::Npm => PackageManagerCommand::new("npm", ["update"]),
        PackageManager::Pnpm => PackageManagerCommand::new("pnpm", ["update"]),
        PackageManager::Yarn => {
            if yarn_major.is_some_and(|m| m >= 2) {
                PackageManagerCommand::new("yarn", ["up"])
            } else {
                PackageManagerCommand::new("yarn", ["upgrade"])
            }
        }
        PackageManager::Bun => PackageManagerCommand::new("bun", ["update"]),
    }
}

/// Update specific packages either within wanted ranges or to explicit specs (`pkg@latest` / `pkg@1.2.3`).
pub fn update_packages_command(
    pm: PackageManager,
    specs: &[String],
    dev: bool,
    force_add: bool,
    yarn_major: Option<u32>,
) -> PackageManagerCommand {
    if force_add {
        let refs: Vec<&str> = specs.iter().map(String::as_str).collect();
        return add_packages_command(pm, &refs, dev);
    }
    let mut cmd = update_all_command(pm, yarn_major);
    cmd.args.extend(specs.iter().cloned());
    cmd
}

/// Auto-fix audit vulnerabilities where supported (`npm audit fix [--force]`, `pnpm audit --fix`).
pub fn audit_fix_command(pm: PackageManager, force: bool) -> Option<PackageManagerCommand> {
    match pm {
        PackageManager::Npm => {
            let mut args = vec!["audit".to_string(), "fix".to_string()];
            if force {
                args.push("--force".to_string());
            }
            Some(PackageManagerCommand { executable: "npm".into(), args })
        }
        PackageManager::Pnpm => Some(PackageManagerCommand::new("pnpm", ["audit", "--fix"])),
        PackageManager::Yarn | PackageManager::Bun => None,
    }
}

/// `quoteArg` — leave `^[A-Za-z0-9_@%+=:,./\\*-]+$` tokens bare, otherwise
/// wrap in double quotes with `"` escaped as `\"`.
pub fn quote_arg(arg: &str) -> String {
    let plain = !arg.is_empty()
        && arg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_@%+=:,./\\*-".contains(c));
    if plain {
        arg.to_string()
    } else {
        format!("\"{}\"", arg.replace('"', "\\\""))
    }
}

/// `renderCommand` — `executable args…`, each piece through [`quote_arg`].
pub fn render_command(spec: &PackageManagerCommand) -> String {
    std::iter::once(&spec.executable).chain(spec.args.iter()).map(|a| quote_arg(a)).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use PackageManager::*;

    fn r(c: PackageManagerCommand) -> String {
        render_command(&c)
    }

    #[test]
    fn guards_and_meta() {
        assert!(is_package_manager(&json!("bun")));
        assert!(!is_package_manager(&json!("deno")));
        assert!(!is_package_manager(&json!(1)));
        assert_eq!(package_manager_meta(Yarn).name, "Yarn");
        assert_eq!(package_manager_meta(Npm).tool_id, None);
        assert_eq!(normalize_scaffold_version(&Value::Null).as_deref(), Some("latest"));
        assert_eq!(normalize_scaffold_version(&json!("")).as_deref(), Some("latest"));
        assert_eq!(normalize_scaffold_version(&json!(" 15.1.0 ")).as_deref(), Some("15.1.0"));
        assert_eq!(normalize_scaffold_version(&json!("canary")).as_deref(), Some("canary"));
        assert_eq!(normalize_scaffold_version(&json!("^1.0")), None);
        assert_eq!(normalize_scaffold_version(&json!("   ")), None);
        assert_eq!(normalize_scaffold_version(&json!(3)), None);
    }

    #[test]
    fn basic_commands() {
        assert_eq!(r(install_dependencies_command(Pnpm)), "pnpm install");
        assert_eq!(r(run_script_command(Npm, "dev")), "npm run dev");
        assert_eq!(r(run_script_command(Yarn, "dev")), "yarn dev");
        assert_eq!(r(run_script_command(Bun, "build")), "bun run build");
        assert_eq!(r(add_packages_command(Npm, &["a", "b"], true)), "npm install --save-dev a b");
        assert_eq!(r(add_packages_command(Pnpm, &["a"], false)), "pnpm add a");
        assert_eq!(r(add_packages_command(Yarn, &["a"], true)), "yarn add --dev a");
        assert_eq!(r(add_packages_command(Bun, &["a"], true)), "bun add --dev a");
    }

    #[test]
    fn scaffold_commands() {
        assert_eq!(
            r(next_scaffold_command(Npm, "app", &["--ts"], "latest")),
            "npx --yes create-next-app@latest app --ts --use-npm --yes"
        );
        assert_eq!(
            r(next_scaffold_command(Yarn, "app", &[], "15.0.0")),
            "yarn create next-app@15.0.0 app --use-yarn --yes"
        );
        assert_eq!(
            r(vite_scaffold_command(Pnpm, "app", "react-ts", "latest")),
            "pnpm dlx create-vite@latest app --template react-ts --no-interactive"
        );
        assert_eq!(
            r(vite_scaffold_command(Bun, "app", "vue", "latest")),
            "bunx create-vite@latest app --template vue --no-interactive"
        );
        assert_eq!(
            r(payload_scaffold_command(Npm, "site", "latest")),
            "npx --yes create-payload-app@latest -n site -t blank --db sqlite --db-connection-string file:./site.db --no-agent --use-npm -y"
        );
        assert_eq!(
            r(strapi_scaffold_command(Pnpm, "cms", false, "latest")),
            "pnpm dlx create-strapi-app@latest cms --quickstart --no-run --skip-cloud --use-pnpm --javascript"
        );
        assert_eq!(
            r(electron_scaffold_command(Npm, "desk", "react-ts", "latest")),
            "npm create @quick-start/electron@latest desk -- --template react-ts --skip"
        );
        assert_eq!(
            r(electron_scaffold_command(Pnpm, "desk", "vue", "latest")),
            "pnpm create @quick-start/electron@latest desk --template vue --skip"
        );
    }

    #[test]
    fn outdated_and_audit() {
        assert_eq!(r(outdated_command(Npm, None).unwrap()), "npm outdated --json");
        assert_eq!(r(outdated_command(Pnpm, None).unwrap()), "pnpm outdated --format json");
        assert_eq!(r(outdated_command(Yarn, Some(1)).unwrap()), "yarn outdated --json");
        assert!(outdated_command(Yarn, Some(4)).is_none());
        assert_eq!(r(outdated_command(Bun, None).unwrap()), "bun outdated");
        assert_eq!(r(audit_command(Yarn, Some(3))), "yarn npm audit --json");
        assert_eq!(r(audit_command(Yarn, None)), "yarn audit --json");
        assert_eq!(r(audit_command(Bun, None)), "bun audit --json");
    }

    #[test]
    fn quoting() {
        assert_eq!(quote_arg("a-b_c@1.2/x\\y:z,=+%*"), "a-b_c@1.2/x\\y:z,=+%*");
        assert_eq!(quote_arg("my app"), "\"my app\"");
        assert_eq!(quote_arg(""), "\"\"");
        assert_eq!(quote_arg("say \"hi\""), "\"say \\\"hi\\\"\"");
        assert_eq!(quote_arg("é"), "\"é\"");
    }
}
