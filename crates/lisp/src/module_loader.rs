#![forbid(unsafe_code)]
//! Unified ESM, CommonJS, TypeScript, JSON, Eliscript, and Elisp module resolver/loader.
//!
//! Features:
//! - `package.json` `exports` / `main` / `module` / `type` resolution
//! - `node_modules` ancestor walk
//! - Live-binding module namespace records (`PVEC_MODULE_NS`)
//! - Cycle detection returning live partial namespaces
//! - Explicit rejection of native `.node` binary addons (`ERR_DLOPEN_UNSUPPORTED`)

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Classified source module format.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ModuleFormat {
    Esm,
    CommonJs,
    TypeScript,
    Json,
    Eliscript,
    Elisp,
}

/// Live-binding namespace entry (`PVEC_MODULE_NS` backing representation).
#[derive(Clone, Debug)]
pub struct ModuleNamespace {
    pub id: String,
    pub path: PathBuf,
    pub format: ModuleFormat,
    pub exports: HashMap<String, String>,
    pub evaluated: bool,
}

/// Errors emitted during module resolution or loading.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModuleError {
    pub code: &'static str,
    pub message: String,
}

impl ModuleError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for ModuleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for ModuleError {}

/// Unified module loader maintaining live namespace cache and cycle stack.
#[derive(Clone, Debug, Default)]
pub struct ModuleLoader {
    cache: HashMap<PathBuf, ModuleNamespace>,
    in_progress: HashSet<PathBuf>,
}

impl ModuleLoader {
    pub fn new() -> Self {
        Self::default()
    }

    /// Reject native `.node` binary addons explicitly per pure-Rust policy.
    pub fn check_native_addon(specifier: &str) -> Result<(), ModuleError> {
        if specifier.ends_with(".node") {
            return Err(ModuleError::new(
                "ERR_DLOPEN_UNSUPPORTED",
                format!("native .node addon loading is disabled in pure-Rust runtime: {specifier}"),
            ));
        }
        Ok(())
    }

