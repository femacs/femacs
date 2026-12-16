//! Cross-platform frontend verification and shader/target build commands (`C23`).

#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn run_status(repo: &Path, program: &Path, args: &[&str]) -> Result<(), String> {
    let status = Command::new(program)
        .current_dir(repo)
        .args(args)
        .status()
        .map_err(|e| format!("failed to run {}: {e}", program.display()))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!(
            "{} {} exited with {}",
            program.display(),
            args.join(" "),
            status
        ))
    }
}

fn find_glslc() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("GLSLC") {
        let path = PathBuf::from(p);
        if path.is_file() {
            return Some(path);
        }
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let cand = dir.join("glslc");
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    if let Some(ndk_home) = std::env::var_os("ANDROID_NDK_HOME") {
        let base = PathBuf::from(ndk_home).join("shader-tools");
        if let Ok(rd) = fs::read_dir(&base) {
            for ent in rd.flatten() {
                let cand = ent.path().join("glslc");
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        let ndk_root = PathBuf::from(home).join("Library/Android/sdk/ndk");
        if let Ok(vers) = fs::read_dir(&ndk_root) {
            let mut dirs: Vec<PathBuf> = vers.flatten().map(|e| e.path()).collect();
            dirs.sort();
            for ver_dir in dirs.into_iter().rev() {
                let tools = ver_dir.join("shader-tools");
                if let Ok(hosts) = fs::read_dir(&tools) {
                    for host in hosts.flatten() {
                        let cand = host.path().join("glslc");
                        if cand.is_file() {
                            return Some(cand);
                        }
                    }
                }
            }
        }
    }
    None
}

fn compile_linux_shaders(repo: &Path) -> Result<Vec<PathBuf>, String> {
    let glslc = find_glslc().ok_or_else(|| {
        "glslc not found in PATH, GLSLC, ANDROID_NDK_HOME, or Android SDK NDK shader-tools"
            .to_string()
    })?;
    let out_dir = crate::build_root().join("linux/shaders");
    fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;
    let shaders = [
        "quad.vert",
        "quad.frag",
        "undercurl.frag",
        "glyph.vert",
        "glyph_mono.frag",
        "glyph_color.frag",
    ];
    let mut compiled = Vec::with_capacity(shaders.len());
    for name in shaders {
        let src = repo.join("platform/linux/shaders").join(name);
        if !src.is_file() {
            return Err(format!("missing shader source {}", src.display()));
        }
        let spv = out_dir.join(format!("{name}.spv"));
        let status = Command::new(&glslc)
            .current_dir(repo)
            .arg(&src)
            .arg("-o")
            .arg(&spv)
            .status()
            .map_err(|e| format!("glslc spawn failed: {e}"))?;
        if !status.success() {
            return Err(format!("glslc failed on {}: {status}", src.display()));
        }
        let bytes = fs::read(&spv).map_err(|e| e.to_string())?;
        if bytes.len() < 20
            || u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) != 0x0723_0203
        {
            return Err(format!("invalid SPIR-V header generated at {}", spv.display()));
        }
        compiled.push(spv);
    }
    Ok(compiled)
}

pub(crate) fn build_linux() -> i32 {
    let repo = Path::new(crate::REPO);
    let spvs = match compile_linux_shaders(repo) {
        Ok(list) => list,
        Err(e) => return crate::fail(e),
    };
    let cargo = Path::new("cargo");
    for target in ["x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu"] {
        if let Err(e) = run_status(
            repo,
            cargo,
            &[
                "check",
                "--locked",
                "--offline",
                "--target",
                target,
                "-p",
                "femacs-linux",
            ],
        ) {
            return crate::fail(e);
        }
    }
    println!(
        "build-linux static/cross OK: {} SPIR-V modules + targets x86_64-unknown-linux-gnu, aarch64-unknown-linux-gnu (runtime Wayland+Vulkan pending physical Linux host)",
        spvs.len()
    );
    0
}

pub(crate) fn build_windows() -> i32 {
    let repo = Path::new(crate::REPO);
    for rel in [
        "platform/windows/shaders/femacs_d3d12.hlsl",
        "platform/windows/winui/FemacsShell.xaml",
        "platform/windows/winui/FemacsShell.xaml.cs",
    ] {
        if !repo.join(rel).is_file() {
            return crate::fail(format!("missing Windows frontend input: {rel}"));
        }
    }
    let cargo = Path::new("cargo");
    for target in ["x86_64-pc-windows-msvc", "x86_64-pc-windows-gnu"] {
        if let Err(e) = run_status(
            repo,
            cargo,
            &[
                "check",
                "--locked",
                "--offline",
                "--target",
                target,
                "-p",
                "femacs-win-native",
            ],
        ) {
            return crate::fail(e);
        }
    }
    println!(
        "build-windows static/cross OK: HLSL SM6 + WinUI3 shell + targets x86_64-pc-windows-msvc, x86_64-pc-windows-gnu (runtime WinUI3+D3D12 pending physical Windows host)"
    );
    0
}

pub(crate) fn build_android() -> i32 {
    let repo = Path::new(crate::REPO);
    let spvs = match compile_linux_shaders(repo) {
        Ok(list) => list,
        Err(e) => return crate::fail(e),
    };
    if let Err(e) = run_status(
        repo,
        Path::new("cargo"),
        &[
            "check",
            "--locked",
            "--offline",
            "--target",
            "aarch64-linux-android",
            "-p",
            "femacs-android-vulkan",
        ],
    ) {
        return crate::fail(e);
    }
    let elisp_prog = crate::tooling::elisp_program();
    let elisp_args = crate::tooling::elisp_script_args(
        Path::new("tools/check-android-apk.el"),
        Vec::<std::ffi::OsString>::new(),
    );
    let elisp_arg_strs: Vec<&str> = elisp_args
        .iter()
        .map(|s| s.to_str().unwrap_or_default())
        .collect();
    if let Err(e) = run_status(repo, Path::new(&elisp_prog), &elisp_arg_strs) {
        return crate::fail(e);
    }
    println!(
        "build-android static/APK OK: {} SPIR-V modules + target aarch64-linux-android + signed APK verified (runtime Compose+Vulkan pending physical Android device)",
        spvs.len()
    );
    0
}

pub(crate) fn bench_native() -> i32 {
    let repo = Path::new(crate::REPO);
    let term_bin = repo.join("build/terminal/port/src/emacs");
    if !term_bin.is_file() {
        return crate::fail(format!(
            "terminal binary missing at {}; run `cargo x build-terminal` first",
            term_bin.display()
        ));
    }
    if let Err(e) = run_status(
        repo,
        &term_bin,
        &["--batch", "-Q", "--script", "tools/test-phase4-tty-acceptance.el"],
    ) {
        return crate::fail(e);
    }
    if let Err(e) = run_status(
        repo,
        &term_bin,
        &["--batch", "-Q", "--script", "tools/bench-phase3-3axis.el"],
    ) {
        return crate::fail(e);
    }
    0
}
