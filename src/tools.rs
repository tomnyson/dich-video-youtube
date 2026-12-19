//! Small helpers: locating external programs, stable hashing, running commands.

use anyhow::{Context, Result, bail};
use std::path::PathBuf;
use tokio::process::Command;

/// Find an executable on PATH.
pub fn find_program(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|p| p.is_file())
}

/// Fail early with an install hint when a required program is missing.
pub fn require(name: &str, hint: &str) -> Result<()> {
    match find_program(name) {
        Some(_) => Ok(()),
        None => bail!("thiếu chương trình `{name}`. Cài bằng: {hint}"),
    }
}

/// FNV-1a 64-bit as hex: stable across runs and Rust versions (cache keys).
pub fn fnv_hex(text: &str) -> String {
    let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    });
    format!("{hash:016x}")
}

/// Run a command, returning stdout; on failure include the tail of stderr.
pub async fn run_capture(cmd: &mut Command, what: &str) -> Result<String> {
    let out = cmd
        .kill_on_drop(true)
        .output()
        .await
        .with_context(|| format!("không chạy được {what}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let tail: Vec<&str> = err.lines().rev().take(3).collect();
        bail!(
            "{what} lỗi: {}",
            tail.into_iter().rev().collect::<Vec<_>>().join(" | ")
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv_is_stable() {
        assert_eq!(fnv_hex(""), "cbf29ce484222325");
        assert_eq!(fnv_hex("a"), "af63dc4c8601ec8c");
        assert_ne!(fnv_hex("ab"), fnv_hex("ba"));
    }
}
