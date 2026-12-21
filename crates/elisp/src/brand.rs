#![forbid(unsafe_code)]
//! Centralized CLI branding & language detection (`OD-3` finalized as `elisp`).
//!
//! Uses `elisp` as the primary unified polyglot CLI command name while keeping
//! `eliscript` as a compatible alias.

use std::path::Path;

/// Primary unified CLI command name (`OD-3` finalized).
pub const PRIMARY_CLI_NAME: &str = "elisp";
/// Supported compatible CLI alias names.
pub const CLI_ALIASES: &[&str] = &["elisp", "eliscript"];
/// Runtime version inherited from Cargo workspace (frozen).
pub const CLI_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Detected input language for unified multi-language CLI dispatch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputLang {
    Elisp,
    Eliscript,
    JavaScript,
    TypeScript,
}

impl InputLang {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "elisp" | "el" => Some(Self::Elisp),
            "eliscript" | "eli" => Some(Self::Eliscript),
            "js" | "javascript" | "mjs" | "cjs" => Some(Self::JavaScript),
            "ts" | "typescript" | "mts" | "cts" => Some(Self::TypeScript),
            _ => None,
        }
    }

    /// Infer input language from a file extension.
    pub fn from_path(path: &Path) -> Option<Self> {
        match path.extension().and_then(|e| e.to_str())? {
            "el" | "elc" => Some(Self::Elisp),
            "eli" => Some(Self::Eliscript),
            "js" | "mjs" | "cjs" => Some(Self::JavaScript),
            "ts" | "mts" | "cts" => Some(Self::TypeScript),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Elisp => "elisp",
            Self::Eliscript => "eliscript",
            Self::JavaScript => "js",
            Self::TypeScript => "ts",
        }
    }
}
