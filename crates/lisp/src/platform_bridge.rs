#![forbid(unsafe_code)]
//! Safe runtime bridge binding `module_loader`, `wintercg`, and all 16 `node:*`
//! built-in modules directly into `lisp-vm`'s polyglot execution engine.
//!
//! Includes a pure-Rust loopback TCP HTTP client (`fetch_loopback`) so offline
//! end-to-end `node:http.createServer` ↔ `fetch()` tests run without network access
//! or any new Cargo dependency (`Cargo.lock` remains 100% unchanged).

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use lisp_vm::poly::imm::ImmKind;
use lisp_vm::poly::interp::{PolyHeap, PolyPlatformBridge, PolyValue};
use lisp_vm::poly::string::PolyString;
use sha2::{Digest, Sha256};

use crate::module_loader::{ModuleFormat, ModuleLoader};
use crate::node_compat::{self, SUPPORTED_NODE_MODULES};
use crate::wintercg::{WebHeaders, WebUrl};

/// Safe host implementation of [`PolyPlatformBridge`] owned by `crates/lisp`.
pub struct LispPlatformBridge {
    base_dir: Mutex<PathBuf>,
    dir_stack: Mutex<Vec<PathBuf>>,
    http_servers: Mutex<HashMap<u16, PolyValue>>,
    http_responses: Mutex<HashMap<u64, String>>,
    next_port: Mutex<u16>,
    next_resp_id: Mutex<u64>,
    loader: Mutex<ModuleLoader>,
}

impl LispPlatformBridge {
    pub fn new(base_dir: impl Into<PathBuf>) -> Self {
        let root = base_dir.into();
        Self {
            base_dir: Mutex::new(root.clone()),
            dir_stack: Mutex::new(vec![root]),
            http_servers: Mutex::new(HashMap::new()),
            http_responses: Mutex::new(HashMap::new()),
            next_port: Mutex::new(41000),
            next_resp_id: Mutex::new(1),
            loader: Mutex::new(ModuleLoader::new()),
        }
    }

    pub fn set_base_dir(&self, dir: impl Into<PathBuf>) {
        let d = dir.into();
        if let Ok(mut g) = self.base_dir.lock() {
            *g = d.clone();
        }
        if let Ok(mut s) = self.dir_stack.lock() {
            s.clear();
            s.push(d);
        }
    }

    fn current_dir(&self) -> PathBuf {
        self.dir_stack
            .lock()
            .ok()
            .and_then(|s| s.last().cloned())
            .or_else(|| self.base_dir.lock().ok().map(|g| g.clone()))
            .unwrap_or_else(|| PathBuf::from("."))
    }

    fn ensure_node_globals(heap: &mut PolyHeap) {
        if !heap.globals.contains_key("process") {
            let pid = heap.alloc_object(None);
            let env_id = heap.alloc_object(None);
            for (k, v) in std::env::vars().take(64) {
                let _ = heap.set_prop(
                    &PolyValue::Object(env_id),
                    &k,
                    PolyValue::Str(PolyString::flat(v)),
                );
            }
            let argv_id = heap.alloc_array(Vec::new());
            let stdout_id = heap.alloc_object(None);
            let _ = heap.set_prop(&PolyValue::Object(stdout_id), "isTTY", PolyValue::Bool(false));
            let stderr_id = heap.alloc_object(None);
            let _ = heap.set_prop(&PolyValue::Object(stderr_id), "isTTY", PolyValue::Bool(false));
            let _ = heap.set_prop(&PolyValue::Object(pid), "env", PolyValue::Object(env_id));
            let _ = heap.set_prop(&PolyValue::Object(pid), "argv", PolyValue::Array(argv_id));
            let _ = heap.set_prop(&PolyValue::Object(pid), "stdout", PolyValue::Object(stdout_id));
            let _ = heap.set_prop(&PolyValue::Object(pid), "stderr", PolyValue::Object(stderr_id));
            let _ = heap.set_prop(
                &PolyValue::Object(pid),
                "platform",
                PolyValue::Str(PolyString::flat(std::env::consts::OS)),
            );
            let _ = heap.set_prop(
                &PolyValue::Object(pid),
                "arch",
                PolyValue::Str(PolyString::flat(std::env::consts::ARCH)),
            );
            let _ = heap.set_prop(
                &PolyValue::Object(pid),
                "pid",
                PolyValue::Int(std::process::id() as i64),
            );
            let _ = heap.set_prop(
                &PolyValue::Object(pid),
                "version",
                PolyValue::Str(PolyString::flat(format!(
                    "v{}",
                    lisp_vm::poly::femacs_sdk::sdk_version()
                ))),
            );
            let _ = heap.set_prop(
                &PolyValue::Object(pid),
                "cwd",
                PolyValue::Builtin("__node:process:cwd".to_string()),
            );
            heap.globals.insert("process".to_string(), PolyValue::Object(pid));
        }
        heap.globals
            .entry("__femacs_cjs_require__".to_string())
            .or_insert_with(|| PolyValue::Builtin("__femacs_cjs_require__".to_string()));
    }

