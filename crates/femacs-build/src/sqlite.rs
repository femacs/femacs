//! Capture the compatibility-gated SQLite runtime library and license for macOS products.
//!
//! Only `libsqlite3` (whose extension-loading behavior stays behind the SQLite
//! compatibility boundary) and its license/SPDX receipt are staged into the
//! product. Every staged byte is recorded in a receipt that the linker re-verifies.
#![forbid(unsafe_code)]

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

const ADAPTOR: &str = "sqlite3";

fn digest(path: &Path) -> Result<String, String> {
    let mut input = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 65536];
    loop {
        let count = input.read(&mut buffer).map_err(|e| e.to_string())?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn flag(config: &Value, key: &str, reported: &mut Option<bool>) -> Result<(), String> {
    for section in ["macros", "features"] {
        if let Some(value) = config[section].get(key) {
            let enabled = match (value.as_str(), value.as_i64(), value.as_bool()) {
                (Some("1" | "true"), _, _) | (_, Some(1), _) | (_, _, Some(true)) => true,
                (Some("0" | "false" | "undefined" | "absent"), _, _)
                | (_, Some(0), _)
                | (_, _, Some(false)) => false,
                _ => return Err(format!("invalid {key} setting")),
            };
            if reported.is_some_and(|previous| previous != enabled) {
                return Err(format!("conflicting {key} settings"));
            }
            *reported = Some(enabled);
            break;
        }
    }
    Ok(())
}

fn enabled(config: &Value) -> Result<bool, String> {
    let mut value = None;
    flag(config, "HAVE_SQLITE3", &mut value)?;
    Ok(value.unwrap_or(false))
}

fn prefix() -> Result<PathBuf, String> {
    let path = if let Some(value) = std::env::var_os("FEMACS_SQLITE3_PREFIX") {
        PathBuf::from(value)
    } else {
        let output = Command::new("pkg-config")
            .args(["--variable=prefix", ADAPTOR])
            .output()
            .map_err(|e| format!("sqlite support requires pkg-config and {ADAPTOR}: {e}"))?;
        if !output.status.success() || output.stdout.len() > 16384 {
            return Err("pkg-config could not locate sqlite3; install it or set FEMACS_SQLITE3_PREFIX".into());
        }
        let text = std::str::from_utf8(&output.stdout)
            .map_err(|e| e.to_string())?
            .trim();
        if text.is_empty() || text.lines().count() != 1 {
            return Err("invalid sqlite3 prefix".into());
        }
        PathBuf::from(text)
    };
    fs::canonicalize(path).map_err(|e| format!("sqlite3 prefix: {e}"))
}

fn dylibs(prefix: &Path) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    let Ok(entries) = fs::read_dir(prefix.join("lib")) else {
        return candidates;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        if name.ends_with(".dylib") && !path.is_symlink() && name.starts_with("libsqlite3") {
            candidates.push(path);
        }
    }
    candidates.sort_by_key(|path| path.file_name().map(|n| n.len()).unwrap_or(usize::MAX));
    candidates
}

fn inputs() -> Result<(PathBuf, PathBuf), String> {
    let mut prefix = prefix()?;
    let mut candidates = dylibs(&prefix);
    if candidates.is_empty() {
        // The SDK's sqlite3.pc wins whenever PKG_CONFIG_PATH names a prefix without
        // sqlite3 itself, and the SDK ships only a .tbd. Try maintained kegs.
        for candidate in ["/opt/homebrew/opt/sqlite", "/usr/local/opt/sqlite"] {
            let Ok(resolved) = fs::canonicalize(candidate) else {
                continue;
            };
            let found = dylibs(&resolved);
            if !found.is_empty() {
                prefix = resolved;
                candidates = found;
                break;
            }
        }
    }
    let header = fs::canonicalize(prefix.join("include/sqlite3.h"))
        .map_err(|e| format!("sqlite3 header: {e}"))?;
    let library = candidates
        .into_iter()
        .next()
        .ok_or("sqlite3 prefix has no dynamic library")?;
    Ok((header, fs::canonicalize(library).map_err(|e| e.to_string())?))
}

