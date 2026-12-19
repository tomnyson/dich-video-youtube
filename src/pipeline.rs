//! One video end to end: download, translate, speak, assemble.

use crate::glossary::Glossary;
use crate::mix::{Clip, mux, render_timeline, write_wav};
use crate::progress::{Phase, Reporter};
use crate::subs::{Segment, build_segments, parse_json3, to_srt};
use crate::translate::Translator;
use crate::tts::{VieNeu, decode, samples_to_ms, tempo_for, trim_silence};
use crate::youtube::{Link, VideoInfo, download_captions, download_video, fetch_info, safe_name};
use anyhow::{Context, Result};
use futures::{StreamExt, stream};
use std::path::{Path, PathBuf};
use std::time::Instant;

pub struct Settings {
    /// VieNeu preset voice name, e.g. "Minh Đức".
    pub voice: String,
    pub out_dir: PathBuf,
    pub cache_dir: PathBuf,
    /// Parallel ffmpeg decodes.
    pub decode_jobs: usize,
    pub max_tempo: f64,
}

pub struct Outputs {
    pub title: String,
    pub video: PathBuf,
    pub srt_vi: PathBuf,
    pub srt_en: PathBuf,
}

/// Cancels the background video download if the job is dropped (cancelled or failed).
struct AbortOnDrop<T>(tokio::task::JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Time available to a segment: until the next one starts (or the video ends).
fn slot_ms(segments: &[Segment], i: usize, video_ms: u64) -> u64 {
    let start = segments[i].start_ms;
    let next = segments
        .get(i + 1)
        .map_or(video_ms.max(segments[i].end_ms), |n| n.start_ms);
    next.saturating_sub(start)
}

/// Load a synthesized clip, trim silence, and speed it up if it overflows its slot.
async fn fit_clip(wav: &Path, slot: u64, max_tempo: f64) -> Result<Vec<i16>> {
    let plain = trim_silence(&decode(wav, 1.0).await?);
    let tempo = tempo_for(samples_to_ms(plain.len()), slot, max_tempo);
    if tempo <= 1.001 {
        return Ok(plain);
    }
    Ok(trim_silence(&decode(wav, tempo).await?))
}

async fn speak_all(
    tts: &VieNeu,
    segments: &[Segment],
    texts: &[String],
    s: &Settings,
    info: &VideoInfo,
    dir: &Path,
    report: &Reporter,
) -> Result<Vec<Clip>> {
    let tts_dir = dir.join("tts");
    tokio::fs::create_dir_all(&tts_dir).await?;
    let wavs = tts.synth_all(&s.voice, texts, &tts_dir, report).await?;
    let mut clips: Vec<(usize, Vec<i16>)> = stream::iter(wavs.iter().enumerate())
        .map(|(i, wav)| async move {
            let slot = slot_ms(segments, i, info.duration_ms);
            Ok::<_, anyhow::Error>((i, fit_clip(wav, slot, s.max_tempo).await?))
        })
        .buffer_unordered(s.decode_jobs)
        .collect::<Vec<_>>()
        .await
        .into_iter()
        .collect::<Result<_>>()?;
    clips.sort_by_key(|(i, _)| *i);
    Ok(clips
        .into_iter()
        .map(|(i, samples)| Clip {
            start_ms: segments[i].start_ms,
            samples,
        })
        .collect())
}

/// Translations are cached per model + masked source text, so reruns are instant.
async fn translate_cached(
    t: &Translator,
    g: &Glossary,
    sources: &[String],
    dir: &Path,
    report: &Reporter,
) -> Result<Vec<String>> {
    let masked: Vec<String> = sources.iter().map(|s| g.mask(s).text).collect();
    let key = crate::tools::fnv_hex(&format!("{}\0{}", t.model(), masked.join("\n")));
    let path = dir.join(format!("vi-{key}.json"));
    if let Ok(raw) = tokio::fs::read_to_string(&path).await
        && let Ok(cached) = serde_json::from_str::<Vec<String>>(&raw)
        && cached.len() == sources.len()
    {
        report.stage(
            Phase::Translate,
            format!("Dùng bản dịch đã lưu ({} câu)", cached.len()),
        );
        report.count(Phase::Translate, cached.len(), cached.len());
        return Ok(cached);
    }
    report.stage(
        Phase::Translate,
        format!(
            "Dịch {} câu bằng {} (trên máy)...",
            sources.len(),
            t.model()
        ),
    );
    let started = Instant::now();
    let vi = t.translate_all(g, sources, report).await?;
    report.info(format!(
        "Dịch xong sau {:.0}s",
        started.elapsed().as_secs_f64()
    ));
    tokio::fs::write(&path, serde_json::to_string(&vi)?).await?;
    Ok(vi)
}

pub async fn run(
    link: &Link,
    s: &Settings,
    translator: &Translator,
    tts: &VieNeu,
    glossary: &Glossary,
    report: &Reporter,
) -> Result<Outputs> {
    let t0 = Instant::now();
    report.stage(Phase::Prepare, "Đọc thông tin video...");
    let info = fetch_info(link).await?;
    report.send(crate::progress::Event::Title(info.title.clone()));
    report.info(format!(
        "{} ({}s, phụ đề {}{})",
        info.title,
        info.duration_ms / 1000,
        info.captions.lang,
        if info.captions.auto {
            " tự động"
        } else {
            ""
        }
    ));
    let work = s.cache_dir.join(&info.id);
    tokio::fs::create_dir_all(&work)
        .await
        .context("không tạo được thư mục cache")?;
    tokio::fs::create_dir_all(&s.out_dir)
        .await
        .context("không tạo được thư mục output")?;

    let mut video_task = AbortOnDrop({
        let (link, work) = (link.clone(), work.clone());
        tokio::spawn(async move { download_video(&link, &work).await })
    });
    report.stage(Phase::Prepare, "Tải phụ đề và video...");

    let subs_path = download_captions(link, &info, &work).await?;
    let raw = tokio::fs::read_to_string(&subs_path).await?;
    let segments = build_segments(&parse_json3(&raw)?);
    anyhow::ensure!(!segments.is_empty(), "phụ đề trống, không có gì để dịch");
    let sources: Vec<String> = segments.iter().map(|seg| seg.text.clone()).collect();

    let name = safe_name(&info.title);
    let srt_en = s.out_dir.join(format!("{name}.en.srt"));
    tokio::fs::write(&srt_en, to_srt(&segments, &sources)).await?;

    let vi = translate_cached(translator, glossary, &sources, &work, report).await?;
    let srt_vi = s.out_dir.join(format!("{name}.vi.srt"));
    tokio::fs::write(&srt_vi, to_srt(&segments, &vi)).await?;

    translator.unload().await;
    report.stage(
        Phase::Speak,
        format!("Lồng tiếng VieNeu, giọng {}...", s.voice),
    );
    let started = Instant::now();
    let clips = speak_all(tts, &segments, &vi, s, &info, &work, report).await?;
    report.info(format!(
        "Lồng tiếng xong sau {:.0}s",
        started.elapsed().as_secs_f64()
    ));
    let track = render_timeline(&clips, info.duration_ms);
    let wav = work.join(format!("dub-{}.wav", crate::tools::fnv_hex(&s.voice)));
    write_wav(&wav, &track)?;

    report.stage(Phase::Assemble, "Chờ tải video xong và ghép...");
    let video_src = (&mut video_task.0)
        .await
        .context("tác vụ tải video bị dừng")??;
    let video = s.out_dir.join(format!("{name}.vi.mp4"));
    mux(&video_src, &wav, &video).await?;
    report.count(Phase::Assemble, 1, 1);
    report.info(format!("Xong sau {:.0}s", t0.elapsed().as_secs_f64()));
    Ok(Outputs {
        title: info.title,
        video,
        srt_vi,
        srt_en,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(start_ms: u64, end_ms: u64) -> Segment {
        Segment {
            start_ms,
            end_ms,
            text: "x".into(),
        }
    }

    #[test]
    fn slot_runs_to_next_segment_or_video_end() {
        let segs = [seg(0, 900), seg(1000, 1500)];
        assert_eq!(slot_ms(&segs, 0, 5000), 1000);
        assert_eq!(slot_ms(&segs, 1, 5000), 4000);
        assert_eq!(slot_ms(&segs, 1, 0), 500);
    }
}