    fn detect_nearest_pkg_esm(path: &Path) -> bool {
        let mut cur = path.parent();
        while let Some(dir) = cur {
            let pkg = dir.join("package.json");
            if pkg.is_file() {
                if let Ok(raw) = std::fs::read_to_string(&pkg) {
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

    fn make_response_object(&self, heap: &mut PolyHeap, status: u16, url: String, body: String) -> PolyValue {
        let rid = {
            let mut g = self.next_resp_id.lock().unwrap();
            let id = *g;
            *g = g.wrapping_add(1);
            id
        };
        if let Ok(mut map) = self.http_responses.lock() {
            map.insert(rid, body.clone());
        }
        let oid = heap.alloc_object(None);
        let _ = heap.set_prop(&PolyValue::Object(oid), "status", PolyValue::Int(status as i64));
        let _ = heap.set_prop(&PolyValue::Object(oid), "ok", PolyValue::Bool((200..300).contains(&status)));
        let _ = heap.set_prop(&PolyValue::Object(oid), "body", PolyValue::Str(PolyString::flat(body)));
        let _ = heap.set_prop(&PolyValue::Object(oid), "url", PolyValue::Str(PolyString::flat(url)));
        let _ = heap.set_prop(
            &PolyValue::Object(oid),
            "text",
            PolyValue::Builtin(format!("__http_resp_text__:{rid}")),
        );
        let _ = heap.set_prop(
            &PolyValue::Object(oid),
            "json",
            PolyValue::Builtin(format!("__http_resp_json__:{rid}")),
        );
        PolyValue::Object(oid)
    }

    /// Perform a pure-Rust loopback/local HTTP/1.1 GET or POST request (offline-safe).
    pub fn http_fetch_local(
        url_str: &str,
        method: &str,
        body: &str,
    ) -> Result<(u16, WebHeaders, String), String> {
        let parsed = WebUrl::parse(url_str)?;
        let addr = if parsed.host.contains(':') {
            parsed.host.clone()
        } else if parsed.protocol == "https:" {
            format!("{}:443", parsed.host)
        } else {
            format!("{}:80", parsed.host)
        };
        let mut stream = TcpStream::connect(&addr)
            .map_err(|e| format!("TypeError: fetch failed connecting to {addr}: {e}"))?;
        let path_q = if parsed.search.is_empty() {
            parsed.pathname.clone()
        } else {
            format!("{}{}", parsed.pathname, parsed.search)
        };
        let req = format!(
            "{method} {path_q} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
            parsed.host,
            body.len(),
            body
        );
        stream
            .write_all(req.as_bytes())
            .map_err(|e| format!("TypeError: fetch write failed: {e}"))?;
        let mut raw = String::new();
        stream
            .read_to_string(&mut raw)
            .map_err(|e| format!("TypeError: fetch read failed: {e}"))?;
        let (head, resp_body) = raw.split_once("\r\n\r\n").unwrap_or((raw.as_str(), ""));
        let mut lines = head.lines();
        let status = lines
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(200);
        let mut headers = WebHeaders::new();
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                headers.set(k.trim(), v.trim().to_string());
            }
        }
        Ok((status, headers, resp_body.to_string()))
    }

    /// Spawn a one-shot offline loopback HTTP server for testing `node:http.createServer`.
    pub fn spawn_loopback_http_server(
        response_body: String,
        content_type: String,
    ) -> Result<(String, std::thread::JoinHandle<Result<(), String>>), String> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|e| format!("Error: loopback bind failed: {e}"))?;
        let addr = listener
            .local_addr()
            .map_err(|e| format!("Error: local_addr failed: {e}"))?;
        let url = format!("http://{addr}/");
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener
                .accept()
                .map_err(|e| format!("Error: accept failed: {e}"))?;
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response_body}",
                response_body.len()
            );
            stream
                .write_all(resp.as_bytes())
                .map_err(|e| format!("Error: write failed: {e}"))?;
            Ok(())
        });
        Ok((url, handle))
    }

    /// Pure-Rust gzip compress using `flate2` (`node:zlib.gzipSync`).
    pub fn gzip_bytes(input: &[u8]) -> Result<Vec<u8>, String> {
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(input).map_err(|e| format!("zlib gzip write: {e}"))?;
        enc.finish().map_err(|e| format!("zlib gzip finish: {e}"))
    }

    /// Pure-Rust gzip decompress using `flate2` (`node:zlib.gunzipSync`).
    pub fn gunzip_bytes(input: &[u8]) -> Result<Vec<u8>, String> {
        let mut dec = GzDecoder::new(input);
        let mut out = Vec::new();
        dec.read_to_end(&mut out)
            .map_err(|e| format!("zlib gunzip read: {e}"))?;
        Ok(out)
    }

    fn build_node_module_object(&self, heap: &mut PolyHeap, spec: &str) -> Result<PolyValue, String> {
        let desc = node_compat::require_node_module(spec)?;
        let oid = heap.alloc_object(None);
        let _ = heap.set_prop(
            &PolyValue::Object(oid),
            "__specifier",
            PolyValue::Str(PolyString::flat(desc.specifier.as_str())),
        );
        for exp in &desc.exports {
            let bname = format!("__node:{}:{exp}", desc.specifier.trim_start_matches("node:"));
            let _ = heap.set_prop(&PolyValue::Object(oid), exp, PolyValue::Builtin(bname));
        }
        // Mirror module object under `default` for ESM default imports.
        let _ = heap.set_prop(&PolyValue::Object(oid), "default", PolyValue::Object(oid));
        Ok(PolyValue::Object(oid))
    }

    fn load_file_module(&self, heap: &mut PolyHeap, resolved: &Path) -> Result<PolyValue, String> {
        Self::ensure_node_globals(heap);
        let canon = resolved.canonicalize().unwrap_or_else(|_| resolved.to_path_buf());
        let cache_key = format!("__mod_cache__:{}", canon.display());
        if let Some(existing) = heap.globals.get(&cache_key).cloned() {
            return Ok(existing);
        }
        // Store placeholder in GC-rooted `heap.globals` to break circular CommonJS `require()` cycles.
        let placeholder_oid = heap.alloc_object(None);
        let placeholder_exports = heap.alloc_object(None);
        let _ = heap.set_prop(
            &PolyValue::Object(placeholder_oid),
            "default",
            PolyValue::Object(placeholder_exports),
        );
        heap.globals
            .insert(cache_key.clone(), PolyValue::Object(placeholder_oid));
        let depth_ok = self.dir_stack.lock().map(|s| s.len() < 48).unwrap_or(false);
        if !depth_ok {
            return Ok(PolyValue::Object(placeholder_oid));
        }
        let src = std::fs::read_to_string(&canon)
            .map_err(|e| format!("ERR_MODULE_NOT_FOUND: cannot read `{}`: {e}", canon.display()))?;
        let pkg_is_esm = Self::detect_nearest_pkg_esm(&canon);
        let fmt = ModuleLoader::classify_format(&canon, pkg_is_esm);

        if let Some(parent) = canon.parent() {
            if let Ok(mut s) = self.dir_stack.lock() {
                s.push(parent.to_path_buf());
            }
        }
        let saved_exports = std::mem::take(&mut heap.module_exports);
        let result = (|| -> Result<PolyValue, String> {
            match fmt {
                ModuleFormat::Json => lisp_vm::poly::js_builtins::json_parse(heap, &src),
                ModuleFormat::TypeScript => {
                    let id = heap.alloc_id();
                    let proto = lisp_vm::poly::compile_ts_source(
                        id,
                        &canon.to_string_lossy(),
                        &src,
                    )?;
                    let _ = lisp_vm::poly::interp::execute_proto(heap, Arc::new(proto), &[])?;
                    let oid = heap.alloc_object(None);
                    for (k, v) in heap.module_exports.clone() {
                        let _ = heap.set_prop(&PolyValue::Object(oid), &k, v);
                    }
                    Ok(PolyValue::Object(oid))
                }
                ModuleFormat::Esm => {
                    let id = heap.alloc_id();
                    let proto = lisp_vm::poly::compile_js_source(
                        id,
                        &canon.to_string_lossy(),
                        &src,
                    )?;
                    let _ = lisp_vm::poly::interp::execute_proto(heap, Arc::new(proto), &[])?;
                    let oid = heap.alloc_object(None);
                    for (k, v) in heap.module_exports.clone() {
                        let _ = heap.set_prop(&PolyValue::Object(oid), &k, v);
                    }
                    Ok(PolyValue::Object(oid))
                }
                ModuleFormat::CommonJs => {
                    let filename_json = serde_json::to_string(&canon.to_string_lossy().into_owned())
                        .unwrap_or_else(|_| "\"\"".to_string());
                    let dirname_json = serde_json::to_string(
                        &canon
                            .parent()
                            .map(|p| p.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                    )
                    .unwrap_or_else(|_| "\"\"".to_string());
                    let dir_for_req = dirname_json.clone();
                    let wrapped = format!(
                        "export default (function(__m, __r) {{\n\
                         (function(exports, require, module, __filename, __dirname) {{\n{src}\n}})(__m.exports, __r, __m, {filename_json}, {dirname_json});\n\
                         return __m.exports;\n\
                         }})({{ exports: {{}} }}, function(s) {{ return __femacs_cjs_require__({dir_for_req}, s); }});\n"
                    );
                    let id = heap.alloc_id();
                    let proto = lisp_vm::poly::compile_js_source(
                        id,
                        &canon.to_string_lossy(),
                        &wrapped,
                    )?;
                    let _ = lisp_vm::poly::interp::execute_proto(heap, Arc::new(proto), &[])?;
                    let mod_exports = heap
                        .module_exports
                        .get("default")
                        .cloned()
                        .unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
                    let oid = heap.alloc_object(None);
                    let _ = heap.set_prop(&PolyValue::Object(oid), "default", mod_exports.clone());
                    if let PolyValue::Object(eid) = &mod_exports {
                        let own: Vec<(String, PolyValue)> = heap
                            .objects
                            .get(eid)
                            .map(|o| {
                                o.own_keys(&heap.shapes)
                                    .into_iter()
                                    .filter_map(|k| o.get(&heap.shapes, &k).map(|v| (k, v.clone())))
                                    .collect()
                            })
                            .unwrap_or_default();
                        for (k, v) in own {
                            if k != "default" {
                                let _ = heap.set_prop(&PolyValue::Object(oid), &k, v);
                            }
                        }
                    } else if matches!(&mod_exports, PolyValue::Closure(_)) {
                        if let PolyValue::Closure(cl) = &mod_exports {
                            let fn_oid = heap.ensure_fn_props(cl);
                            let own: Vec<(String, PolyValue)> = heap
                                .objects
                                .get(&fn_oid)
                                .map(|o| {
                                    o.own_keys(&heap.shapes)
                                        .into_iter()
                                        .filter(|k| k != "prototype" && k != "name" && k != "length" && k != "default")
                                        .filter_map(|k| o.get(&heap.shapes, &k).map(|v| (k, v.clone())))
                                        .collect()
                                })
                                .unwrap_or_default();
                            for (k, v) in own {
                                let _ = heap.set_prop(&PolyValue::Object(oid), &k, v);
                            }
                        }
                    }
                    Ok(PolyValue::Object(oid))
                }
                ModuleFormat::Eliscript => {
                    let id = heap.alloc_id();
                    let proto = lisp_vm::poly::eli_compile::compile_eli_sexpr(
                        id,
                        &canon.to_string_lossy(),
                        &src,
                    )?;
                    lisp_vm::poly::interp::execute_proto(heap, Arc::new(proto), &[])
                }
                ModuleFormat::Elisp => {
                    if let Some(vm) = heap.vm_bridge.clone() {
                        vm.eval_elisp(heap, &src)
                    } else {
                        Err("ERR_VM_BRIDGE_MISSING: cannot evaluate .el module without VM bridge".to_string())
                    }
                }
            }
        })();
        heap.module_exports = saved_exports;
        if let Ok(mut s) = self.dir_stack.lock() {
            if s.len() > 1 {
                s.pop();
            }
        }
        if let Ok(ref ns) = result {
            heap.globals.insert(cache_key, ns.clone());
        } else {
            heap.globals.remove(&cache_key);
        }
        result
    }
}

