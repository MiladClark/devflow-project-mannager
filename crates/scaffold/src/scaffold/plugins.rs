//! Port of `src/shared/scaffoldPlugins.ts` (the server-side half: which
//! add-ons apply to a framework/CMS combination).

use serde_json::Value;

/// `availablePlugins({ framework, cms })`.
pub fn available_plugins(framework: &str, cms: &str) -> &'static [&'static str] {
    if cms == "payload" || cms == "strapi" {
        return &["prettier"];
    }
    match framework {
        "next" => &["prettier", "vitest", "lucide", "zustand", "tanstack-query"],
        "electron" => &["vitest", "react-router", "lucide", "zustand", "tanstack-query"],
        "vite-react" => &["prettier", "vitest", "eslint", "react-router", "lucide", "zustand", "tanstack-query"],
        "vite-vue" => &["prettier", "vitest", "eslint", "pinia", "lucide"],
        _ => &["prettier", "vitest", "eslint"],
    }
}

/// `normalizePlugins(selected, opts)` — keep the selected ids (in order,
/// duplicates included, like `Array.filter`) that apply to this stack.
pub fn normalize_plugins(selected: &[Value], framework: &str, cms: &str) -> Vec<String> {
    let allowed = available_plugins(framework, cms);
    selected
        .iter()
        .filter_map(Value::as_str)
        .filter(|id| allowed.contains(id))
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn availability() {
        assert_eq!(available_plugins("next", "payload"), &["prettier"]);
        assert_eq!(available_plugins("vite-vue", "strapi"), &["prettier"]);
        assert_eq!(available_plugins("vite-vanilla", "none"), &["prettier", "vitest", "eslint"]);
        assert_eq!(available_plugins("electron", "decap")[0], "vitest");
    }

    #[test]
    fn normalizes_selection() {
        let sel = [json!("eslint"), json!("pinia"), json!(3), json!("prettier"), json!("eslint")];
        assert_eq!(normalize_plugins(&sel, "vite-react", "none"), vec!["eslint", "prettier", "eslint"]);
        assert_eq!(normalize_plugins(&sel, "next", "none"), vec!["prettier"]);
        assert_eq!(normalize_plugins(&sel, "vite-vue", "payload"), vec!["prettier"]);
    }
}
