//! Lay dubbed clips on a timeline, write the WAV, and mux it with the silent video.

use crate::tts::{SAMPLE_RATE, ms_to_samples};
use anyhow::{Context, Result};
use std::path::Path;
use tokio::process::Command;

/// Gap kept between two clips when one has to be pushed later.
const MIN_GAP_MS: u64 = 80;

/// A synthesized clip and the time its sentence starts in the original video.
pub struct Clip {
    pub start_ms: u64,
    pub samples: Vec<i16>,
}

/// Place clips in order. A clip never overlaps the previous one: if it would,
/// it starts right after it. Nothing is cut, so no speech is lost.
pub fn render_timeline(clips: &[Clip], min_total_ms: u64) -> Vec<i16> {
    let gap = ms_to_samples(MIN_GAP_MS);
    let mut placed = Vec::with_capacity(clips.len());
    let mut cursor = 0usize;
    for clip in clips {
        let start = ms_to_samples(clip.start_ms).max(cursor);
        placed.push(start);
        cursor = start + clip.samples.len() + gap;
    }
    let end = placed
        .iter()
        .zip(clips)
        .map(|(s, c)| s + c.samples.len())
        .max()
        .unwrap_or(0)
        .max(ms_to_samples(min_total_ms));
    let mut track = vec![0i16; end];
    for (start, clip) in placed.iter().zip(clips) {
        track[*start..*start + clip.samples.len()].copy_from_slice(&clip.samples);
    }
    track
}

pub fn write_wav(path: &Path, samples: &[i16]) -> Result<()> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: SAMPLE_RATE,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(path, spec)
        .with_context(|| format!("không tạo được {}", path.display()))?;
    let mut sink = writer.get_i16_writer(samples.len() as u32);
    samples.iter().for_each(|s| sink.write_sample(*s));
    sink.flush()?;
    writer.finalize()?;
    Ok(())
}

/// Copy the video stream untouched and use only the Vietnamese track as audio.
pub async fn mux(video: &Path, wav: &Path, out: &Path) -> Result<()> {
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-y", "-v", "error", "-i"])
        .arg(video)
        .arg("-i")
        .arg(wav)
        .args([
            "-map", "0:v:0", "-map", "1:a:0", "-c:v", "copy", "-c:a", "aac", "-b:a", "160k",
        ])
        .args(["-metadata:s:a:0", "language=vie", "-movflags", "+faststart"])
        .arg(out);
    crate::tools::run_capture(&mut cmd, "ffmpeg ghép video")
        .await
        .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(start_ms: u64, len_ms: u64) -> Clip {
        Clip {
            start_ms,
            samples: vec![1; ms_to_samples(len_ms)],
        }
    }

    #[test]
    fn places_clips_at_their_start() {
        let track = render_timeline(&[clip(0, 100), clip(1000, 100)], 2000);
        assert_eq!(track.len(), ms_to_samples(2000));
        assert_eq!(track[ms_to_samples(1000)], 1);
        assert_eq!(track[ms_to_samples(500)], 0);
    }

    #[test]
    fn overflowing_clip_is_pushed_not_cut() {
        let clips = [clip(0, 1500), clip(1000, 500)];
        let track = render_timeline(&clips, 0);
        let voiced = track.iter().filter(|s| **s == 1).count();
        assert_eq!(voiced, ms_to_samples(1500) + ms_to_samples(500));
        assert_eq!(track.len(), ms_to_samples(1500 + MIN_GAP_MS + 500));
    }
}
