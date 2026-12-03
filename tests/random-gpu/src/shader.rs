//! The check shader: `shaders/check.slang` importing `core/random/shaders/random.slang`,
//! compiled with the SDK's `slangc` when the test runs (no SPIR-V is committed, and building the
//! workspace does not need the SDK).

use crate::{Context, Outcome, fail};
use std::env;
use std::env::consts::EXE_SUFFIX;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The mirror under test.
const MIRROR: &str = include_str!("../../../core/random/shaders/random.slang");
/// The check entry point, which imports the mirror as module `random`.
const CHECK: &str = include_str!("../shaders/check.slang");
/// The first word of every SPIR-V module.
const SPIRV_MAGIC: u32 = 0x0723_0203;

/// The compute module of `check.slang` (entry point `main`), compiled in a fresh temp directory
/// that is removed afterwards, also on failure.
pub fn compile() -> Outcome<Vec<u32>> {
    let slangc = slangc()?;
    let parent = env::temp_dir();
    let dir = tempfile::Builder::new()
        .prefix("tessera-random-gpu-")
        .tempdir_in(&parent)
        .ctx(parent.display())?;
    let compiled = compile_in(&slangc, dir.path());
    let cleanup = dir.close().ctx("removing the shader working directory");
    match (compiled, cleanup) {
        (Ok(words), Ok(())) => Ok(words),
        (Err(failure), Ok(())) | (Ok(_), Err(failure)) => Err(failure),
        (Err(compile), Err(cleanup)) => fail(format!("{compile}; {cleanup}")),
    }
}

/// `$VULKAN_SDK/Bin/slangc`.
fn slangc() -> Outcome<PathBuf> {
    let Some(sdk) = env::var_os("VULKAN_SDK").filter(|s| !s.is_empty()) else {
        return fail("VULKAN_SDK is not set: slangc and the validation layer come from the SDK");
    };
    let path = PathBuf::from(sdk)
        .join("Bin")
        .join(format!("slangc{EXE_SUFFIX}"));
    if !path.is_file() {
        return fail(format!(
            "{} not found: install the Vulkan SDK",
            path.display()
        ));
    }
    Ok(path)
}

/// Writes both sources into `dir` and compiles the check module there.
fn compile_in(slangc: &Path, dir: &Path) -> Outcome<Vec<u32>> {
    let mirror = dir.join("random.slang");
    fs::write(&mirror, MIRROR).ctx(mirror.display())?;
    let check = dir.join("check.slang");
    fs::write(&check, CHECK).ctx(check.display())?;
    let output = dir.join("check.spv");
    let run = Command::new(slangc)
        .arg(&check)
        .args(["-target", "spirv", "-stage", "compute", "-entry", "main"])
        .args(["-matrix-layout-column-major", "-I"])
        .arg(dir)
        .arg("-o")
        .arg(&output)
        .output()
        .ctx(slangc.display())?;
    if !run.status.success() {
        return fail(format!(
            "slangc failed:\n{}{}",
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        ));
    }
    words(&fs::read(&output).ctx(output.display())?)
}

/// `bytes` as little-endian SPIR-V words, checked for length and magic.
fn words(bytes: &[u8]) -> Outcome<Vec<u32>> {
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return fail(format!(
            "slangc wrote {} bytes, not whole SPIR-V words",
            bytes.len()
        ));
    }
    let words: Vec<u32> = bytes
        .chunks_exact(4)
        .map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]))
        .collect();
    if words[0] != SPIRV_MAGIC {
        return fail(format!(
            "slangc output starts with {:#010x}, not SPIR-V",
            words[0]
        ));
    }
    Ok(words)
}
