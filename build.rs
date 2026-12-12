use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/app-icon.ico");
    println!("cargo:rerun-if-env-changed=RC");
    println!("cargo:rerun-if-env-changed=WINDRES");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR 未设置"));
    let manifest_dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR 未设置"));
    let ico = manifest_dir.join("assets").join("app-icon.ico");
    if !ico.is_file() {
        println!(
            "cargo:warning=未找到图标源 {}, 本次构建不会嵌入 exe 图标",
            ico.display()
        );
        return;
    }

    let rc_file = out_dir.join("app-icon.rc");
    let ico_in_rc = ico.to_string_lossy().replace('\\', "/");
    let rc_body = format!("1 ICON \"{}\"\n", ico_in_rc);
    if let Err(err) = fs::write(&rc_file, rc_body) {
        println!(
            "cargo:warning=写入资源脚本 {} 失败: {}, 本次构建不会嵌入 exe 图标",
            rc_file.display(),
            err
        );
        return;
    }

    let msvc = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default() == "msvc";
    let out_file = if msvc {
        out_dir.join("app-icon.res")
    } else {
        out_dir.join("app-icon.o")
    };

    let compiler = if msvc { find_rc() } else { find_windres() };
    let compiler = match compiler {
        Some(path) => path,
        None => {
            println!(
                "cargo:warning=未找到资源编译器 ({}), 本次构建不会嵌入 exe 图标",
                if msvc { "rc.exe" } else { "windres.exe" }
            );
            return;
        }
    };

    let mut cmd = Command::new(&compiler);
    if msvc {
        cmd.arg("/nologo")
            .arg("/c")
            .arg("65001")
            .arg("/l")
            .arg("0x409")
            .arg("/fo")
            .arg(&out_file)
            .arg(&rc_file);
    } else {
        cmd.arg("-O")
            .arg("coff")
            .arg("-i")
            .arg(&rc_file)
            .arg("-o")
            .arg(&out_file);
    }

    let output = match cmd.output() {
        Ok(output) => output,
        Err(err) => {
            println!(
                "cargo:warning=执行 {} 失败: {}, 本次构建不会嵌入 exe 图标",
                compiler.display(),
                err
            );
            return;
        }
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        println!(
            "cargo:warning=资源编译失败 ({}): {}{}",
            compiler.display(),
            stdout.trim(),
            stderr.trim()
        );
        return;
    }

    println!("cargo:rustc-link-arg-bins={}", out_file.display());
}

fn find_rc() -> Option<PathBuf> {
    if let Some(path) = env::var_os("RC") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    if let Some(path) = which(&["rc.exe", "rc"]) {
        return Some(path);
    }
    let mut candidates = Vec::new();
    if let Some(base) = env::var_os("ProgramFiles(x86)").or_else(|| env::var_os("ProgramFiles")) {
        let kits = PathBuf::from(base).join("Windows Kits");
        candidates.push(kits.join("8.1").join("bin").join("x64").join("rc.exe"));
        let bin = kits.join("10").join("bin");
        if let Ok(entries) = fs::read_dir(&bin) {
            let mut versions: Vec<(u64, u64, u64, PathBuf)> = entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.is_dir())
                .filter_map(|path| {
                    let name = path.file_name()?.to_str()?.to_string();
                    Some((version_key(&name), path))
                })
                .map(|((a, b, c), path)| (a, b, c, path))
                .collect();
            versions.sort_by(|left, right| right.cmp(left));
            for (_, _, _, dir) in versions {
                candidates.push(dir.join("x64").join("rc.exe"));
            }
        }
    }
    candidates.into_iter().find(|path| path.is_file())
}

fn find_windres() -> Option<PathBuf> {
    if let Some(path) = env::var_os("WINDRES") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    let names = [
        "windres.exe",
        "windres",
        "x86_64-w64-mingw32-windres.exe",
        "x86_64-w64-mingw32-windres",
    ];
    if let Some(path) = which(&names) {
        return Some(path);
    }
    if let Some(bin) = env::var_os("WDK_BIN") {
        let bin = PathBuf::from(bin);
        for name in names {
            let path = bin.join(name);
            if path.is_file() {
                return Some(path);
            }
        }
    }
    if let Some(linker) = env::var_os("CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER") {
        if let Some(dir) = PathBuf::from(linker).parent().map(Path::to_path_buf) {
            for name in names {
                let path = dir.join(name);
                if path.is_file() {
                    return Some(path);
                }
            }
        }
    }
    None
}

fn which(names: &[&str]) -> Option<PathBuf> {
    let path = env::var_os("PATH")?;
    for dir in env::split_paths(&path) {
        for name in names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn version_key(name: &str) -> (u64, u64, u64) {
    let mut parts = name.split('.').map(|part| part.parse::<u64>().unwrap_or(0));
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    )
}