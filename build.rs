//! 构建脚本：仅在 Windows 上把 resource.rc（版本/作者/版权信息）编进 exe。
//!
//! 优先使用 PATH 中的 windres（MinGW/MSYS2），否则使用 Windows SDK 的 rc.exe
//! 配合 Visual Studio 的 cvtres.exe 生成 COFF 对象。找不到工具时给出警告但不阻断构建。

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn candidates_from_glob(base: &Path, suffix: &[&str]) -> Vec<PathBuf> {
    // 只做简单的目录遍历：在 base 下逐层匹配 * 段
    let mut current = vec![base.to_path_buf()];
    for seg in suffix {
        let mut next = Vec::new();
        for dir in &current {
            if *seg == "*" {
                if let Ok(rd) = fs::read_dir(dir) {
                    for e in rd.flatten() {
                        let p = e.path();
                        if p.is_dir() {
                            next.push(p);
                        }
                    }
                }
            } else {
                let p = dir.join(seg);
                if p.exists() {
                    next.push(p);
                }
            }
        }
        current = next;
    }
    current
}

fn find_rc() -> Option<PathBuf> {
    let pf86 =
        env::var("ProgramFiles(x86)").unwrap_or_else(|_| r"C:\Program Files (x86)".to_string());
    let base = PathBuf::from(pf86).join(r"Windows Kits\10\bin");
    let mut dirs = candidates_from_glob(&base, &["*", "x64"]);
    // 版本号大的优先（如 10.0.22621.0 > 10.0.19041.0）
    dirs.sort();
    for d in dirs.into_iter().rev() {
        let rc = d.join("rc.exe");
        if rc.is_file() {
            return Some(rc);
        }
    }
    None
}

fn find_cvtres_in_path() -> Option<PathBuf> {
    if let Ok(paths) = env::var("PATH") {
        for dir in env::split_paths(&paths) {
            let p = dir.join("cvtres.exe");
            if p.is_file() {
                return Some(p);
            }
        }
    }
    // VS 安装目录兜底
    for root in [
        r"C:\Program Files\Microsoft Visual Studio",
        r"C:\Program Files (x86)\Microsoft Visual Studio",
    ] {
        let hits = candidates_from_glob(
            Path::new(root),
            &[
                "*",
                "*",
                "VC",
                "Tools",
                "MSVC",
                "*",
                "bin",
                "Hostx64",
                "x64",
                "cvtres.exe",
            ],
        );
        if let Some(p) = hits.into_iter().next() {
            return Some(p);
        }
    }
    None
}

fn compile_with_rc(rc: &Path, out_dir: &Path) -> bool {
    let res = out_dir.join("resource.res");
    let obj = out_dir.join("resource.obj");

    let status = Command::new(rc)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res)
        .arg("resource.rc")
        .status();
    if !matches!(status, Ok(s) if s.success()) {
        println!("cargo:warning=rc.exe 编译 resource.rc 失败");
        return false;
    }

    let cvtres = match find_cvtres_in_path() {
        Some(c) => c,
        None => {
            println!("cargo:warning=未找到 cvtres.exe，无法转换资源对象");
            return false;
        }
    };
    let status = Command::new(&cvtres)
        .arg("/nologo")
        .arg("/machine:x64")
        .arg(format!("/out:{}", obj.display()))
        .arg(&res)
        .status();
    if !matches!(status, Ok(s) if s.success()) {
        println!("cargo:warning=cvtres 转换 resource.res 失败");
        return false;
    }

    println!("cargo:rustc-link-arg={}", obj.display());
    true
}

fn main() {
    println!("cargo:rerun-if-changed=resource.rc");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/icon.ico");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap_or_else(|_| ".".to_string()));

    // 1) windres（若 PATH 中存在）
    let obj = out_dir.join("resource_wr.o");
    let windres_ok = Command::new("windres")
        .arg("resource.rc")
        .arg("-O")
        .arg("coff")
        .arg("-o")
        .arg(&obj)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if windres_ok {
        println!("cargo:rustc-link-arg={}", obj.display());
        return;
    }

    // 2) Windows SDK rc.exe + cvtres.exe
    if let Some(rc) = find_rc() {
        if compile_with_rc(&rc, &out_dir) {
            return;
        }
    }

    println!("cargo:warning=未找到 windres/rc.exe，exe 将不包含版本资源信息");
}