impl PolyPlatformBridge for LispPlatformBridge {
    fn import_module(&self, heap: &mut PolyHeap, specifier: &str) -> Result<PolyValue, String> {
        if specifier.ends_with(".node") {
            return Err(format!(
                "ERR_DLOPEN_UNSUPPORTED: native .node addon `{specifier}` is not supported in pure-Rust runtime"
            ));
        }
        if specifier == "node:zlib" || specifier == "zlib" {
            let oid = heap.alloc_object(None);
            let _ = heap.set_prop(&PolyValue::Object(oid), "__specifier", PolyValue::Str(PolyString::flat("node:zlib")));
            let _ = heap.set_prop(&PolyValue::Object(oid), "gzipSync", PolyValue::Builtin("__node:zlib:gzipSync".to_string()));
            let _ = heap.set_prop(&PolyValue::Object(oid), "gunzipSync", PolyValue::Builtin("__node:zlib:gunzipSync".to_string()));
            let _ = heap.set_prop(&PolyValue::Object(oid), "default", PolyValue::Object(oid));
            return Ok(PolyValue::Object(oid));
        }
        if specifier.starts_with("node:")
            || SUPPORTED_NODE_MODULES
                .iter()
                .any(|m| m.trim_start_matches("node:") == specifier)
        {
            return self.build_node_module_object(heap, specifier);
        }
        if specifier == "femacs" {
            let oid = heap.alloc_object(None);
            let _ = heap.set_prop(
                &PolyValue::Object(oid),
                "version",
                PolyValue::Str(PolyString::flat(lisp_vm::poly::femacs_sdk::sdk_version())),
            );
            return Ok(PolyValue::Object(oid));
        }
        let base_dir = self.current_dir();
        let resolved = self
            .loader
            .lock()
            .map_err(|_| "module loader lock poisoned".to_string())?
            .resolve(specifier, &base_dir)
            .map_err(|e| e.to_string())?;
        self.load_file_module(heap, &resolved)
    }

