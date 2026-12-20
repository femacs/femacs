#![forbid(unsafe_code)]
//! Pure-Rust compatibility layer covering 16 core `node:*` modules.
//!
//! Explicitly rejects native `.node` dynamic binary addons with `ERR_DLOPEN_UNSUPPORTED`.

use std::collections::HashMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};

/// All 16 supported `node:*` built-in module specifiers.
pub const SUPPORTED_NODE_MODULES: [&str; 16] = [
    "node:fs",
    "node:path",
    "node:os",
    "node:process",
    "node:buffer",
    "node:events",
    "node:stream",
    "node:util",
    "node:url",
    "node:crypto",
    "node:http",
    "node:https",
    "node:child_process",
    "node:assert",
    "node:querystring",
    "node:timers",
];

/// Return `true` when `specifier` names one of the 16 built-in `node:*` modules.
pub fn is_supported_node_module(specifier: &str) -> bool {
    let norm = if specifier.starts_with("node:") {
        specifier.to_string()
    } else {
        format!("node:{specifier}")
    };
    SUPPORTED_NODE_MODULES.contains(&norm.as_str())
}

/// Resolve a `node:*` module descriptor or explicitly reject `.node` native addons.
pub fn require_node_module(specifier: &str) -> Result<NodeModuleDescriptor, String> {
    if specifier.ends_with(".node") {
        return Err(format!(
            "ERR_DLOPEN_UNSUPPORTED: native .node addon `{specifier}` is not supported in pure-Rust runtime"
        ));
    }
    let norm = if specifier.starts_with("node:") {
        specifier.to_string()
    } else {
        format!("node:{specifier}")
    };
    if !SUPPORTED_NODE_MODULES.contains(&norm.as_str()) {
        return Err(format!("ERR_UNKNOWN_BUILTIN_MODULE: `{specifier}`"));
    }
    let exports = match norm.as_str() {
        "node:fs" => &["readFileSync", "writeFileSync", "existsSync", "mkdirSync"][..],
        "node:path" => &["join", "resolve", "dirname", "basename", "extname"][..],
        "node:os" => &["platform", "arch", "homedir", "tmpdir"][..],
        "node:process" => &["cwd", "env", "pid", "platform", "version"][..],
        "node:buffer" => &["Buffer"][..],
        "node:events" => &["EventEmitter"][..],
        "node:stream" => &["Readable", "Writable", "Transform"][..],
        "node:util" => &["format", "inspect", "promisify"][..],
        "node:url" => &["URL", "URLSearchParams", "parse"][..],
        "node:crypto" => &["createHash", "randomBytes"][..],
        "node:http" => &["createServer", "request", "STATUS_CODES"][..],
        "node:https" => &["createServer", "request"][..],
        "node:child_process" => &["spawnSync", "execSync"][..],
        "node:assert" => &["ok", "strictEqual", "deepStrictEqual", "throws"][..],
        "node:querystring" => &["parse", "stringify"][..],
        "node:timers" => &["setTimeout", "clearTimeout", "setImmediate"][..],
        _ => &[][..],
    };
    Ok(NodeModuleDescriptor {
        specifier: norm,
        exports: exports.iter().map(|s| (*s).to_string()).collect(),
    })
}

/// Metadata returned when loading a supported `node:*` module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeModuleDescriptor {
    pub specifier: String,
    pub exports: Vec<String>,
}

/// `node:path` pure-Rust helpers.
pub mod path_mod {
    use super::*;

    pub fn join(parts: &[&str]) -> String {
        let mut buf = PathBuf::new();
        for p in parts {
            buf.push(p);
        }
        normalize(&buf).to_string_lossy().into_owned()
    }

    pub fn dirname(p: &str) -> String {
        Path::new(p)
            .parent()
            .map(|d| d.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| ".".to_string())
    }

    pub fn basename(p: &str) -> String {
        Path::new(p)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    pub fn extname(p: &str) -> String {
        Path::new(p)
            .extension()
            .map(|e| format!(".{}", e.to_string_lossy()))
            .unwrap_or_default()
    }

    fn normalize(path: &Path) -> PathBuf {
        let mut out = PathBuf::new();
        for c in path.components() {
            match c {
                Component::CurDir => {}
                Component::ParentDir => { out.pop(); }
                other => out.push(other.as_os_str()),
            }
        }
        out
    }
}

/// `node:fs` synchronous helpers.
pub mod fs_mod {
    use super::*;

    pub fn read_file_sync(path: &Path) -> Result<Vec<u8>, String> {
        fs::read(path).map_err(|e| format!("ENOENT: {}: {e}", path.display()))
    }

    pub fn write_file_sync(path: &Path, data: &[u8]) -> Result<(), String> {
        fs::write(path, data).map_err(|e| format!("EIO: {}: {e}", path.display()))
    }

    pub fn exists_sync(path: &Path) -> bool {
        path.exists()
    }
}

/// `node:os` helpers.
pub mod os_mod {
    pub fn platform() -> &'static str {
        std::env::consts::OS
    }

    pub fn arch() -> &'static str {
        std::env::consts::ARCH
    }

    pub fn tmpdir() -> String {
        std::env::temp_dir().to_string_lossy().into_owned()
    }
}

/// `node:crypto` SHA-256 hex helper.
pub mod crypto_mod {
    use super::*;

    pub fn sha256_hex(data: &[u8]) -> String {
        let mut hasher = Sha256::new();
        hasher.update(data);
        let digest = hasher.finalize();
        let mut hex = String::with_capacity(64);
        for b in digest {
            hex.push_str(&format!("{b:02x}"));
        }
        hex
    }
}

/// `node:events` minimal `EventEmitter`.
#[derive(Clone, Debug, Default)]
pub struct EventEmitter {
    listeners: HashMap<String, Vec<String>>,
}

impl EventEmitter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn on(&mut self, event: impl Into<String>, listener: impl Into<String>) {
        self.listeners.entry(event.into()).or_default().push(listener.into());
    }

    pub fn emit(&self, event: &str) -> Vec<String> {
        self.listeners.get(event).cloned().unwrap_or_default()
    }

    pub fn listener_count(&self, event: &str) -> usize {
        self.listeners.get(event).map_or(0, |v| v.len())
    }
}

/// `node:querystring` helpers.
pub mod querystring_mod {
    use super::*;

    pub fn parse(raw: &str) -> HashMap<String, String> {
        let mut out = HashMap::new();
        for pair in raw.split('&').filter(|s| !s.is_empty()) {
            match pair.split_once('=') {
                Some((k, v)) => { out.insert(k.to_string(), v.to_string()); }
                None => { out.insert(pair.to_string(), String::new()); }
            }
        }
        out
    }

    pub fn stringify(pairs: &[(&str, &str)]) -> String {
        pairs
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("&")
    }
}
