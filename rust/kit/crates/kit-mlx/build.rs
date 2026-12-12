//! Links the static MLX 0.31.1 (JIT) + mlx-c 0726ca9 built by kit's `scripts/build-mlx.sh`
//! and generates the raw FFI with bindgen (research/ml-stack.md §2.3).
//!
//! Install dir: `KIT_MLX_INSTALL`, else the shared per-user cache
//! `~/Library/Caches/kit-rs/mlx-0.31.1/mlx-install` (one build for every kit checkout and app).
use std::{env, path::PathBuf};

/// Shared cache root written by `scripts/build-mlx.sh` (keep both in sync).
const CACHE_DIR: &str = "Library/Caches/kit-rs/mlx-0.31.1";

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    // crates/kit-mlx → kit repo root.
    let script = manifest.ancestors().nth(2).unwrap_or(&manifest).join("scripts/build-mlx.sh");
    println!("cargo:rerun-if-env-changed=KIT_MLX_INSTALL");
    let install = match env::var_os("KIT_MLX_INSTALL").filter(|v| !v.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => {
            println!("cargo:rerun-if-env-changed=HOME");
            let home = env::var_os("HOME").filter(|v| !v.is_empty()).unwrap_or_else(|| {
                panic!("\n\nkit-mlx: HOME is unset; set KIT_MLX_INSTALL to an mlx-install directory.\n\n")
            });
            PathBuf::from(home).join(CACHE_DIR).join("mlx-install")
        }
    };
    let lib_dir = install.join("lib");
    let header = install.join("include/mlx/c/mlx.h");
    for needed in [lib_dir.join("libmlx.a"), lib_dir.join("libmlxc.a"), header.clone()] {
        if !needed.exists() {
            panic!(
                "\n\nkit-mlx: the static MLX build is missing ({}).\n\
                 Run `{}` once (≈1 min, needs cmake + ninja; writes ~/{CACHE_DIR}/mlx-install), \
                 or point KIT_MLX_INSTALL at an existing mlx-install directory.\n\n",
                needed.display(),
                script.display()
            );
        }
    }
    println!("cargo:rerun-if-changed={}", lib_dir.join("libmlx.a").display());
    println!("cargo:rerun-if-changed={}", lib_dir.join("libmlxc.a").display());
    println!("cargo:rerun-if-changed={}", header.display());
    // build-mlx.sh's stamp, only when present: cargo reruns a build script on every build while
    // a watched path is missing, and installs built elsewhere (e.g. the Ember 2.0 checkout's
    // vendor/build/mlx-install) carry another stamp name. Any rebuild rewrites the libs above.
    let stamp = install.join(".kit-mlx-stamp");
    if stamp.exists() {
        println!("cargo:rerun-if-changed={}", stamp.display());
    }

    let bindings = bindgen::Builder::default()
        .header(header.to_str().unwrap())
        .clang_arg(format!("-I{}", install.join("include").display()))
        .allowlist_function("mlx_.*")
        .allowlist_type("mlx_.*")
        .allowlist_var("MLX_.*")
        .layout_tests(false)
        .generate()
        .expect("bindgen on mlx/c/mlx.h");
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    bindings.write_to_file(out.join("mlx_sys.rs")).unwrap();

    println!("cargo:rustc-link-search=native={}", lib_dir.display());
    println!("cargo:rustc-link-lib=static=mlxc");
    println!("cargo:rustc-link-lib=static=mlx");
    for fw in ["Metal", "Foundation", "QuartzCore", "Accelerate"] {
        println!("cargo:rustc-link-lib=framework={fw}");
    }
    println!("cargo:rustc-link-lib=c++");
    // MLX uses `__builtin_available` (device.cpp get_metal_version) → `___isPlatformVersionAtLeast`
    // from compiler-rt, which rustc's link line does not pull in by itself.
    if let Ok(out) = std::process::Command::new("cc").arg("--print-resource-dir").output()
        && out.status.success()
    {
        let dir = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim()).join("lib/darwin");
        if dir.join("libclang_rt.osx.a").exists() {
            println!("cargo:rustc-link-search=native={}", dir.display());
            println!("cargo:rustc-link-lib=static=clang_rt.osx");
        }
    }
    // Exposed to dependents as DEP_MLX_METALLIB (bundling scripts copy it to Contents/Resources).
    println!("cargo:metallib={}", lib_dir.join("mlx.metallib").display());
}