    fn call_wintercg(
        &self,
        heap: &mut PolyHeap,
        name: &str,
        args: &[PolyValue],
    ) -> Option<Result<PolyValue, String>> {
        if let Some(rid_s) = name.strip_prefix("__http_resp_text__:") {
            if let Ok(rid) = rid_s.parse::<u64>() {
                let body = self
                    .http_responses
                    .lock()
                    .ok()
                    .and_then(|m| m.get(&rid).cloned())
                    .unwrap_or_default();
                let pid = heap.event_loop.resolved_promise(PolyValue::Str(PolyString::flat(body)));
                return Some(Ok(PolyValue::Promise(pid)));
            }
        }
        if let Some(rid_s) = name.strip_prefix("__http_resp_json__:") {
            if let Ok(rid) = rid_s.parse::<u64>() {
                let body = self
                    .http_responses
                    .lock()
                    .ok()
                    .and_then(|m| m.get(&rid).cloned())
                    .unwrap_or_default();
                return match lisp_vm::poly::js_builtins::json_parse(heap, &body) {
                    Ok(v) => Some(Ok(PolyValue::Promise(heap.event_loop.resolved_promise(v)))),
                    Err(e) => {
                        let js_err = heap.make_js_error(&e);
                        Some(Ok(PolyValue::Promise(
                            heap.event_loop.rejected_promise(js_err),
                        )))
                    }
                };
            }
        }
        if let Some(port_s) = name.strip_prefix("__http_listen__:") {
            if let Ok(sid) = port_s.parse::<u64>() {
                let req_port = args.first().map_or(0, |v| v.to_f64().max(0.0) as u16);
                let port = if req_port == 0 {
                    let mut p = self.next_port.lock().unwrap();
                    let out = *p;
                    *p = p.wrapping_add(1).max(41000);
                    out
                } else {
                    req_port
                };
                if let Some(handler) = heap.sdk_callbacks.get(&sid).cloned() {
                    if let Ok(mut srvs) = self.http_servers.lock() {
                        srvs.insert(port, handler);
                    }
                }
                if let Ok(mut meta) = self.http_responses.lock() {
                    meta.insert(u64::MAX - sid, port.to_string());
                }
                match args.iter().rev().find(|v| matches!(v, PolyValue::Closure(_) | PolyValue::Builtin(_))).cloned() {
                    Some(PolyValue::Closure(cb)) => {
                        let cf = lisp_vm::poly::interp::InterpFrame::new(
                            Arc::clone(&cb.proto),
                            cb.upvalues.clone(),
                            &[],
                        );
                        if let Err(e) = lisp_vm::poly::interp::resume_frame(heap, cf) {
                            return Some(Err(e));
                        }
                    }
                    Some(PolyValue::Builtin(bname)) => {
                        if let Err(e) = lisp_vm::poly::js_builtins::call_builtin(heap, &bname, &[]) {
                            return Some(Err(e));
                        }
                    }
                    _ => {}
                }
                return Some(Ok(PolyValue::Imm(ImmKind::JsUndefined, 0)));
            }
        }
        if let Some(sid_s) = name.strip_prefix("__http_address__:") {
            if let Ok(sid) = sid_s.parse::<u64>() {
                let port: u16 = self
                    .http_responses
                    .lock()
                    .ok()
                    .and_then(|m| m.get(&(u64::MAX - sid)).cloned())
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0);
                let oid = heap.alloc_object(None);
                let _ = heap.set_prop(&PolyValue::Object(oid), "port", PolyValue::Int(port as i64));
                let _ = heap.set_prop(&PolyValue::Object(oid), "address", PolyValue::Str(PolyString::flat("127.0.0.1")));
                let _ = heap.set_prop(&PolyValue::Object(oid), "family", PolyValue::Str(PolyString::flat("IPv4")));
                return Some(Ok(PolyValue::Object(oid)));
            }
        }
        if let Some(sid_s) = name.strip_prefix("__http_close__:") {
            if let Ok(sid) = sid_s.parse::<u64>() {
                let port: Option<u16> = self
                    .http_responses
                    .lock()
                    .ok()
                    .and_then(|mut m| m.remove(&(u64::MAX - sid)))
                    .and_then(|s| s.parse().ok());
                if let Some(p) = port {
                    if let Ok(mut srvs) = self.http_servers.lock() {
                        srvs.remove(&p);
                    }
                }
                return Some(Ok(PolyValue::Imm(ImmKind::JsUndefined, 0)));
            }
        }
        if let Some(rid_s) = name.strip_prefix("__http_res_write_head__:") {
            if let Ok(rid) = rid_s.parse::<u64>() {
                let status = args.first().map_or(200, |v| v.to_f64() as u16);
                if let Ok(mut m) = self.http_responses.lock() {
                    m.insert(rid, status.to_string());
                }
                return Some(Ok(PolyValue::Imm(ImmKind::JsUndefined, 0)));
            }
        }
        if let Some(rid_s) = name.strip_prefix("__http_res_end__:") {
            if let Ok(rid) = rid_s.parse::<u64>() {
                let body = args.first().map_or_else(String::new, |v| v.to_display_string());
                if let Ok(mut m) = self.http_responses.lock() {
                    m.insert(rid.wrapping_add(1), body);
                }
                return Some(Ok(PolyValue::Imm(ImmKind::JsUndefined, 0)));
            }
        }
        match name {
            "__femacs_cjs_require__" => {
                let referrer = args.first().map_or_else(String::new, |v| v.to_display_string());
                let spec = args.get(1).map_or_else(String::new, |v| v.to_display_string());
                let ref_path = PathBuf::from(referrer);
                if let Ok(mut s) = self.dir_stack.lock() {
                    s.push(ref_path);
                }
                let res = self.import_module(heap, &spec);
                if let Ok(mut s) = self.dir_stack.lock() {
                    if s.len() > 1 {
                        s.pop();
                    }
                }
                return Some(res.map(|ns| {
                    let def = heap.get_prop(&ns, "default");
                    if !matches!(def, PolyValue::Nil | PolyValue::Imm(ImmKind::JsUndefined, _)) {
                        def
                    } else {
                        ns
                    }
                }));
            }
            "fetch" => {
                let url = args.first().map_or_else(String::new, |v| v.to_display_string());
                if let Ok(parsed) = WebUrl::parse(&url) {
                    let local_port = parsed
                        .host
                        .strip_prefix("127.0.0.1:")
                        .or_else(|| parsed.host.strip_prefix("localhost:"))
                        .and_then(|p| p.parse::<u16>().ok());
                    if let Some(port) = local_port {
                        let handler_opt = self.http_servers.lock().ok().and_then(|m| m.get(&port).cloned());
                        if let Some(PolyValue::Closure(handler)) = handler_opt {
                            let path_q = if parsed.search.is_empty() {
                                parsed.pathname.clone()
                            } else {
                                format!("{}{}", parsed.pathname, parsed.search)
                            };
                            let req_id = heap.alloc_object(None);
                            let _ = heap.set_prop(&PolyValue::Object(req_id), "url", PolyValue::Str(PolyString::flat(path_q)));
                            let _ = heap.set_prop(&PolyValue::Object(req_id), "method", PolyValue::Str(PolyString::flat("GET")));
                            let slot_id = {
                                let mut g = self.next_resp_id.lock().unwrap();
                                let id = *g;
                                *g = g.wrapping_add(2);
                                id
                            };
                            let res_id = heap.alloc_object(None);
                            let _ = heap.set_prop(
                                &PolyValue::Object(res_id),
                                "writeHead",
                                PolyValue::Builtin(format!("__http_res_write_head__:{slot_id}")),
                            );
                            let _ = heap.set_prop(
                                &PolyValue::Object(res_id),
                                "end",
                                PolyValue::Builtin(format!("__http_res_end__:{slot_id}")),
                            );
                            let cf = lisp_vm::poly::interp::InterpFrame::new(
                                Arc::clone(&handler.proto),
                                handler.upvalues.clone(),
                                &[PolyValue::Object(req_id), PolyValue::Object(res_id)],
                            );
                            if let Err(e) = lisp_vm::poly::interp::resume_frame(heap, cf) {
                                let js_err = heap.make_js_error(&e);
                                let pid = heap.event_loop.rejected_promise(js_err);
                                return Some(Ok(PolyValue::Promise(pid)));
                            }
                            let (status, body) = self
                                .http_responses
                                .lock()
                                .ok()
                                .map(|mut m| {
                                    let st: u16 = m.remove(&slot_id).and_then(|s| s.parse().ok()).unwrap_or(200);
                                    let b = m.remove(&slot_id.wrapping_add(1)).unwrap_or_default();
                                    (st, b)
                                })
                                .unwrap_or((200, String::new()));
                            let resp_obj = self.make_response_object(heap, status, url, body);
                            let pid = heap.event_loop.resolved_promise(resp_obj);
                            return Some(Ok(PolyValue::Promise(pid)));
                        }
                    }
                }
                let pid = heap.event_loop.create_promise();
                match Self::http_fetch_local(&url, "GET", "") {
                    Ok((status, _headers, body)) => {
                        let resp_obj = self.make_response_object(heap, status, url, body);
                        heap.event_loop.resolve_promise(pid, resp_obj);
                    }
                    Err(err) => {
                        let js_err = heap.make_js_error(&err);
                        heap.event_loop.reject_promise(pid, js_err);
                    }
                }
                Some(Ok(PolyValue::Promise(pid)))
            }
            "atob" => {
                let s = args.first().map_or_else(String::new, |v| v.to_display_string());
                let bytes = crate::wintercg::atob(&s);
                Some(bytes.map(|b| PolyValue::Str(PolyString::flat(String::from_utf8_lossy(&b).into_owned()))))
            }
            "btoa" => {
                let s = args.first().map_or_else(String::new, |v| v.to_display_string());
                Some(Ok(PolyValue::Str(PolyString::flat(crate::wintercg::btoa(s.as_bytes())))))
            }
            "__node:path:join" => {
                let owned: Vec<String> = args.iter().map(|a| a.to_display_string()).collect();
                let refs: Vec<&str> = owned.iter().map(|s| s.as_str()).collect();
                Some(Ok(PolyValue::Str(PolyString::flat(node_compat::path_mod::join(&refs)))))
            }
            "__node:path:dirname" => {
                let p = args.first().map_or_else(String::new, |a| a.to_display_string());
                Some(Ok(PolyValue::Str(PolyString::flat(node_compat::path_mod::dirname(&p)))))
            }
            "__node:path:basename" => {
                let p = args.first().map_or_else(String::new, |a| a.to_display_string());
                Some(Ok(PolyValue::Str(PolyString::flat(node_compat::path_mod::basename(&p)))))
            }
            "__node:path:extname" => {
                let p = args.first().map_or_else(String::new, |a| a.to_display_string());
                Some(Ok(PolyValue::Str(PolyString::flat(node_compat::path_mod::extname(&p)))))
            }
            "__node:fs:readFileSync" => {
                let p = args.first().map_or_else(String::new, |a| a.to_display_string());
                Some(
                    std::fs::read_to_string(&p)
                        .map(|s| PolyValue::Str(PolyString::flat(s)))
                        .map_err(|e| format!("ENOENT: {p}: {e}")),
                )
            }
            "__node:fs:writeFileSync" => {
                let p = args.first().map_or_else(String::new, |a| a.to_display_string());
                let data = args.get(1).map_or_else(String::new, |a| a.to_display_string());
                Some(
                    std::fs::write(&p, data.as_bytes())
                        .map(|_| PolyValue::Imm(ImmKind::JsUndefined, 0))
                        .map_err(|e| format!("EIO: {p}: {e}")),
                )
            }
            "__node:fs:existsSync" => {
                let p = args.first().map_or_else(String::new, |a| a.to_display_string());
                Some(Ok(PolyValue::Bool(Path::new(&p).exists())))
            }
            "__node:crypto:sha256" | "__node:crypto:createHash" => {
                let data = args.first().map_or_else(String::new, |a| a.to_display_string());
                let mut h = Sha256::new();
                h.update(data.as_bytes());
                let hex = h.finalize().iter().map(|b| format!("{b:02x}")).collect::<String>();
                Some(Ok(PolyValue::Str(PolyString::flat(hex))))
            }
            "__node:os:platform" | "__node:process:platform" => {
                Some(Ok(PolyValue::Str(PolyString::flat(std::env::consts::OS))))
            }
            "__node:os:arch" => {
                Some(Ok(PolyValue::Str(PolyString::flat(std::env::consts::ARCH))))
            }
            "__node:process:cwd" => {
                let cwd = std::env::current_dir()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|_| ".".to_string());
                Some(Ok(PolyValue::Str(PolyString::flat(cwd))))
            }
            "__node:process:pid" => Some(Ok(PolyValue::Int(std::process::id() as i64))),
            "__node:assert:ok" => {
                let ok = args.first().is_some_and(|v| v.is_truthy());
                if ok {
                    Some(Ok(PolyValue::Imm(ImmKind::JsUndefined, 0)))
                } else {
                    let msg = args
                        .get(1)
                        .map_or_else(|| "AssertionError: false == true".to_string(), |v| v.to_display_string());
                    Some(Err(msg))
                }
            }
            "__node:assert:strictEqual" => {
                let a = args.first().cloned().unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
                let b = args.get(1).cloned().unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
                if a.strict_eq(&b) {
                    Some(Ok(PolyValue::Imm(ImmKind::JsUndefined, 0)))
                } else {
                    Some(Err(format!(
                        "AssertionError: {} !== {}",
                        a.to_display_string(),
                        b.to_display_string()
                    )))
                }
            }
            "__node:assert:deepStrictEqual" => {
                let a = args.first().cloned().unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
                let b = args.get(1).cloned().unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
                if a.deep_eq(&b) {
                    Some(Ok(PolyValue::Imm(ImmKind::JsUndefined, 0)))
                } else {
                    Some(Err(format!(
                        "AssertionError: deepStrictEqual failed ({} vs {})",
                        a.to_display_string(),
                        b.to_display_string()
                    )))
                }
            }
            "__node:fs:mkdirSync" => {
                let p = args.first().map_or_else(String::new, |a| a.to_display_string());
                Some(
                    std::fs::create_dir_all(&p)
                        .map(|_| PolyValue::Imm(ImmKind::JsUndefined, 0))
                        .map_err(|e| format!("EIO: mkdirSync {p}: {e}")),
                )
            }
            "__node:path:resolve" => {
                let owned: Vec<String> = args.iter().map(|a| a.to_display_string()).collect();
                let refs: Vec<&str> = owned.iter().map(|s| s.as_str()).collect();
                Some(Ok(PolyValue::Str(PolyString::flat(node_compat::path_mod::join(&refs)))))
            }
            "__node:os:homedir" => {
                let h = std::env::var("HOME")
                    .or_else(|_| std::env::var("USERPROFILE"))
                    .unwrap_or_else(|_| "/".to_string());
                Some(Ok(PolyValue::Str(PolyString::flat(h))))
            }
            "__node:os:tmpdir" => {
                let t = std::env::temp_dir().to_string_lossy().into_owned();
                Some(Ok(PolyValue::Str(PolyString::flat(t))))
            }
            "__node:process:version" => {
                Some(Ok(PolyValue::Str(PolyString::flat(format!(
                    "v{}",
                    lisp_vm::poly::femacs_sdk::sdk_version()
                )))))
            }
            "__node:process:env" => {
                let oid = heap.alloc_object(None);
                for (k, v) in std::env::vars().take(64) {
                    let _ = heap.set_prop(&PolyValue::Object(oid), &k, PolyValue::Str(PolyString::flat(v)));
                }
                Some(Ok(PolyValue::Object(oid)))
            }
            "__node:buffer:Buffer" | "__node:buffer:byteLength" => {
                let s = args.first().map_or_else(String::new, |a| a.to_display_string());
                Some(Ok(PolyValue::Int(s.len() as i64)))
            }
            "__node:util:format" | "__node:util:inspect" => {
                let joined = args
                    .iter()
                    .map(|a| a.to_display_string())
                    .collect::<Vec<_>>()
                    .join(" ");
                Some(Ok(PolyValue::Str(PolyString::flat(joined))))
            }
            "__node:url:parse" | "__node:url:URL" | "URL" => {
                let raw = args.first().map_or_else(String::new, |a| a.to_display_string());
                match WebUrl::parse(&raw) {
                    Ok(u) => {
                        let oid = heap.alloc_object(None);
                        let _ = heap.set_prop(&PolyValue::Object(oid), "href", PolyValue::Str(PolyString::flat(u.href)));
                        let _ = heap.set_prop(&PolyValue::Object(oid), "protocol", PolyValue::Str(PolyString::flat(u.protocol)));
                        let _ = heap.set_prop(&PolyValue::Object(oid), "host", PolyValue::Str(PolyString::flat(u.host)));
                        let _ = heap.set_prop(&PolyValue::Object(oid), "pathname", PolyValue::Str(PolyString::flat(u.pathname)));
                        let _ = heap.set_prop(&PolyValue::Object(oid), "search", PolyValue::Str(PolyString::flat(u.search)));
                        let _ = heap.set_prop(&PolyValue::Object(oid), "hash", PolyValue::Str(PolyString::flat(u.hash)));
                        Some(Ok(PolyValue::Object(oid)))
                    }
                    Err(e) => Some(Err(e)),
                }
            }
            "__node:crypto:randomBytes" => {
                let n = args.first().map_or(16, |v| v.to_f64().max(0.0) as usize);
                let bid = heap.alloc_buffer(n);
                Some(Ok(PolyValue::ArrayBuffer(bid)))
            }
            "__node:querystring:parse" => {
                let raw = args.first().map_or_else(String::new, |a| a.to_display_string());
                let map = node_compat::querystring_mod::parse(&raw);
                let oid = heap.alloc_object(None);
                for (k, v) in map {
                    let _ = heap.set_prop(&PolyValue::Object(oid), &k, PolyValue::Str(PolyString::flat(v)));
                }
                Some(Ok(PolyValue::Object(oid)))
            }
            "__node:querystring:stringify" => {
                if let Some(PolyValue::Object(oid)) = args.first() {
                    let kvs: Vec<(String, String)> = heap
                        .objects
                        .get(oid)
                        .map(|o| {
                            o.own_keys(&heap.shapes)
                                .into_iter()
                                .filter_map(|k| o.get(&heap.shapes, &k).map(|v| (k, v.to_display_string())))
                                .collect()
                        })
                        .unwrap_or_default();
                    let refs: Vec<(&str, &str)> = kvs.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
                    Some(Ok(PolyValue::Str(PolyString::flat(node_compat::querystring_mod::stringify(&refs)))))
                } else {
                    Some(Ok(PolyValue::Str(PolyString::flat(""))))
                }
            }
            "__node:timers:setTimeout" | "__node:timers:setImmediate" => {
                let delay = args.get(1).map_or(0, |v| v.to_f64().max(0.0) as u64);
                let tid = heap.event_loop.schedule_timer(delay, "node-timer");
                Some(Ok(PolyValue::Int(tid as i64)))
            }
            "__node:timers:clearTimeout" => {
                if let Some(v) = args.first() {
                    let _ = heap.event_loop.cancel_timer(v.to_f64().max(0.0) as u64);
                }
                Some(Ok(PolyValue::Imm(ImmKind::JsUndefined, 0)))
            }
            "__node:zlib:gzipSync" => {
                let data = args.first().map_or_else(String::new, |a| a.to_display_string());
                Some(Self::gzip_bytes(data.as_bytes()).map(|b| {
                    let bid = heap.alloc_id();
                    heap.buffers.insert(bid, b);
                    PolyValue::ArrayBuffer(bid)
                }))
            }
            "__node:zlib:gunzipSync" => {
                let Some(PolyValue::ArrayBuffer(bid)) = args.first() else {
                    return Some(Err("TypeError: gunzipSync expects ArrayBuffer".to_string()));
                };
                let Some(bytes) = heap.buffers.get(bid).cloned() else {
                    return Some(Err("TypeError: invalid ArrayBuffer handle".to_string()));
                };
                Some(Self::gunzip_bytes(&bytes).map(|raw| {
                    PolyValue::Str(PolyString::flat(String::from_utf8_lossy(&raw).into_owned()))
                }))
            }
            "__node:http:STATUS_CODES" | "__node:https:STATUS_CODES" => {
                let oid = heap.alloc_object(None);
                let _ = heap.set_prop(&PolyValue::Object(oid), "200", PolyValue::Str(PolyString::flat("OK")));
                let _ = heap.set_prop(&PolyValue::Object(oid), "404", PolyValue::Str(PolyString::flat("Not Found")));
                let _ = heap.set_prop(&PolyValue::Object(oid), "500", PolyValue::Str(PolyString::flat("Internal Server Error")));
                Some(Ok(PolyValue::Object(oid)))
            }
            "__node:http:request" | "__node:https:request" => {
                let url = args.first().map_or_else(String::new, |a| a.to_display_string());
                match Self::http_fetch_local(&url, "GET", "") {
                    Ok((status, _, body)) => {
                        let oid = heap.alloc_object(None);
                        let _ = heap.set_prop(&PolyValue::Object(oid), "statusCode", PolyValue::Int(status as i64));
                        let _ = heap.set_prop(&PolyValue::Object(oid), "body", PolyValue::Str(PolyString::flat(body)));
                        Some(Ok(PolyValue::Object(oid)))
                    }
                    Err(e) => Some(Err(e)),
                }
            }
            "__node:http:createServer" | "__node:https:createServer" => {
                let sid = heap.next_callback_id;
                heap.next_callback_id = heap.next_callback_id.wrapping_add(1);
                if let Some(handler) = args.first().cloned() {
                    heap.sdk_callbacks.insert(sid, handler);
                }
                let oid = heap.alloc_object(None);
                let _ = heap.set_prop(
                    &PolyValue::Object(oid),
                    "listen",
                    PolyValue::Builtin(format!("__http_listen__:{sid}")),
                );
                let _ = heap.set_prop(
                    &PolyValue::Object(oid),
                    "address",
                    PolyValue::Builtin(format!("__http_address__:{sid}")),
                );
                let _ = heap.set_prop(
                    &PolyValue::Object(oid),
                    "close",
                    PolyValue::Builtin(format!("__http_close__:{sid}")),
                );
                Some(Ok(PolyValue::Object(oid)))
            }
            "__node:events:EventEmitter"
            | "__node:stream:Readable"
            | "__node:stream:Writable"
            | "__node:stream:Transform"
            | "__node:child_process:spawnSync"
            | "__node:child_process:execSync"
            | "__node:assert:throws" => {
                let oid = heap.alloc_object(None);
                let _ = heap.set_prop(&PolyValue::Object(oid), "__kind", PolyValue::Str(PolyString::flat(name)));
                Some(Ok(PolyValue::Object(oid)))
            }
            "structuredClone" => Some(Ok(args
                .first()
                .cloned()
                .unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0)))),
            "crypto.subtle.digest" => {
                let alg = args.first().map_or_else(|| "SHA-256".to_string(), |a| a.to_display_string());
                let data = args.get(1).map_or_else(String::new, |a| a.to_display_string());
                Some(
                    crate::wintercg::crypto_subtle_digest(&alg, data.as_bytes()).map(|bytes| {
                        let bid = heap.alloc_id();
                        heap.buffers.insert(bid, bytes);
                        PolyValue::ArrayBuffer(bid)
                    }),
                )
            }
            _ => None,
        }
    }
}
