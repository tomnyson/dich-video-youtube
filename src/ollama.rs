//! Make sure a local Ollama server is up (with parallel slots) and the model is present.

use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::process::Stdio;
use std::time::Duration;

const START_WAIT: Duration = Duration::from_secs(30);

pub fn base_url() -> String {
    match std::env::var("OLLAMA_HOST") {
        Ok(h) if h.starts_with("http") => h,
        Ok(h) if !h.is_empty() => format!("http://{h}"),
        _ => "http://127.0.0.1:11434".to_string(),
    }
}

async fn is_up(http: &reqwest::Client, base: &str) -> bool {
    http.get(format!("{base}/api/version"))
        .send()
        .await
        .is_ok_and(|r| r.status().is_success())
}

/// Start `ollama serve` in the background when no server answers.
/// It gets `parallel` slots so several sentences are translated at once.
pub async fn ensure_server(
    base: &str,
    parallel: usize,
    report: &crate::progress::Reporter,
) -> Result<()> {
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()?;
    if is_up(&http, base).await {
        return Ok(());
    }
    crate::tools::require("ollama", "brew install ollama")?;
    report.info(format!("Khởi động Ollama (song song {parallel} luồng)..."));
    std::process::Command::new("ollama")
        .arg("serve")
        .env("OLLAMA_NUM_PARALLEL", parallel.to_string())
        .env("OLLAMA_FLASH_ATTENTION", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("không chạy được `ollama serve`")?;
    let deadline = tokio::time::Instant::now() + START_WAIT;
    while tokio::time::Instant::now() < deadline {
        if is_up(&http, base).await {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    bail!(
        "Ollama không khởi động được trong {}s",
        START_WAIT.as_secs()
    )
}

fn has_model(tags: &Value, model: &str) -> bool {
    let wanted = if model.contains(':') {
        model.to_string()
    } else {
        format!("{model}:latest")
    };
    tags["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m["name"].as_str())
        .any(|name| name == wanted)
}

/// Download the model once (shows ollama's own progress bar).
pub async fn ensure_model(
    base: &str,
    model: &str,
    report: &crate::progress::Reporter,
) -> Result<()> {
    let tags: Value = reqwest::get(format!("{base}/api/tags"))
        .await
        .context("không đọc được danh sách model Ollama")?
        .json()
        .await?;
    if has_model(&tags, model) {
        return Ok(());
    }
    report.info(format!("Tải model {model} (chỉ lần đầu, có thể vài GB)..."));
    let status = tokio::process::Command::new("ollama")
        .args(["pull", model])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .context("không chạy được `ollama pull`")?;
    if !status.success() {
        bail!("tải model {model} thất bại");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn model_match_handles_latest_tag() {
        let tags = json!({"models": [{"name": "qwen2.5:7b"}, {"name": "gemma3:latest"}]});
        assert!(has_model(&tags, "qwen2.5:7b"));
        assert!(has_model(&tags, "gemma3"));
        assert!(!has_model(&tags, "qwen2.5:14b"));
    }
}