fn license_bytes(prefix: &Path) -> Result<(Vec<u8>, String), String> {
    let entries: Vec<PathBuf> = fs::read_dir(prefix)
        .map_err(|e| e.to_string())?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.is_file())
        .collect();
    let find = |wanted: &[&str]| -> Option<PathBuf> {
        let mut names: Vec<PathBuf> = entries
            .iter()
            .filter(|path| {
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default()
                    .to_ascii_uppercase();
                wanted.iter().any(|p| name.starts_with(p))
            })
            .cloned()
            .collect();
        names.sort();
        names.into_iter().next()
    };
    let name_of = |path: &Path| -> String {
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string()
    };
    if let Some(path) = find(&["LICENSE", "LICENCE", "COPYING"]) {
        return Ok((fs::read(&path).map_err(|e| e.to_string())?, name_of(&path)));
    }
    if let Some(path) = find(&["README"]) {
        let bytes = fs::read(&path).map_err(|e| e.to_string())?;
        let text = String::from_utf8_lossy(&bytes);
        if text.contains("LEGAL ISSUES")
            || text.to_ascii_lowercase().contains("copyright")
            || text.to_ascii_lowercase().contains("all rights reserved")
        {
            return Ok((bytes, name_of(&path)));
        }
    }
    let sbom = prefix.join("sbom.spdx.json");
    if let Ok(bytes) = fs::read(&sbom) {
        if let Ok(value) = serde_json::from_slice::<Value>(&bytes) {
            let package = value
                .get("packages")
                .and_then(|p| p.get(0))
                .cloned()
                .unwrap_or(Value::Null);
            let name = package
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or(ADAPTOR);
            let version = package
                .get("versionInfo")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let license = package
                .get("licenseConcluded")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            return Ok((
                format!(
                    "{name} {version}\n\nSPDX licenseConcluded: {license}\n\
                     Source metadata: {}\nhttps://sqlite.org/copyright.html\n",
                    sbom.display()
                )
                .into_bytes(),
                "sbom.spdx.json".to_string(),
            ));
        }
    }
    Err(format!(
        "sqlite dependency prefix has no license text: {}",
        prefix.display()
    ))
}

fn soname(library: &Path) -> Result<String, String> {
    let output = Command::new("otool")
        .args(["-D"])
        .arg(library)
        .output()
        .map_err(|e| format!("otool -D {}: {e}", library.display()))?;
    let text = String::from_utf8_lossy(&output.stdout);
    let name = text
        .lines()
        .nth(1)
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .and_then(|line| Path::new(line).file_name().and_then(|n| n.to_str()))
        .map(str::to_owned)
        .or_else(|| library.file_name().and_then(|n| n.to_str()).map(str::to_owned))
        .ok_or("invalid sqlite library name")?;
    Ok(name)
}

fn copy_staged(repo: &Path, out: &Path, library: &Path) -> Result<(String, String), String> {
    if !out.is_dir() {
        crate::tooling::guard_scratch(repo, out)?;
        fs::create_dir(out).map_err(|e| e.to_string())?;
    }
    let base = soname(library)?;
    if !Path::new(&base)
        .components()
        .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err("unsafe sqlite library name".into());
    }
    let destination = out.join(&base);
    fs::copy(library, &destination).map_err(|e| e.to_string())?;
    let status = Command::new("install_name_tool")
        .args([
            "-id".to_owned(),
            format!("@rpath/{base}"),
            destination.display().to_string(),
        ])
        .status()
        .map_err(|e| e.to_string())?;
    if !status.success() {
        return Err("install_name_tool could not rewrite sqlite library".into());
    }
    let signed = Command::new("codesign")
        .args(["--force", "--sign", "-"])
        .arg(&destination)
        .status()
        .map_err(|e| e.to_string())?;
    if !signed.success() {
        return Err("codesign could not sign staged sqlite library".into());
    }
    let verified = Command::new("codesign")
        .arg("--verify")
        .arg(&destination)
        .status()
        .map_err(|e| e.to_string())?;
    if !verified.success() {
        return Err("staged sqlite library signature does not verify".into());
    }
    let staged = digest(&destination)?;
    Ok((base, staged))
}

