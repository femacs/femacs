#![forbid(unsafe_code)]
//! WinterCG standard Web API subset implemented in pure Rust with zero new dependencies.
//!
//! Covers: `URL`, `URLSearchParams`, `Headers`, `Request`, `Response`, `TextEncoder`,
//! `TextDecoder`, `atob`/`btoa`, `crypto.subtle.digest("SHA-256")`, `ReadableStream`,
//! and pluggable offline-safe `fetch`.

use std::collections::{BTreeMap, VecDeque};

use sha2::{Digest, Sha256};

/// Case-insensitive HTTP header bag (`Headers`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WebHeaders {
    inner: BTreeMap<String, String>,
}

impl WebHeaders {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&mut self, name: &str, value: impl Into<String>) {
        self.inner.insert(name.to_ascii_lowercase(), value.into());
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.inner.get(&name.to_ascii_lowercase()).map(|s| s.as_str())
    }

    pub fn has(&self, name: &str) -> bool {
        self.inner.contains_key(&name.to_ascii_lowercase())
    }

    pub fn delete(&mut self, name: &str) {
        self.inner.remove(&name.to_ascii_lowercase());
    }

    pub fn entries(&self) -> Vec<(String, String)> {
        self.inner.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    }
}

/// Parsed URL record (`URL` + `URLSearchParams`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebUrl {
    pub href: String,
    pub protocol: String,
    pub host: String,
    pub pathname: String,
    pub search: String,
    pub hash: String,
}

impl WebUrl {
    /// Parse an absolute URL string.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let Some((scheme, rest)) = raw.split_once("://") else {
            return Err(format!("TypeError: Invalid URL `{raw}`"));
        };
        let (before_hash, hash) = match rest.split_once('#') {
            Some((a, b)) => (a, format!("#{b}")),
            None => (rest, String::new()),
        };
        let (before_search, search) = match before_hash.split_once('?') {
            Some((a, b)) => (a, format!("?{b}")),
            None => (before_hash, String::new()),
        };
        let (host, pathname) = match before_search.split_once('/') {
            Some((h, p)) => (h.to_string(), format!("/{p}")),
            None => (before_search.to_string(), "/".to_string()),
        };
        Ok(Self {
            href: raw.to_string(),
            protocol: format!("{scheme}:"),
            host,
            pathname,
            search,
            hash,
        })
    }

    /// Parse query parameters from `self.search`.
    pub fn search_params(&self) -> Vec<(String, String)> {
        let q = self.search.strip_prefix('?').unwrap_or(&self.search);
        if q.is_empty() {
            return Vec::new();
        }
        q.split('&')
            .filter(|s| !s.is_empty())
            .map(|pair| match pair.split_once('=') {
                Some((k, v)) => (k.to_string(), v.to_string()),
                None => (pair.to_string(), String::new()),
            })
            .collect()
    }
}

/// Web `Request` value.
#[derive(Clone, Debug)]
pub struct WebRequest {
    pub url: String,
    pub method: String,
    pub headers: WebHeaders,
    pub body: Vec<u8>,
}

impl WebRequest {
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            method: "GET".to_string(),
            headers: WebHeaders::new(),
            body: Vec::new(),
        }
    }
}

/// Web `Response` value.
#[derive(Clone, Debug)]
pub struct WebResponse {
    pub status: u16,
    pub ok: bool,
    pub headers: WebHeaders,
    pub body: Vec<u8>,
}

impl WebResponse {
    pub fn text(status: u16, body: impl Into<String>) -> Self {
        let mut headers = WebHeaders::new();
        headers.set("content-type", "text/plain; charset=utf-8");
        Self {
            status,
            ok: (200..300).contains(&status),
            headers,
            body: body.into().into_bytes(),
        }
    }

    pub fn json_string(status: u16, json: impl Into<String>) -> Self {
        let mut headers = WebHeaders::new();
        headers.set("content-type", "application/json");
        Self {
            status,
            ok: (200..300).contains(&status),
            headers,
            body: json.into().into_bytes(),
        }
    }

