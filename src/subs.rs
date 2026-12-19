//! Parse YouTube json3 captions and merge them into sentence-sized segments.

use anyhow::{Context, Result};
use regex::Regex;
use serde::Deserialize;
use std::sync::LazyLock;

/// Longest time a single word is assumed to last when computing pauses.
const MAX_WORD_MS: u64 = 800;
/// Silence between words that ends a segment when captions have no punctuation.
const PAUSE_MS: u64 = 400;
/// With punctuated captions only a long silence ends a sentence early
/// (speakers pause inside sentences, e.g. while reading numbers).
const PUNCTUATED_PAUSE_MS: u64 = 2_000;
/// Captions count as punctuated with at least one sentence end per this many units.
const UNITS_PER_SENTENCE: usize = 40;
/// After this length a segment breaks at the next comma / clause boundary.
const SOFT_MAX_MS: u64 = 9_000;
/// After this length a segment breaks at the next unit, whatever it is.
const HARD_MAX_MS: u64 = 15_000;

/// One timed piece of caption text: a word (auto captions) or a cue (manual).
#[derive(Debug, Clone, PartialEq)]
pub struct Unit {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
}

/// A sentence-sized piece of speech: the unit of translation and dubbing.
#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
}

#[derive(Deserialize)]
struct Json3 {
    #[serde(default)]
    events: Vec<Event>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Event {
    t_start_ms: Option<u64>,
    d_duration_ms: Option<u64>,
    #[serde(default)]
    segs: Vec<Seg>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Seg {
    #[serde(default)]
    utf8: String,
    t_offset_ms: Option<u64>,
}

static NOISE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[[^\]]*\]|♪+|>>").expect("valid regex"));
static SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").expect("valid regex"));

/// Parse json3 text into ordered units. Rolling duplicates do not occur in json3.
pub fn parse_json3(raw: &str) -> Result<Vec<Unit>> {
    let doc: Json3 = serde_json::from_str(raw).context("phụ đề json3 không hợp lệ")?;
    let mut raw_units: Vec<(u64, u64, String)> = Vec::new();
    for ev in &doc.events {
        let start = ev.t_start_ms.unwrap_or(0);
        let ev_end = start + ev.d_duration_ms.unwrap_or(0);
        for seg in &ev.segs {
            let text = SPACES.replace_all(seg.utf8.trim(), " ").to_string();
            if text.is_empty() {
                continue;
            }
            raw_units.push((start + seg.t_offset_ms.unwrap_or(0), ev_end, text));
        }
    }
    raw_units.sort_by_key(|u| u.0);
    let units = raw_units
        .iter()
        .enumerate()
        .map(|(i, (start, ev_end, text))| {
            let next_start = raw_units.get(i + 1).map_or(*ev_end, |n| n.0);
            let end = next_start.min(*ev_end).min(start + MAX_WORD_MS).max(*start);
            Unit {
                start_ms: *start,
                end_ms: end,
                text: text.clone(),
            }
        })
        .collect();
    Ok(units)
}

fn ends_sentence(text: &str) -> bool {
    let t = text.trim_end_matches(['"', '\'', ')', '”', '’']);
    t.ends_with(['.', '?', '!', '…'])
}

fn ends_clause(text: &str) -> bool {
    text.ends_with([',', ';', ':', '-', '—'])
}

fn should_break(seg_start: u64, cur: &Unit, next: Option<&Unit>, pause_ms: u64) -> bool {
    let Some(next) = next else { return true };
    let len = cur.end_ms.saturating_sub(seg_start);
    let gap = next.start_ms.saturating_sub(cur.end_ms);
    ends_sentence(&cur.text)
        || gap >= pause_ms
        || (len >= SOFT_MAX_MS && ends_clause(&cur.text))
        || next.end_ms.saturating_sub(seg_start) > HARD_MAX_MS
}

/// Remove sound tags like [Music] and speaker marks; they are not speech.
pub fn clean_text(text: &str) -> String {
    let no_noise = NOISE.replace_all(text, " ");
    SPACES.replace_all(no_noise.trim(), " ").to_string()
}

/// Merge units into segments at sentence ends, pauses or length limits.
pub fn build_segments(units: &[Unit]) -> Vec<Segment> {
    let sentence_ends = units.iter().filter(|u| ends_sentence(&u.text)).count();
    let punctuated = sentence_ends * UNITS_PER_SENTENCE >= units.len();
    let pause_ms = if punctuated {
        PUNCTUATED_PAUSE_MS
    } else {
        PAUSE_MS
    };
    let mut out = Vec::new();
    let mut words: Vec<&str> = Vec::new();
    let mut seg_start = 0;
    for (i, unit) in units.iter().enumerate() {
        if words.is_empty() {
            seg_start = unit.start_ms;
        }
        words.push(&unit.text);
        if should_break(seg_start, unit, units.get(i + 1), pause_ms) {
            let text = clean_text(&words.join(" "));
            if !text.is_empty() {
                out.push(Segment {
                    start_ms: seg_start,
                    end_ms: unit.end_ms,
                    text,
                });
            }
            words.clear();
        }
    }
    out
}

fn srt_time(ms: u64) -> String {
    let (h, m, s, r) = (ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000);
    format!("{h:02}:{m:02}:{s:02},{r:03}")
}

/// Render segments with the given texts (same order) as SRT.
pub fn to_srt(segments: &[Segment], texts: &[String]) -> String {
    segments
        .iter()
        .zip(texts)
        .enumerate()
        .map(|(i, (seg, text))| {
            format!(
                "{}\n{} --> {}\n{}\n",
                i + 1,
                srt_time(seg.start_ms),
                srt_time(seg.end_ms),
                text
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    const AUTO: &str = r#"{"events":[
      {"tStartMs":0,"dDurationMs":9000,"id":1},
      {"tStartMs":1000,"dDurationMs":4600,"wWinId":1,"segs":[{"utf8":"Pips,"},{"utf8":" pipettes","tOffsetMs":400},{"utf8":" and","tOffsetMs":1000},{"utf8":" lots.","tOffsetMs":1200},{"utf8":" These","tOffsetMs":2200}]},
      {"tStartMs":3890,"dDurationMs":1710,"wWinId":1,"aAppend":1,"segs":[{"utf8":"\n"}]},
      {"tStartMs":3900,"dDurationMs":3700,"wWinId":1,"segs":[{"utf8":"terms"},{"utf8":" matter.","tOffsetMs":300}]},
      {"tStartMs":9000,"dDurationMs":1000,"segs":[{"utf8":"[Music]"}]}
    ]}"#;

    #[test]
    fn parses_words_without_newline_events() {
        let units = parse_json3(AUTO).unwrap();
        let texts: Vec<_> = units.iter().map(|u| u.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "Pips,", "pipettes", "and", "lots.", "These", "terms", "matter.", "[Music]"
            ]
        );
        assert_eq!(units[1].start_ms, 1400);
        assert_eq!(units[1].end_ms, 2000);
    }

    #[test]
    fn merges_into_sentences_and_drops_noise() {
        let segs = build_segments(&parse_json3(AUTO).unwrap());
        let texts: Vec<_> = segs.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(texts, ["Pips, pipettes and lots.", "These terms matter."]);
        assert_eq!(segs[0].start_ms, 1000);
        assert_eq!(segs[1].start_ms, 3200);
    }

    #[test]
    fn breaks_on_long_pause() {
        let units = vec![
            Unit {
                start_ms: 0,
                end_ms: 500,
                text: "so".into(),
            },
            Unit {
                start_ms: 2000,
                end_ms: 2500,
                text: "then".into(),
            },
        ];
        assert_eq!(build_segments(&units).len(), 2);
    }

    #[test]
    fn punctuated_captions_keep_short_pauses_inside_a_sentence() {
        let units = vec![
            Unit {
                start_ms: 0,
                end_ms: 500,
                text: "moves".into(),
            },
            Unit {
                start_ms: 1500,
                end_ms: 2000,
                text: "to 1.1029.".into(),
            },
        ];
        let segs = build_segments(&units);
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].text, "moves to 1.1029.");
    }

    #[test]
    fn hard_cap_splits_run_on_speech() {
        let units: Vec<Unit> = (0..40)
            .map(|i| Unit {
                start_ms: i * 500,
                end_ms: i * 500 + 500,
                text: "word".into(),
            })
            .collect();
        let segs = build_segments(&units);
        assert!(segs.len() >= 2);
        assert!(segs.iter().all(|s| s.end_ms - s.start_ms <= HARD_MAX_MS));
        let total: usize = segs.iter().map(|s| s.text.split(' ').count()).sum();
        assert_eq!(total, 40, "no word may be lost");
    }

    #[test]
    fn srt_format() {
        let segs = vec![Segment {
            start_ms: 3_723_004,
            end_ms: 3_724_000,
            text: "x".into(),
        }];
        assert_eq!(
            to_srt(&segs, &["xin chào".into()]),
            "1\n01:02:03,004 --> 01:02:04,000\nxin chào\n"
        );
    }
}
