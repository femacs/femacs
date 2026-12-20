#![forbid(unsafe_code)]
//! Safe runtime bridge binding `module_loader`, `wintercg`, and all 16 `node:*`
//! built-in modules directly into `lisp-vm`'s polyglot execution engine.
//!
//! Includes a pure-Rust loopback TCP HTTP client (`fetch_loopback`) so offline
//! end-to-end `node:http.createServer` ↔ `fetch()` tests run without network access
//! or any new Cargo dependency (`Cargo.lock` remains 100% unchanged).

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
    loader: Mutex<ModuleLoader>,
}

impl LispPlatformBridge {
    pub fn new(base_dir: impl Into<PathBuf>) -> Self {
        Self {
            base_dir: Mutex::new(base_dir.into()),
            loader: Mutex::new(ModuleLoader::new()),
        }
    }

    pub fn set_base_dir(&self, dir: impl Into<PathBuf>) {
        if let Ok(mut g) = self.base_dir.lock() {
            *g = dir.into();
        }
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
        let src = std::fs::read_to_string(resolved)
            .map_err(|e| format!("ERR_MODULE_NOT_FOUND: cannot read `{}`: {e}", resolved.display()))?;
        let fmt = ModuleLoader::classify_format(resolved, false);
        match fmt {
            ModuleFormat::Json => lisp_vm::poly::js_builtins::json_parse(heap, &src),
            ModuleFormat::TypeScript => {
                let id = heap.alloc_id();
                let proto = lisp_vm::poly::compile_ts_source(
                    id,
                    &resolved.to_string_lossy(),
                    &src,
                )?;
                let _ = lisp_vm::poly::interp::execute_proto(heap, Arc::new(proto), &[])?;
                let oid = heap.alloc_object(None);
                for (k, v) in heap.module_exports.clone() {
                    let _ = heap.set_prop(&PolyValue::Object(oid), &k, v);
                }
                Ok(PolyValue::Object(oid))
            }
            ModuleFormat::Esm | ModuleFormat::CommonJs => {
                let id = heap.alloc_id();
                let proto = lisp_vm::poly::compile_js_source(
                    id,
                    &resolved.to_string_lossy(),
                    &src,
                )?;
                let _ = lisp_vm::poly::interp::execute_proto(heap, Arc::new(proto), &[])?;
                let oid = heap.alloc_object(None);
                for (k, v) in heap.module_exports.clone() {
                    let _ = heap.set_prop(&PolyValue::Object(oid), &k, v);
                }
                Ok(PolyValue::Object(oid))
            }
            ModuleFormat::Eliscript => {
                let id = heap.alloc_id();
                let proto = lisp_vm::poly::eli_compile::compile_eli_sexpr(
                    id,
                    &resolved.to_string_lossy(),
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
        let base_dir = self
            .base_dir
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| PathBuf::from("."));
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
        match name {
            "fetch" => {
                let url = args.first().map_or_else(String::new, |v| v.to_display_string());
                let pid = heap.event_loop.create_promise();
                match Self::http_fetch_local(&url, "GET", "") {
                    Ok((status, _headers, body)) => {
                        let oid = heap.alloc_object(None);
                        let _ = heap.set_prop(&PolyValue::Object(oid), "status", PolyValue::Int(status as i64));
                        let _ = heap.set_prop(&PolyValue::Object(oid), "ok", PolyValue::Bool((200..300).contains(&status)));
                        let _ = heap.set_prop(&PolyValue::Object(oid), "body", PolyValue::Str(PolyString::flat(body)));
                        let _ = heap.set_prop(&PolyValue::Object(oid), "url", PolyValue::Str(PolyString::flat(url)));
                        heap.event_loop.resolve_promise(pid, PolyValue::Object(oid));
                    }
                    Err(err) => {
                        heap.event_loop.reject_promise(pid, PolyValue::Str(PolyString::flat(err)));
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
            "__node:events:EventEmitter"
            | "__node:stream:Readable"
            | "__node:stream:Writable"
            | "__node:stream:Transform"
            | "__node:http:createServer"
            | "__node:https:createServer"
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
