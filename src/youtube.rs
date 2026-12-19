//! YouTube access through yt-dlp: link check, metadata, silent video and English captions.

use crate::tools::run_capture;
use anyhow::{Context, Result, bail};
use regex::Regex;
use serde::Deserialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use tokio::process::Command;

static YT_LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^https?://(?:www\.|m\.|music\.)?(?:youtube\.com/(?:watch\?|shorts/|live/|embed/)|youtu\.be/)\S+$")
        .expect("valid regex")
});

/// Video stream only (audio is replaced anyway); H.264 first for compatibility.
const VIDEO_FORMAT: &str = "bv*[vcodec^=avc1]/bv*[ext=mp4]/bv*/b";

/// A validated YouTube link.
#[derive(Debug, Clone, PartialEq)]
pub struct Link(String);

impl Link {
    pub fn parse(input: &str) -> Result<Self> {
        let trimmed = input.trim().trim_matches(['"', '\'', '<', '>']);
        if !YT_LINK.is_match(trimmed) {
            bail!("link không phải video YouTube: {trimmed}");
        }
        Ok(Self(trimmed.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Deserialize)]
struct RawInfo {
    id: String,
    title: String,
    duration: Option<f64>,
    #[serde(default)]
    subtitles: HashMap<String, serde_json::Value>,
    #[serde(default)]
    automatic_captions: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Captions {
    pub lang: String,
    pub auto: bool,
}

#[derive(Debug, Clone)]
pub struct VideoInfo {
    pub id: String,
    pub title: String,
    pub duration_ms: u64,
    pub captions: Captions,
}

/// Prefer human-made English subtitles; fall back to YouTube's English auto captions.
fn pick_captions(manual: &[&str], auto: &[&str]) -> Option<Captions> {
    let manual_pick = manual.iter().find(|l| **l == "en").or_else(|| {
        manual
            .iter()
            .find(|l| l.starts_with("en-") || l.starts_with("en_"))
    });
    if let Some(lang) = manual_pick {
        return Some(Captions {
            lang: lang.to_string(),
            auto: false,
        });
    }
    ["en-orig", "en"]
        .iter()
        .find(|want| auto.contains(want))
        .map(|lang| Captions {
            lang: lang.to_string(),
            auto: true,
        })
}

pub async fn fetch_info(link: &Link) -> Result<VideoInfo> {
    let json = run_capture(
        Command::new("yt-dlp")
            .args(["-J", "--skip-download", "--no-playlist", "--no-warnings"])
            .arg(link.as_str()),
        "yt-dlp đọc thông tin video",
    )
    .await?;
    let raw: RawInfo = serde_json::from_str(&json).context("yt-dlp trả về dữ liệu lạ")?;
    let manual: Vec<&str> = raw.subtitles.keys().map(String::as_str).collect();
    let auto: Vec<&str> = raw.automatic_captions.keys().map(String::as_str).collect();
    let captions = pick_captions(&manual, &auto)
        .context("video không có phụ đề tiếng Anh (kể cả tự động), chưa dịch được")?;
    Ok(VideoInfo {
        id: raw.id,
        title: raw.title,
        duration_ms: (raw.duration.unwrap_or(0.0) * 1000.0) as u64,
        captions,
    })
}

fn find_with_prefix(dir: &Path, prefix: &str, ext: Option<&str>) -> Option<PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            name.starts_with(prefix)
                && !name.ends_with(".part")
                && !name.ends_with(".ytdl")
                && !name.contains(".temp.")
                && ext.is_none_or(|x| name.ends_with(x))
        })
}

/// Download the English caption track as json3 into `dir` (cached).
pub async fn download_captions(link: &Link, info: &VideoInfo, dir: &Path) -> Result<PathBuf> {
    if let Some(found) = find_with_prefix(dir, "subs.", Some(".json3")) {
        return Ok(found);
    }
    let flag = if info.captions.auto {
        "--write-auto-subs"
    } else {
        "--write-subs"
    };
    run_capture(
        Command::new("yt-dlp")
            .args([
                "--skip-download",
                "--no-playlist",
                "--no-warnings",
                flag,
                "--sub-format",
                "json3",
            ])
            .args(["--sub-langs", &info.captions.lang, "-o"])
            .arg(dir.join("subs"))
            .arg(link.as_str()),
        "yt-dlp tải phụ đề",
    )
    .await?;
    find_with_prefix(dir, "subs.", Some(".json3")).context("yt-dlp không tạo ra file phụ đề")
}

/// Download the picture-only stream into `dir` (cached).
pub async fn download_video(link: &Link, dir: &Path) -> Result<PathBuf> {
    if let Some(found) = find_with_prefix(dir, "video.", None) {
        return Ok(found);
    }
    run_capture(
        Command::new("yt-dlp")
            .args([
                "-q",
                "--no-playlist",
                "--no-warnings",
                "-N",
                "8",
                "-f",
                VIDEO_FORMAT,
                "-o",
            ])
            .arg(dir.join("video.%(ext)s"))
            .arg(link.as_str()),
        "yt-dlp tải video",
    )
    .await?;
    find_with_prefix(dir, "video.", None).context("yt-dlp không tạo ra file video")
}

/// File-name-safe version of a title.
pub fn safe_name(title: &str) -> String {
    let cleaned: String = title
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || " -_.()".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    let short: String = trimmed.chars().take(100).collect();
    if short.is_empty() {
        "video".to_string()
    } else {
        short
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_common_youtube_links() {
        for ok in [
            "https://www.youtube.com/watch?v=D1YjpXDAG-c",
            " https://youtu.be/D1YjpXDAG-c?si=abc \n",
            "https://m.youtube.com/watch?v=x&list=y",
            "https://www.youtube.com/shorts/abc123",
        ] {
            assert!(Link::parse(ok).is_ok(), "{ok}");
        }
    }

    #[test]
    fn rejects_non_youtube() {
        for bad in [
            "",
            "hello",
            "https://vimeo.com/1",
            "https://youtube.com.evil.com/watch?v=1",
            "file:///etc/passwd",
        ] {
            assert!(Link::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn caption_choice_prefers_manual_then_orig() {
        assert_eq!(
            pick_captions(&["fr", "en-GB"], &["en"]).unwrap(),
            Captions {
                lang: "en-GB".into(),
                auto: false
            }
        );
        assert_eq!(
            pick_captions(&[], &["en", "en-orig", "vi"]).unwrap(),
            Captions {
                lang: "en-orig".into(),
                auto: true
            }
        );
        assert!(pick_captions(&["fr"], &["vi"]).is_none());
    }

    #[test]
    fn safe_name_strips_path_chars() {
        assert_eq!(safe_name("a/b:c? Forex"), "a_b_c_ Forex");
        assert_eq!(safe_name("///"), "___");
        assert_eq!(safe_name(""), "video");
    }
}
