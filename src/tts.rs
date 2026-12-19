//! Vietnamese speech with VieNeu-TTS (offline), plus decoding, silence trim and speed fitting.

use crate::progress::{Phase, Reporter};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

pub const SAMPLE_RATE: u32 = 24_000;
const SILENCE_LEVEL: i16 = 300;
const EDGE_PAD_MS: u64 = 40;
const WORKER_SOURCE: &str = include_str!("vieneu_worker.py");
const SETUP_HINT: &str = "chạy ./setup-tts.sh hoặc đặt biến VIENEU_PYTHON=<python có cài vieneu>";

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Voice {
    /// Giọng nam (VieNeu "Minh Đức")
    Nam,
    /// Giọng nữ (VieNeu "Mai Anh")
    Nu,
}

impl Voice {
    pub fn preset(self) -> &'static str {
        match self {
            Voice::Nam => "Minh Đức",
            Voice::Nu => "Mai Anh",
        }
    }
}

/// A VieNeu v3 Turbo preset voice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Preset {
    pub name: &'static str,
    pub male: bool,
    /// Accent region: Bắc / Trung / Nam.
    pub region: &'static str,
}

const fn preset(name: &'static str, male: bool, region: &'static str) -> Preset {
    Preset { name, male, region }
}

/// Preset voices shipped with vieneu 3.8 (assets/voices_v3_turbo.json).
pub const PRESETS: &[Preset] = &[
    preset("Mai Anh", false, "Bắc"),
    preset("Minh Đức", true, "Bắc"),
    preset("Trúc Ly", false, "Bắc"),
    preset("Ngọc Huyền", false, "Bắc"),
    preset("Ngọc Linh", false, "Bắc"),
    preset("Đoan Trang", false, "Bắc"),
    preset("Quỳnh Anh", false, "Bắc"),
    preset("Ngọc Trân", false, "Trung"),
    preset("Thùy Dung", false, "Nam"),
    preset("Thục Đoan", false, "Nam"),
    preset("Mỹ Duyên", false, "Nam"),
    preset("Kim Thanh", false, "Nam"),
    preset("Anh Khôi", true, "Bắc"),
    preset("Minh Quân Pro", true, "Bắc"),
    preset("Thiền Tâm Đức", true, "Bắc"),
    preset("Phạm Tuyên", true, "Bắc"),
    preset("Xuân Vĩnh", true, "Bắc"),
    preset("Thanh Bình", true, "Bắc"),
    preset("Mạnh Dũng", true, "Bắc"),
    preset("Adam bựa", true, "Bắc"),
    preset("Quang Sơn", true, "Trung"),
    preset("Thái Sơn", true, "Nam"),
    preset("Minh Triết", true, "Nam"),
    preset("Đức Trí", true, "Nam"),
    preset("Adam", true, "Nam"),
];

/// VieNeu runs in its own Python venv; this finds that Python.
#[derive(Debug, Clone)]
pub struct VieNeu {
    python: PathBuf,
    device: String,
    batch: usize,
}

fn candidate_pythons() -> Vec<PathBuf> {
    let from_env = std::env::var_os("VIENEU_PYTHON").map(PathBuf::from);
    let next_to_exe = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .into_iter()
        .flat_map(|dir| {
            [
                dir.join(".venv-tts/bin/python"),
                dir.join("../../.venv-tts/bin/python"),
            ]
        });
    from_env
        .into_iter()
        .chain([PathBuf::from(".venv-tts/bin/python")])
        .chain(next_to_exe)
        .collect()
}

impl VieNeu {
    pub fn locate(device: &str, batch: usize) -> Result<Self> {
        let python = candidate_pythons()
            .into_iter()
            .find(|p| p.is_file())
            .with_context(|| format!("không tìm thấy Python của VieNeu-TTS: {SETUP_HINT}"))?;
        let ok = std::process::Command::new(&python)
            .args(["-c", "import vieneu"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            bail!("{} chưa cài vieneu: {SETUP_HINT}", python.display());
        }
        Ok(Self {
            python,
            device: device.to_string(),
            batch,
        })
    }

    /// Synthesize every text to a WAV in `cache_dir` (cached by voice + text).
    /// Returns the WAV paths in the same order as `texts`.
    pub async fn synth_all(
        &self,
        voice: &str,
        texts: &[String],
        cache_dir: &Path,
        report: &Reporter,
    ) -> Result<Vec<PathBuf>> {
        let outs: Vec<PathBuf> = texts
            .iter()
            .map(|t| {
                cache_dir.join(format!(
                    "{}.wav",
                    crate::tools::fnv_hex(&format!("{voice}\0{t}"))
                ))
            })
            .collect();
        let items: Vec<Value> = texts
            .iter()
            .zip(&outs)
            .map(|(text, out)| json!({ "text": text, "out": out.to_string_lossy() }))
            .collect();
        let job =
            json!({ "voice": voice, "device": self.device, "batch": self.batch, "items": items });
        let script = cache_dir.join("vieneu_worker.py");
        tokio::fs::write(&script, WORKER_SOURCE).await?;
        self.run_worker(&script, &job, report).await?;
        if let Some(missing) = outs.iter().find(|p| !p.is_file()) {
            bail!("VieNeu không tạo được {}", missing.display());
        }
        Ok(outs)
    }

    async fn run_worker(&self, script: &Path, job: &Value, report: &Reporter) -> Result<()> {
        let mut child = Command::new(&self.python)
            .arg("-I")
            .arg(script)
            .env("PYTHONWARNINGS", "ignore")
            .env("TOKENIZERS_PARALLELISM", "false")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .context("không chạy được VieNeu-TTS")?;
        let mut stdin = child
            .stdin
            .take()
            .context("không mở được stdin của VieNeu")?;
        stdin.write_all(job.to_string().as_bytes()).await?;
        drop(stdin);
        let stderr = child
            .stderr
            .take()
            .context("không mở được stderr của VieNeu")?;
        let err_task = tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            let mut tail: Vec<String> = Vec::new();
            while let Ok(Some(line)) = lines.next_line().await {
                tail.push(line);
                if tail.len() > 5 {
                    tail.remove(0);
                }
            }
            tail.join(" | ")
        });
        let stdout = child
            .stdout
            .take()
            .context("không mở được stdout của VieNeu")?;
        let mut lines = BufReader::new(stdout).lines();
        let mut summary = String::new();
        while let Some(line) = lines.next_line().await? {
            match line.strip_prefix("DONE ").and_then(parse_done) {
                Some((done, total)) => report.count(Phase::Speak, done, total),
                None => summary = line,
            }
        }
        let status = child.wait().await?;
        let err_tail = err_task.await.unwrap_or_default();
        if !status.success() {
            bail!("VieNeu lỗi: {} {}", summary, err_tail);
        }
        Ok(())
    }
}