    pub fn body_text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// UTF-8 `TextEncoder`.
#[derive(Clone, Copy, Debug, Default)]
pub struct TextEncoder;

impl TextEncoder {
    pub fn encode(&self, input: &str) -> Vec<u8> {
        input.as_bytes().to_vec()
    }
}

/// UTF-8 `TextDecoder`.
#[derive(Clone, Copy, Debug, Default)]
pub struct TextDecoder;

impl TextDecoder {
    pub fn decode(&self, bytes: &[u8]) -> String {
        String::from_utf8_lossy(bytes).into_owned()
    }
}

/// Compute `crypto.subtle.digest("SHA-256", data)`.
pub fn crypto_subtle_digest(algorithm: &str, data: &[u8]) -> Result<Vec<u8>, String> {
    if algorithm.eq_ignore_ascii_case("SHA-256") {
        let mut hasher = Sha256::new();
        hasher.update(data);
        Ok(hasher.finalize().to_vec())
    } else {
        Err(format!("NotSupportedError: unsupported digest algorithm `{algorithm}`"))
    }
}

/// Minimal byte-chunk `ReadableStream`.
#[derive(Clone, Debug, Default)]
pub struct WebReadableStream {
    chunks: VecDeque<Vec<u8>>,
    closed: bool,
}

impl WebReadableStream {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn enqueue(&mut self, chunk: Vec<u8>) {
        if !self.closed {
            self.chunks.push_back(chunk);
        }
    }

    pub fn close(&mut self) {
        self.closed = true;
    }

    pub fn read(&mut self) -> Option<Vec<u8>> {
        self.chunks.pop_front()
    }

    pub fn is_closed(&self) -> bool {
        self.closed && self.chunks.is_empty()
    }
}

/// Pluggable WinterCG `fetch` dispatcher using a caller-supplied handler (offline-safe).
pub fn fetch_with_handler(
    req: &WebRequest,
    handler: impl FnOnce(&WebRequest) -> WebResponse,
) -> Result<WebResponse, String> {
    let _ = WebUrl::parse(&req.url)?;
    Ok(handler(req))
}

/// Standard Base64 encoder (`btoa`).
pub fn btoa(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as usize;
        let b1 = chunk.get(1).copied().unwrap_or(0) as usize;
        let b2 = chunk.get(2).copied().unwrap_or(0) as usize;
        out.push(TABLE[b0 >> 2] as char);
        out.push(TABLE[((b0 & 0x03) << 4) | (b1 >> 4)] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((b1 & 0x0F) << 2) | (b2 >> 6)] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[b2 & 0x3F] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Standard Base64 decoder (`atob`).
pub fn atob(input: &str) -> Result<Vec<u8>, String> {
    let val = |c: u8| -> Result<Option<u8>, String> {
        match c {
            b'A'..=b'Z' => Ok(Some(c - b'A')),
            b'a'..=b'z' => Ok(Some(c - b'a' + 26)),
            b'0'..=b'9' => Ok(Some(c - b'0' + 52)),
            b'+' => Ok(Some(62)),
            b'/' => Ok(Some(63)),
            b'=' => Ok(None),
            _ => Err(format!("InvalidCharacterError: bad base64 char '{}'", c as char)),
        }
    };
    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !clean.len().is_multiple_of(4) {
        return Err("InvalidCharacterError: base64 length must be a multiple of 4".to_string());
    }
    let mut out = Vec::with_capacity(clean.len() / 4 * 3);
    for chunk in clean.chunks(4) {
        let a = val(chunk[0])?.ok_or("InvalidCharacterError: invalid padding")?;
        let b = val(chunk[1])?.ok_or("InvalidCharacterError: invalid padding")?;
        let c = val(chunk[2])?;
        let d = val(chunk[3])?;
        out.push((a << 2) | (b >> 4));
        if let Some(cv) = c {
            out.push((b << 4) | (cv >> 2));
            if let Some(dv) = d {
                out.push((cv << 6) | dv);
            }
        }
    }
    Ok(out)
}
