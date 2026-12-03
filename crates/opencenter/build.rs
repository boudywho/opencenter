//! Build script: embed `opencenter.manifest` into the window binary.
//!
//! Windows reads an application manifest from the `RT_MANIFEST` resource (id 1) inside
//! the image. A `.manifest` file sitting next to the `.exe` is *not* consulted for a
//! normal launch, so the XML has to be linked in as a resource.
//!
//! How that is done depends on the toolchain:
//!
//! * **MSVC** (`link.exe`, `x86_64-pc-windows-msvc`): `link.exe` grew manifest support,
//!   so `/MANIFEST:EMBED` + `/MANIFESTINPUT:<path>` is enough.
//! * **GNU** (this project targets `x86_64-pc-windows-gnu`, linker
//!   `x86_64-w64-mingw32-gcc` → `ld`): `link.exe` flags are meaningless there — GNU
//!   `ld` treats `/MANIFEST:EMBED` as a file name and the build fails. The equivalent
//!   is to compile a one-line `.rc` that points at the manifest with `windres` into a
//!   COFF object and link that object, which is what this script does.
//!
//! Only the window binary (`opencenter`) gets it. The manifest asks for
//! `requireAdministrator`, which is exactly right for a double-clicked window and
//! exactly wrong for `opencenter-cli`: a development console tool should inherit
//! whatever token the shell already has, and demanding UAC on every `opencenter-cli
//! status` would make it unusable from a script. Set `OPENCENTER_MANIFEST_CLI=1` to
//! embed the same manifest into the console binary as well.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The window binary — the one that must not fall back to a console.
const GUI_BIN: &str = "opencenter";
/// The development console binary.
const CLI_BIN: &str = "opencenter-cli";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=opencenter.manifest");
    println!("cargo:rerun-if-env-changed=WINDRES");
    println!("cargo:rerun-if-env-changed=OPENCENTER_MANIFEST_CLI");

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let manifest = manifest_dir.join("opencenter.manifest");

    // `cargo test` and Linux development builds never link a PE image; skip the work
    // (and the windres lookup) entirely there.
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    check_manifest_version(&manifest);

    let mut bins = vec![GUI_BIN];
    if env::var("OPENCENTER_MANIFEST_CLI").as_deref() == Ok("1") {
        bins.push(CLI_BIN);
    }

    let toolchain = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if toolchain == "msvc" {
        for bin in bins {
            println!("cargo:rustc-link-arg-bin={bin}=/MANIFEST:EMBED");
            println!(
                "cargo:rustc-link-arg-bin={bin}=/MANIFESTINPUT:{}",
                manifest.display()
            );
        }
        return;
    }

    embed_with_windres(&manifest, &bins);
}

/// Compile `<manifest>` into a COFF resource object and link it into every `bin`.
fn embed_with_windres(manifest: &Path, bins: &[&str]) {
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let rc = out_dir.join("opencenter_manifest.rc");
    let obj = out_dir.join("opencenter_manifest.o");

    // windres runs the C preprocessor over the .rc, so prefer forward slashes and keep
    // the path free of quote characters (a Cargo target dir never contains one).
    let path = manifest.display().to_string().replace('\\', "/");
    if path.contains('"') {
        panic!("manifest path contains a double quote, cannot be referenced from a .rc: {path}");
    }
    // Resource type 24 is RT_MANIFEST; id 1 is the process-wide manifest.
    fs::write(&rc, format!("1 24 \"{path}\"\n")).expect("write manifest .rc");

    let windres = windres_command();
    let status = Command::new(&windres)
        .arg(&rc)
        .arg("-O")
        .arg("coff")
        .arg("-o")
        .arg(&obj)
        .status()
        .unwrap_or_else(|e| {
            panic!(
                "failed to run {windres}: {e}\n\
                 install the MinGW-w64 binutils for this target, or point WINDRES at a working \
                 `windres` binary"
            )
        });
    if !status.success() {
        panic!("{windres} failed with {status} while embedding {}", manifest.display());
    }

    for bin in bins {
        println!("cargo:rustc-link-arg-bin={bin}={}", obj.display());
    }
}

/// `WINDRES` if set, else the conventional MinGW-w64 cross prefix for the target arch.
fn windres_command() -> String {
    if let Ok(explicit) = env::var("WINDRES") {
        if !explicit.is_empty() {
            return explicit;
        }
    }
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let prefix = match arch.as_str() {
        "x86_64" => "x86_64-w64-mingw32",
        "x86" => "i686-w64-mingw32",
        "aarch64" => "aarch64-w64-mingw32",
        // Unknown arch: fall back to whatever `windres` is on PATH.
        _ => return "windres".to_string(),
    };
    format!("{prefix}-windres")
}

/// Warn (do not fail) when the manifest's `assemblyIdentity` version drifted from the
/// crate version. The assembly cache keys on that number, so a stale one is a real,
/// if quiet, bug.
fn check_manifest_version(manifest: &Path) {
    let Ok(text) = fs::read_to_string(manifest) else {
        println!(
            "cargo:warning=cannot read {}, the window binary will be built without a manifest",
            manifest.display()
        );
        return;
    };
    let declared = text
        .split_once("name=\"OpenCenter\"")
        .and_then(|(_, rest)| rest.split_once("version=\""))
        .and_then(|(_, rest)| rest.split_once('"'))
        .map(|(v, _)| v.to_string());
    let pkg = env::var("CARGO_PKG_VERSION").unwrap_or_default();
    let expected = format!("{pkg}.0");
    match declared {
        Some(v) if v != expected => println!(
            "cargo:warning=opencenter.manifest assemblyIdentity version is {v}, Cargo.toml says {pkg} (expected {expected})"
        ),
        Some(_) => {}
        None => println!(
            "cargo:warning=opencenter.manifest has no assemblyIdentity version; the assembly cache will not track releases"
        ),
    }
}