fn stage(repo: &Path, out: &Path) -> Result<Value, String> {
    let (header, library) = inputs()?;
    let prefix = library
        .parent()
        .and_then(|lib| lib.parent())
        .ok_or("sqlite library has no prefix")?;
    let (license_bytes, license_source) = license_bytes(prefix)?;
    let (base, staged_sha) = copy_staged(repo, out, &library)?;
    let license_name = format!("{ADAPTOR}.txt");
    let staged_license = out.join(&license_name);
    fs::write(&staged_license, &license_bytes).map_err(|e| e.to_string())?;
    Ok(json!({
        "adaptor": ADAPTOR,
        "header_sha256": digest(&header)?,
        "source_sha256": digest(&library)?,
        "destination": base,
        "staged_sha256": staged_sha,
        "license": {
            "source": license_source,
            "source_sha256": format!("{:x}", Sha256::digest(&license_bytes)),
            "destination": license_name,
            "staged_sha256": digest(&staged_license)?
        }
    }))
}

pub(crate) fn bind_configuration(config: &mut Value) -> Result<(), String> {
    if !enabled(config)? {
        return Ok(());
    }
    let macros = config["macros"]
        .as_object_mut()
        .ok_or("invalid sqlite macro configuration")?;
    let (header, library) = inputs()?;
    macros.insert(
        "FEMACS_SQLITE3_HEADER_SHA256".into(),
        Value::String(serde_json::to_string(&digest(&header)?).map_err(|e| e.to_string())?),
    );
    macros.insert(
        "FEMACS_SQLITE3_LIBRARY_SHA256".into(),
        Value::String(serde_json::to_string(&digest(&library)?).map_err(|e| e.to_string())?),
    );
    Ok(())
}

pub(crate) fn adapt_host_macos_config(config: &mut Value) {
    if !cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        return;
    }
    for section in ["features", "macros"] {
        if let Some(obj) = config.get_mut(section).and_then(Value::as_object_mut) {
            if let Some(val) = obj.get_mut("EMACS_CONFIGURATION") {
                if let Some(s) = val.as_str() {
                    if s.contains("aarch64-apple-darwin") {
                        *val = Value::String(s.replace("aarch64-apple-darwin", "x86_64-apple-darwin"));
                    }
                }
            }
        }
    }
}