    /// Classify module format by file extension and optional `package.json` `type`.
    pub fn classify_format(path: &Path, pkg_is_esm: bool) -> ModuleFormat {
        match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
            "mjs" => ModuleFormat::Esm,
            "cjs" => ModuleFormat::CommonJs,
            "ts" | "mts" | "cts" => ModuleFormat::TypeScript,
            "json" => ModuleFormat::Json,
            "eli" => ModuleFormat::Eliscript,
            "el" | "elc" => ModuleFormat::Elisp,
            "js" if pkg_is_esm => ModuleFormat::Esm,
            _ => ModuleFormat::CommonJs,
        }
    }

    /// Resolve a module specifier relative to `referrer_dir`.
    pub fn resolve(&self, specifier: &str, referrer_dir: &Path) -> Result<PathBuf, ModuleError> {
        Self::check_native_addon(specifier)?;
        if specifier.starts_with("node:") {
            return Err(ModuleError::new(
                "ERR_BUILTIN_MODULE",
                format!("built-in specifier should be routed to node_compat: {specifier}"),
            ));
        }

        if specifier.starts_with('#') {
            let mut cursor = Some(referrer_dir);
            while let Some(dir) = cursor {
                let pkg_json = dir.join("package.json");
                if pkg_json.is_file() {
                    if let Ok(raw) = fs::read_to_string(&pkg_json) {
                        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
                            if let Some(imports) = val.get("imports") {
                                if let Some(target) = lookup_exports_target(imports, specifier) {
                                    let resolved = dir.join(target.trim_start_matches("./"));
                                    if resolved.is_file() {
                                        return Ok(resolved);
                                    }
                                }
                            }
                        }
                    }
                    break;
                }
                cursor = dir.parent();
            }
            return Err(ModuleError::new(
                "ERR_PACKAGE_IMPORT_NOT_DEFINED",
                format!("cannot resolve subpath import `{specifier}` from `{}`", referrer_dir.display()),
            ));
        }

        if specifier.starts_with("./") || specifier.starts_with("../") || Path::new(specifier).is_absolute() {
            let base = if Path::new(specifier).is_absolute() {
                PathBuf::from(specifier)
            } else {
                referrer_dir.join(specifier)
            };
            return self.resolve_file_or_dir(&base);
        }

        // Bare package specifier: walk ancestor `node_modules/`.
        let (pkg_name, subpath) = split_package_specifier(specifier);
        let mut cursor = Some(referrer_dir);
        while let Some(dir) = cursor {
            let pkg_dir = dir.join("node_modules").join(&pkg_name);
            if pkg_dir.is_dir() {
                return self.resolve_package_dir(&pkg_dir, subpath.as_deref());
            }
            cursor = dir.parent();
        }

        Err(ModuleError::new(
            "ERR_MODULE_NOT_FOUND",
            format!("cannot resolve module `{specifier}` from `{}`", referrer_dir.display()),
        ))
    }

    fn resolve_file_or_dir(&self, base: &Path) -> Result<PathBuf, ModuleError> {
        if base.is_file() {
            return Ok(base.to_path_buf());
        }
        for ext in ["ts", "mts", "js", "mjs", "cjs", "json", "eli", "el"] {
            let cand = base.with_extension(ext);
            if cand.is_file() {
                return Ok(cand);
            }
        }
        if base.is_dir() {
            return self.resolve_package_dir(base, None);
        }
        Err(ModuleError::new(
            "ERR_MODULE_NOT_FOUND",
            format!("cannot find module file `{}`", base.display()),
        ))
    }

    fn resolve_package_dir(&self, pkg_dir: &Path, subpath: Option<&str>) -> Result<PathBuf, ModuleError> {
        let pkg_json = pkg_dir.join("package.json");
        if pkg_json.is_file() {
            if let Ok(raw) = fs::read_to_string(&pkg_json) {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
                    let target_key = match subpath {
                        None => ".".to_string(),
                        Some(sub) => format!("./{sub}"),
                    };
                    if let Some(exports) = val.get("exports") {
                        if let Some(target) = lookup_exports_target(exports, &target_key) {
                            let resolved = pkg_dir.join(target.trim_start_matches("./"));
                            if resolved.is_file() {
                                return Ok(resolved);
                            }
                        }
                    }
                    if subpath.is_none() {
                        for field in ["module", "main"] {
                            if let Some(entry) = val.get(field).and_then(|v| v.as_str()) {
                                let cand = pkg_dir.join(entry);
                                if let Ok(found) = self.resolve_file_or_dir(&cand) {
                                    return Ok(found);
                                }
                            }
                        }
                    }
                }
            }
        }
        if let Some(sub) = subpath {
            return self.resolve_file_or_dir(&pkg_dir.join(sub));
        }
        for idx in ["index.ts", "index.js", "index.mjs", "index.cjs", "index.eli", "index.el"] {
            let cand = pkg_dir.join(idx);
            if cand.is_file() {
                return Ok(cand);
            }
        }
        Err(ModuleError::new(
            "ERR_MODULE_NOT_FOUND",
            format!("no entry point found in package `{}`", pkg_dir.display()),
        ))
    }

    /// Begin loading a module, returning `(namespace, is_cycle)` to support live bindings.
    pub fn load_namespace(
        &mut self,
        path: &Path,
        initial_exports: HashMap<String, String>,
    ) -> Result<(ModuleNamespace, bool), ModuleError> {
        let key = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        if let Some(existing) = self.cache.get(&key) {
            return Ok((existing.clone(), self.in_progress.contains(&key)));
        }
        let pkg_is_esm = detect_pkg_esm(&key);
        let fmt = Self::classify_format(&key, pkg_is_esm);
        let ns = ModuleNamespace {
            id: key.to_string_lossy().into_owned(),
            path: key.clone(),
            format: fmt,
            exports: initial_exports,
            evaluated: false,
        };
        self.in_progress.insert(key.clone());
        self.cache.insert(key.clone(), ns.clone());
        Ok((ns, false))
    }

    /// Update a live-binding export on an already-registered module namespace.
    pub fn update_export(&mut self, path: &Path, name: impl Into<String>, value: impl Into<String>) {
        let key = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        if let Some(ns) = self.cache.get_mut(&key) {
            ns.exports.insert(name.into(), value.into());
        }
    }

    /// Mark a module as completely evaluated (clearing cycle tracking).
    pub fn finish_module(&mut self, path: &Path) {
        let key = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        self.in_progress.remove(&key);
        if let Some(ns) = self.cache.get_mut(&key) {
            ns.evaluated = true;
        }
    }

    /// Fetch a cached module namespace.
    pub fn get(&self, path: &Path) -> Option<&ModuleNamespace> {
        let key = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        self.cache.get(&key)
    }

    pub fn cached_count(&self) -> usize {
        self.cache.len()
    }
}

fn split_package_specifier(spec: &str) -> (String, Option<String>) {
    let mut parts = spec.split('/');
    if spec.starts_with('@') {
        let scope = parts.next().unwrap_or("");
        let name = parts.next().unwrap_or("");
        let rest: Vec<&str> = parts.collect();
        let pkg = format!("{scope}/{name}");
        let sub = if rest.is_empty() {
            None
        } else {
            Some(rest.join("/"))
        };
        (pkg, sub)
    } else {
        let name = parts.next().unwrap_or("").to_string();
        let rest: Vec<&str> = parts.collect();
        let sub = if rest.is_empty() {
            None
        } else {
            Some(rest.join("/"))
        };
        (name, sub)
    }
}

fn lookup_exports_target(exports: &serde_json::Value, key: &str) -> Option<String> {
    match exports {
        serde_json::Value::String(s) if key == "." => Some(s.clone()),
        serde_json::Value::Object(map) => {
            if let Some(entry) = map.get(key) {
                return extract_condition_target(entry);
            }
            if key == "." {
                return extract_condition_target(exports);
            }
            None
        }
        _ => None,
    }
}

fn extract_condition_target(val: &serde_json::Value) -> Option<String> {
    match val {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Object(map) => {
            for cond in ["import", "default", "module", "require", "types"] {
                if let Some(v) = map.get(cond) {
                    if let Some(s) = extract_condition_target(v) {
                        return Some(s);
                    }
                }
            }
            None
        }
        _ => None,
    }
}

fn detect_pkg_esm(path: &Path) -> bool {
    let mut cur = path.parent();
    while let Some(dir) = cur {
        let pkg = dir.join("package.json");
        if pkg.is_file() {
            if let Ok(raw) = fs::read_to_string(&pkg) {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
                    return val.get("type").and_then(|v| v.as_str()) == Some("module");
                }
            }
            return false;
        }
        cur = dir.parent();
    }
    false
}