/// Parse the worker's "DONE <n> <total>" payload.
fn parse_done(payload: &str) -> Option<(usize, usize)> {
    let (done, total) = payload.trim().split_once(' ')?;
    Some((done.parse().ok()?, total.parse().ok()?))
}

/// Decode audio to mono 24 kHz i16, optionally speeding it up with ffmpeg atempo.
pub async fn decode(path: &Path, tempo: f64) -> Result<Vec<i16>> {
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-v", "error", "-i"]).arg(path);
    if tempo > 1.001 {
        cmd.args(["-af", &format!("atempo={tempo:.4}")]);
    }
    let output = cmd
        .args([
            "-f",
            "s16le",
            "-ac",
            "1",
            "-ar",
            &SAMPLE_RATE.to_string(),
            "-",
        ])
        .kill_on_drop(true)
        .output()
        .await
        .context("không chạy được ffmpeg")?;
    if !output.status.success() {
        bail!(
            "ffmpeg giải mã lỗi: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(output
        .stdout
        .chunks_exact(2)
        .map(|b| i16::from_le_bytes([b[0], b[1]]))
        .collect())
}

pub fn ms_to_samples(ms: u64) -> usize {
    (ms * u64::from(SAMPLE_RATE) / 1000) as usize
}

pub fn samples_to_ms(n: usize) -> u64 {
    n as u64 * 1000 / u64::from(SAMPLE_RATE)
}

/// Cut leading/trailing silence, keeping a short pad so words are not clipped.
pub fn trim_silence(samples: &[i16]) -> Vec<i16> {
    let loud = |s: &i16| s.unsigned_abs() > SILENCE_LEVEL.unsigned_abs();
    let (Some(first), Some(last)) = (
        samples.iter().position(loud),
        samples.iter().rposition(loud),
    ) else {
        return Vec::new();
    };
    let pad = ms_to_samples(EDGE_PAD_MS);
    let start = first.saturating_sub(pad);
    let end = (last + pad + 1).min(samples.len());
    samples[start..end].to_vec()
}

/// Speed-up factor so a clip fits its slot, never slower than 1.0 nor faster than `max`.
pub fn tempo_for(clip_ms: u64, slot_ms: u64, max: f64) -> f64 {
    if slot_ms == 0 || clip_ms <= slot_ms {
        return 1.0;
    }
    (clip_ms as f64 / slot_ms as f64).min(max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tempo_only_speeds_up_and_is_capped() {
        assert_eq!(tempo_for(1000, 2000, 1.5), 1.0);
        assert_eq!(tempo_for(2400, 2000, 1.5), 1.2);
        assert_eq!(tempo_for(5000, 2000, 1.5), 1.5);
        assert_eq!(tempo_for(5000, 0, 1.5), 1.0);
    }

    #[test]
    fn trims_silence_keeps_pad() {
        let pad = ms_to_samples(EDGE_PAD_MS);
        let mut s = vec![0i16; 5000];
        s[2000] = 5000;
        s[3000] = -5000;
        let t = trim_silence(&s);
        assert_eq!(t.len(), 1001 + 2 * pad);
        assert_eq!(t[pad], 5000);
    }

    #[test]
    fn all_silence_trims_to_empty() {
        assert!(trim_silence(&[0, 10, -10]).is_empty());
    }

    #[test]
    fn sample_conversions_round_trip() {
        assert_eq!(ms_to_samples(1000), 24_000);
        assert_eq!(samples_to_ms(48_000), 2000);
    }

    #[test]
    fn parses_worker_progress() {
        assert_eq!(parse_done("3 21"), Some((3, 21)));
        assert_eq!(parse_done("x"), None);
    }

    #[test]
    fn voices_map_to_presets() {
        assert_eq!(Voice::Nam.preset(), "Minh Đức");
        assert_eq!(Voice::Nu.preset(), "Mai Anh");
        assert_eq!(PRESETS.len(), 25);
        let find = |n: &str| PRESETS.iter().find(|p| p.name == n).copied();
        assert!(find(Voice::Nam.preset()).is_some_and(|p| p.male));
        assert!(find(Voice::Nu.preset()).is_some_and(|p| !p.male));
    }
}