pub(crate) fn prepare(
    repo: &Path,
    root: &Path,
    selected: &Path,
    destination: &Path,
) -> Result<(), String> {
    let mut config: Value =
        serde_json::from_slice(&fs::read(selected).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    adapt_host_macos_config(&mut config);
    if !enabled(&config)? {
        return crate::tooling::write_json(destination, &config);
    }
    crate::standalone::check_host()?;
    if root.join("sqlite").exists() {
        return Err("sqlite staging exists; use the original bound build".into());
    }
    let runtime = root.join("sqlite/runtime-native");
    let licenses = root.join("sqlite/licenses");
    fs::create_dir_all(&runtime).map_err(|e| e.to_string())?;
    fs::create_dir_all(&licenses).map_err(|e| e.to_string())?;

    let staged = stage(repo, &root.join("sqlite-staging"))?;
    let destination_name = staged["destination"]
        .as_str()
        .ok_or("missing sqlite destination")?;
    fs::copy(
        root.join("sqlite-staging").join(destination_name),
        runtime.join(destination_name),
    )
    .map_err(|e| e.to_string())?;
    let license_name = staged["license"]["destination"]
        .as_str()
        .ok_or("missing sqlite license")?;
    fs::copy(
        root.join("sqlite-staging").join(license_name),
        licenses.join(license_name),
    )
    .map_err(|e| e.to_string())?;

    let rows = vec![json!({
        "adaptor": ADAPTOR,
        "source_sha256": staged["source_sha256"],
        "destination": destination_name,
        "staged_sha256": digest(&runtime.join(destination_name))?,
        "license": {
            "destination": license_name,
            "staged_sha256": digest(&licenses.join(license_name))?
        }
    })];
    crate::tooling::write_json(
        &root.join("sqlite/build-receipt.json"),
        &json!({
            "schema": 1,
            "libraries": rows,
            "scope": "captured sqlite compatibility runtime library and license; functional acceptance separate"
        }),
    )?;
    copy_product_runtime(
        root,
        &root.join("port/runtime-sqlite"),
        &root.join("port/licenses/sqlite"),
    )?;
    crate::tooling::write_json(destination, &config)
}

pub(crate) fn copy_product_runtime(
    root: &Path,
    libraries: &Path,
    licenses: &Path,
) -> Result<(), String> {
    let source = root.join("sqlite/runtime-native");
    if !source.is_dir() {
        return Ok(());
    }
    crate::macos::copy_tree(&source, libraries)?;
    crate::macos::copy_tree(&root.join("sqlite/licenses"), licenses)
}

pub(crate) fn link_flags(repo: &Path) -> Result<Vec<String>, String> {
    let Some(selected) = crate::android::config_source(None)? else {
        return Ok(Vec::new());
    };
    let config: Value =
        serde_json::from_slice(&fs::read(selected).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    if !enabled(&config)? {
        return Ok(Vec::new());
    }
    let root = std::env::var_os("FEMACS_BUILD_ROOT")
        .map(PathBuf::from)
        .ok_or("sqlite support requires the selected build root")?;
    crate::tooling::guard_scratch(repo, &root)?;
    let receipt: Value = serde_json::from_slice(
        &fs::read(root.join("sqlite/build-receipt.json")).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let mut args = Vec::new();
    for row in receipt["libraries"]
        .as_array()
        .ok_or("missing sqlite receipt libraries")?
    {
        let name = row["destination"]
            .as_str()
            .ok_or("missing sqlite destination")?;
        if !Path::new(name)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
            || Path::new(name).components().count() != 1
        {
            return Err("unsafe sqlite destination".into());
        }
        let path = root.join("sqlite/runtime-native").join(name);
        if digest(&path)?
            != row["staged_sha256"]
                .as_str()
                .ok_or("missing sqlite staged identity")?
        {
            return Err("staged sqlite library changed before link".into());
        }
        args.push(path.display().to_string());
    }
    args.push("-Wl,-rpath,@executable_path/../runtime-sqlite".into());
    args.push("-Wl,-rpath,@executable_path/../Frameworks/runtime-sqlite".into());
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqlite_enables_the_bundle() {
        let config = json!({"features": {"HAVE_SQLITE3": "1"}});
        assert!(enabled(&config).unwrap());
        let disabled = json!({"features": {"HAVE_SQLITE3": "undefined"}});
        assert!(!enabled(&disabled).unwrap());
    }

    #[test]
    fn host_macos_config_rewrites_configuration_for_host_arch() {
        let mut cfg = json!({
            "features": {
                "EMACS_CONFIGURATION": "\"aarch64-apple-darwin25.6.0\""
            }
        });
        adapt_host_macos_config(&mut cfg);
        let actual = cfg["features"]["EMACS_CONFIGURATION"].as_str().unwrap();
        if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
            assert_eq!(actual, "\"x86_64-apple-darwin25.6.0\"");
        } else {
            assert_eq!(actual, "\"aarch64-apple-darwin25.6.0\"");
        }
    }
}
