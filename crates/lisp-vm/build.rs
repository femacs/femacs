#![forbid(unsafe_code)]
use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Sha256 {
    const fn new() -> Self {
        Self {
            state: [
                0x6a09_e667, 0xbb67_ae85, 0x3c6e_f372, 0xa54f_f53a,
                0x510e_527f, 0x9b05_688c, 0x1f83_d9ab, 0x5be0_cd19,
            ],
            buf: [0u8; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    fn compress(state: &mut [u32; 8], block: &[u8; 64]) {
        const K: [u32; 64] = [
            0x428a_2f98, 0x7137_4491, 0xb5c0_fbcf, 0xe9b5_dba5, 0x3956_c25b, 0x59f1_11f1, 0x923f_82a4, 0xab1c_5ed5,
            0xd807_aa98, 0x1283_5b01, 0x2431_85be, 0x550c_7dc3, 0x72be_5d74, 0x80de_b1fe, 0x9bdc_06a7, 0xc19b_f174,
            0xe49b_69c1, 0xefbe_4786, 0x0fc1_9dc6, 0x240c_a1cc, 0x2de9_2c6f, 0x4a74_84aa, 0x5cb0_a9dc, 0x76f9_88da,
            0x983e_5152, 0xa831_c66d, 0xb003_27c8, 0xbf59_7fc7, 0xc6e0_0bf3, 0xd5a7_9147, 0x06ca_6351, 0x1429_2967,
            0x27b7_0a85, 0x2e1b_2138, 0x4d2c_6dfc, 0x5338_0d13, 0x650a_7354, 0x766a_0abb, 0x81c2_c92e, 0x9272_2c85,
            0xa2bf_e8a1, 0xa81a_664b, 0xc24b_8b70, 0xc76c_51a3, 0xd192_e819, 0xd699_0624, 0xf40e_3585, 0x106a_a070,
            0x19a4_c116, 0x1e37_6c08, 0x2748_774c, 0x34b0_bcb5, 0x391c_0cb3, 0x4ed8_aa4a, 0x5b9c_ca4f, 0x682e_6ff3,
            0x748f_82ee, 0x78a5_636f, 0x84c8_7814, 0x8cc7_0208, 0x90be_fffa, 0xa450_6ceb, 0xbef9_a3f7, 0xc671_78f2,
        ];
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([block[i * 4], block[i * 4 + 1], block[i * 4 + 2], block[i * 4 + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = h.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (slot, delta) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *slot = slot.wrapping_add(delta);
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_len += data.len() as u64;
        if self.buf_len > 0 {
            let take = data.len().min(64 - self.buf_len);
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let blk = self.buf;
                Self::compress(&mut self.state, &blk);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let blk: [u8; 64] = data[..64].try_into().unwrap();
            Self::compress(&mut self.state, &blk);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_len.wrapping_mul(8);
        self.update(&[0x80]);
        if self.buf_len > 56 {
            let pad = 64 - self.buf_len;
            self.buf[self.buf_len..].fill(0);
            let blk = self.buf;
            Self::compress(&mut self.state, &blk);
            self.buf_len = 0;
            let _ = pad;
        }
        self.buf[self.buf_len..56].fill(0);
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let blk = self.buf;
        Self::compress(&mut self.state, &blk);
        let mut out = [0u8; 32];
        for (i, word) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }
}

fn collect_rs_sources(dir: &Path, out: &mut Vec<PathBuf>) {
    println!("cargo:rerun-if-changed={}", dir.display());
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = rd.filter_map(Result::ok).map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            collect_rs_sources(&p, out);
        } else if p.extension().is_some_and(|e| e == "rs") {
            println!("cargo:rerun-if-changed={}", p.display());
            out.push(p);
        }
    }
}

fn emit_vm_fingerprint(manifest_dir: &Path, out_dir: &Path, config_rs: &Path, globals_rs: &Path) {
    let mut hasher = Sha256::new();
    let mut src_files = Vec::new();
    let src_root = manifest_dir.join("src");
    collect_rs_sources(&src_root, &mut src_files);
    src_files.sort();
    for p in &src_files {
        let rel = p
            .strip_prefix(&src_root)
            .unwrap_or(p)
            .to_string_lossy()
            .replace('\\', "/");
        hasher.update(&(rel.len() as u64).to_le_bytes());
        hasher.update(rel.as_bytes());
        if let Ok(bytes) = fs::read(p) {
            hasher.update(&(bytes.len() as u64).to_le_bytes());
            hasher.update(&bytes);
        }
    }
    for env_key in [
        "TARGET",
        "PROFILE",
        "OPT_LEVEL",
        "CARGO_FEATURE_ISOLATE_VM",
        "CARGO_FEATURE_CRANELIFT_JIT",
        "CARGO_FEATURE_FEMACS_GC_GENERATIONAL",
        "CARGO_FEATURE_ENABLE_CHECKING",
    ] {
        println!("cargo:rerun-if-env-changed={env_key}");
        let val = env::var(env_key).unwrap_or_default();
        hasher.update(env_key.as_bytes());
        hasher.update(b"=");
        hasher.update(val.as_bytes());
        hasher.update(b"\n");
    }
    for extra in [config_rs, globals_rs] {
        if let Ok(bytes) = fs::read(extra) {
            hasher.update(&(bytes.len() as u64).to_le_bytes());
            hasher.update(&bytes);
        }
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        let _ = write!(hex, "{b:02x}");
    }
    let bytes_lit: String = digest
        .iter()
        .map(|b| format!("0x{b:02x}"))
        .collect::<Vec<_>>()
        .join(", ");
    let out_src = format!(
        "/// Deterministic SHA-256 fingerprint of `lisp-vm` sources, features, and ABI config.\n\
         pub const VM_BUILD_FINGERPRINT: [u8; 32] = [{bytes_lit}];\n\
         /// Lowercase hex form of [`VM_BUILD_FINGERPRINT`].\n\
         pub const VM_BUILD_FINGERPRINT_HEX: &str = \"{hex}\";\n"
    );
    fs::write(out_dir.join("vm_fingerprint.rs"), out_src).expect("write vm_fingerprint.rs");
}

fn generate_default_config_rs() -> String {
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_else(|_| "macos".to_string());
    let target_arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_else(|_| "aarch64".to_string());
    let system_type = match target_os.as_str() {
        "macos" => "darwin",
        "linux" => "gnu/linux",
        "windows" => "windows-nt",
        other => other,
    };
    let target_triple = env::var("TARGET").unwrap_or_else(|_| format!("{target_arch}-unknown-{target_os}"));
    let has_sigsetjmp = target_os != "windows";
    let is_windows = target_os == "windows";
    format!(
        r#"// Auto-generated standalone VM configuration (neutral defaults).
pub const ALIGNOF_EMACS_INT: i64 = 8;
pub const EMACS_CONFIGURATION: &core::ffi::CStr = c"{target_triple}";
pub const EMACS_CONFIG_FEATURES: &core::ffi::CStr = c"PDUMPER";
pub const EMACS_CONFIG_OPTIONS: &core::ffi::CStr = c"--standalone-lisp-core";
pub const GC_SETJMP_WORKS: bool = true;
pub const HAIKU: bool = false;
pub const HAVE_C_ALIGNASOF: bool = true;
pub const HAVE_LOG2: bool = true;
pub const HAVE_MODULES: bool = false;
pub const HAVE_NATIVE_COMP: bool = false;
pub const HAVE_NS: bool = false;
pub const HAVE_PDUMPER: bool = true;
pub const HAVE_RINT: bool = true;
pub const HAVE_SIGNBIT: bool = true;
pub const HAVE_SIGSETJMP: bool = {has_sigsetjmp};
pub const HAVE_STATEMENT_EXPRESSIONS: bool = true;
pub const HAVE_STDBIT_H: bool = false;
pub const HAVE_STDCKDINT_H: bool = true;
pub const HAVE_STDCOUNTOF_H: bool = true;
pub const HAVE_STRUCT_ATTRIBUTE_ALIGNED: bool = true;
pub const HAVE_TREE_SITTER: bool = false;
pub const HAVE_TRUNC: bool = true;
pub const HAVE_TYPEOF: bool = true;
pub const HAVE_X_WINDOWS: bool = false;
pub const HAVE__SETJMP: bool = {not_win};
pub const HAVE___BUILTIN_UNWIND_INIT: bool = true;
pub const NATIVE_ELISP_SUFFIX: &core::ffi::CStr = c".eln";
pub const SYSTEM_TYPE: &core::ffi::CStr = c"{system_type}";
pub const USE_X_TOOLKIT: bool = false;
pub const _GL_CONFIG_H_INCLUDED: bool = true;
"#,
        not_win = !is_windows,
    )
}

fn generate_default_epaths_rs() -> String {
    r#"// Auto-generated neutral standalone paths (overridden at runtime via HostInitConfig).
#[inline(always)] pub fn PATH_LOADSEARCH() -> *const c_char { c"".as_ptr() }
#[inline(always)] pub fn PATH_DUMPLOADSEARCH() -> *const c_char { c"".as_ptr() }
#[inline(always)] pub fn PATH_DUMPLOADSEARCH_SLASH() -> *const c_char { c"".as_ptr() }
#[inline(always)] pub fn PATH_SITELOADSEARCH() -> *const c_char { c"".as_ptr() }
#[inline(always)] pub fn PATH_EXEC() -> *const c_char { c".".as_ptr() }
#[inline(always)] pub fn PATH_DATA() -> *const c_char { c".".as_ptr() }
#[inline(always)] pub fn PATH_DOC() -> *const c_char { c".".as_ptr() }
#[inline(always)] pub fn PATH_INFO() -> *const c_char { c".".as_ptr() }
#[inline(always)] pub fn PATH_GAME() -> *const c_char { core::ptr::null() }
#[inline(always)] pub fn PATH_BITMAPS() -> *const c_char { c".".as_ptr() }
"#
    .to_string()
}

fn resolve_override(manifest_dir: &Path, val: &str) -> PathBuf {
    let p = PathBuf::from(val);
    let abs = if p.is_relative() {
        let repo = manifest_dir.parent().and_then(Path::parent).unwrap_or(manifest_dir);
        repo.join(p)
    } else {
        p
    };
    abs.canonicalize().unwrap_or(abs)
}

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());

    println!("cargo:rerun-if-env-changed=FEMACS_CONFIG_RS");
    let config_rs = if let Ok(val) = env::var("FEMACS_CONFIG_RS") {
        let resolved = resolve_override(&manifest_dir, &val);
        println!("cargo:rerun-if-changed={}", resolved.display());
        resolved
    } else {
        let p = out_dir.join("default_config.rs");
        fs::write(&p, generate_default_config_rs()).expect("write default_config.rs");
        p
    };
    println!("cargo:rustc-env=LISP_VM_CONFIG_RS={}", config_rs.display());

    println!("cargo:rerun-if-env-changed=FEMACS_EPATHS_RS");
    let epaths_rs = if let Ok(val) = env::var("FEMACS_EPATHS_RS") {
        let resolved = resolve_override(&manifest_dir, &val);
        println!("cargo:rerun-if-changed={}", resolved.display());
        resolved
    } else {
        let p = out_dir.join("default_epaths.rs");
        fs::write(&p, generate_default_epaths_rs()).expect("write default_epaths.rs");
        p
    };
    println!("cargo:rustc-env=LISP_VM_EPATHS_RS={}", epaths_rs.display());

    println!("cargo:rerun-if-env-changed=FEMACS_GLOBALS_RS");
    let globals_rs = if let Ok(val) = env::var("FEMACS_GLOBALS_RS") {
        let resolved = resolve_override(&manifest_dir, &val);
        println!("cargo:rerun-if-changed={}", resolved.display());
        resolved
    } else {
        let fallback = manifest_dir.join("src/ported/src/include/globals.rs");
        println!("cargo:rerun-if-changed={}", fallback.display());
        fallback
    };
    println!("cargo:rustc-env=FEMACS_GLOBALS_RS={}", globals_rs.display());

    for opt_key in ["FEMACS_SYMBOL_NAMES_RS", "FEMACS_GUI_RUNTIME", "FEMACS_GUI_EXPORTS"] {
        println!("cargo:rerun-if-env-changed={opt_key}");
        if let Ok(val) = env::var(opt_key) {
            let resolved = resolve_override(&manifest_dir, &val);
            println!("cargo:rerun-if-changed={}", resolved.display());
            println!("cargo:rustc-env={opt_key}={}", resolved.display());
        }
    }

    emit_vm_fingerprint(&manifest_dir, &out_dir, &config_rs, &globals_rs);
}
