//! Local English→Vietnamese translation through an Ollama model, with Forex terms protected.

use crate::glossary::{Glossary, Masked, unmask};
use crate::progress::{Phase, Reporter};
use anyhow::{Context, Result, bail};
use futures::{StreamExt, stream};
use regex::Regex;
use serde_json::{Value, json};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

/// Lines per request: small batches keep every parallel slot of the server busy.
const BATCH: usize = 4;
const ATTEMPTS: usize = 3;
const UNLOAD_WAIT: Duration = Duration::from_secs(20);

/// Vietnamese glosses a model sometimes adds next to a kept term ("cặp currency pair").
/// Removing them undoes an addition; the term itself already carries the meaning.
static GLOSS_DOUBLES: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    [
        (r"(?i)\bcặp\s+(currency\s+pairs?)\b", "$1"),
        (r"(?i)\bcặp\s+tiền(?:\s+tệ)?\s+(currency\s+pairs?)\b", "$1"),
        (
            r"(?i)\b(currency\s+pairs?)\s+\(?cặp\s+tiền(?:\s+tệ)?\)?",
            "$1",
        ),
        (r"(?i)\bnhà\s+môi\s+giới\s+(brokers?)\b", "$1"),
        (r"(?i)\bđòn\s+bẩy\s+(leverage)\b", "$1"),
    ]
    .into_iter()
    .map(|(p, r)| (Regex::new(p).expect("valid regex"), r))
    .collect()
});

/// Drop Vietnamese glosses duplicated next to an English term.
fn remove_gloss_doubles(text: &str) -> String {
    GLOSS_DOUBLES
        .iter()
        .fold(text.to_string(), |acc, (re, rep)| {
            re.replace_all(&acc, *rep).into_owned()
        })
}

const SYSTEM_PROMPT: &str = "Bạn là biên dịch viên chuyên nghiệp Anh→Việt chuyên về Forex và trading. \
Dịch TỪNG dòng trong mảng \"lines\" sang tiếng Việt tự nhiên, đầy đủ, đúng nghĩa. \
Tuyệt đối không thêm, không bớt, không tóm tắt, không giải thích, không gộp hay tách dòng. \
Giữ NGUYÊN mọi đoạn trong thẻ <tN>...</tN>: giữ cả thẻ và chữ tiếng Anh bên trong, không dịch, \
đặt vào đúng vị trí ngữ pháp trong câu tiếng Việt. Thẻ đã thay cho thuật ngữ: KHÔNG viết thêm \
nghĩa tiếng Việt của thuật ngữ bên cạnh thẻ. Mọi chữ ngoài thẻ phải là tiếng Việt, \
không để nguyên tiếng Anh, không dùng tiếng Trung. Giữ nguyên số, ký hiệu, tên riêng, tên website. \
Trả về JSON {\"lines\": [...]} có đúng số phần tử như đầu vào, cùng thứ tự.";

const CHUNK_PROMPT: &str = "Dịch đoạn tiếng Anh sau sang tiếng Việt, đúng nghĩa, không thêm bớt. \
Đây là một phần của câu nên giữ dạng phần câu. Trả về JSON {\"lines\": [bản dịch]}.";

pub struct Translator {
    http: reqwest::Client,
    base_url: String,
    model: String,
    jobs: usize,
}

fn lines_schema() -> Value {
    json!({
        "type": "object",
        "properties": { "lines": { "type": "array", "items": { "type": "string" } } },
        "required": ["lines"]
    })
}

/// Reject output that is empty or suspiciously short (a sign of summarizing or skipping).
fn looks_complete(source: &str, translated: &str) -> bool {
    let src = source.chars().filter(|c| c.is_alphanumeric()).count();
    let out = translated.chars().filter(|c| c.is_alphanumeric()).count();
    out > 0 && (src < 24 || out * 2 >= src)
}

const VIET_LETTERS: &str = "ăâđêôơưàáảãạằắẳẵặầấẩẫậèéẻẽẹềếểễệìíỉĩịòóỏõọồốổỗộờớởỡợùúủũụừứửữựỳýỷỹỵ";
/// Words of English outside terms beyond which a line counts as untranslated.
const MIN_WORDS_FOR_LANG_CHECK: usize = 4;

fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xAC00..=0xD7AF | 0xFF00..=0xFFEF)
}

/// Text outside the term tags, in lower case.
fn outside_terms(masked_text: &str) -> String {
    let tag = regex::Regex::new(r"(?i)<\s*t\s*\d+\s*>.*?<\s*/\s*t\s*\d+\s*>").expect("valid regex");
    tag.replace_all(masked_text, " ").to_lowercase()
}

/// The model must answer in Vietnamese: no CJK, no copy of the English source.
fn is_vietnamese(masked_source: &str, line: &str) -> bool {
    if line.chars().any(is_cjk) {
        return false;
    }
    let src = outside_terms(masked_source);
    let out = outside_terms(line);
    let src_words = src
        .split_whitespace()
        .filter(|w| w.chars().any(char::is_alphabetic))
        .count();
    if src_words < MIN_WORDS_FOR_LANG_CHECK {
        return true;
    }
    let squash = |t: &str| {
        t.chars()
            .filter(|c| c.is_alphanumeric())
            .collect::<String>()
    };
    out.chars().any(|c| VIET_LETTERS.contains(c)) && squash(&src) != squash(&out)
}

/// Check one model line against its masked source and restore the English terms.
fn accept(masked: &Masked, source: &str, line: &str) -> Result<String> {
    if !is_vietnamese(&masked.text, line) {
        bail!("bản dịch không phải tiếng Việt");
    }
    let restored = remove_gloss_doubles(&unmask(line.trim(), &masked.terms)?);
    if !looks_complete(source, &restored) {
        bail!("bản dịch thiếu nội dung");
    }
    Ok(restored)
}

/// Split masked text into (is_term, text) pieces, with terms given in original English.
fn pieces(masked: &Masked) -> Vec<(bool, String)> {
    let tag = regex::Regex::new(r"<t(\d+)>.*?</t\d+>").expect("valid regex");
    let mut out = Vec::new();
    let mut last = 0;
    for caps in tag.captures_iter(&masked.text) {
        let m = caps.get(0).expect("whole match");
        out.push((false, masked.text[last..m.start()].to_string()));
        let idx: usize = caps[1].parse().unwrap_or(0);
        out.push((true, masked.terms.get(idx).cloned().unwrap_or_default()));
        last = m.end();
    }
    out.push((false, masked.text[last..].to_string()));
    out
}

impl Translator {
    pub fn new(base_url: &str, model: &str, jobs: usize) -> Result<Self> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(600))
            .build()
            .context("không tạo được HTTP client")?;
        Ok(Self {
            http,
            base_url: base_url.trim_end_matches('/').to_string(),
            model: model.to_string(),
            jobs,
        })
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    /// Free the GPU for TTS: the model and VieNeu slow each other down a lot when both are loaded.
    /// Ollama unloads asynchronously, so wait until /api/ps no longer lists the model.
    pub async fn unload(&self) {
        let body = json!({ "model": self.model, "keep_alive": 0 });
        let _ = self
            .http
            .post(format!("{}/api/generate", self.base_url))
            .json(&body)
            .send()
            .await;
        let deadline = tokio::time::Instant::now() + UNLOAD_WAIT;
        while tokio::time::Instant::now() < deadline {
            let loaded = match self
                .http
                .get(format!("{}/api/ps", self.base_url))
                .send()
                .await
            {
                Ok(resp) => resp.json::<Value>().await.ok().is_some_and(|ps| {
                    ps["models"].as_array().into_iter().flatten().any(|m| {
                        m["name"].as_str() == Some(self.model.as_str())
                            || m["model"].as_str() == Some(self.model.as_str())
                    })
                }),
                Err(_) => false,
            };
            if !loaded {
                return;
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    }

    async fn chat(&self, system: &str, lines: &[String], temperature: f64) -> Result<Vec<String>> {
        let body = json!({
            "model": self.model,
            "stream": false,
            "think": false,
            "keep_alive": "30m",
            "format": lines_schema(),
            "options": { "temperature": temperature, "num_ctx": 4096 },
            "messages": [
                { "role": "system", "content": system },
                { "role": "user", "content": json!({ "lines": lines }).to_string() }
            ]
        });
        let resp = self
            .http
            .post(format!("{}/api/chat", self.base_url))
            .json(&body)
            .send()
            .await
            .context("không kết nối được Ollama")?;
        let status = resp.status();
        let value: Value = resp.json().await.context("Ollama trả về dữ liệu lạ")?;
        if !status.is_success() {
            bail!(
                "Ollama lỗi {status}: {}",
                value["error"].as_str().unwrap_or("không rõ")
            );
        }
        let content = value["message"]["content"]
            .as_str()
            .context("Ollama không trả nội dung")?;
        let parsed: Value = serde_json::from_str(content).context("model trả JSON hỏng")?;
        let out = parsed["lines"]
            .as_array()
            .context("model không trả mảng lines")?
            .iter()
            .map(|v| v.as_str().unwrap_or_default().to_string())
            .collect();
        Ok(out)
    }

    /// Last resort for one sentence: translate the text between terms, keep terms as-is.
    async fn translate_by_pieces(&self, masked: &Masked) -> Result<String> {
        let mut parts = Vec::new();
        for (is_term, text) in pieces(masked) {
            let has_words = text.chars().any(char::is_alphabetic);
            if is_term || !has_words {
                parts.push(text);
                continue;
            }
            let out = self
                .chat(CHUNK_PROMPT, std::slice::from_ref(&text), 0.0)
                .await?;
            parts.push(out.into_iter().next().unwrap_or_default());
        }
        let joined = parts
            .iter()
            .map(|p| p.trim())
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        Ok(joined)
    }

    /// Translate one sentence alone, retrying, then falling back to piece-wise translation.
    async fn translate_one(&self, masked: &Masked, source: &str) -> Result<String> {
        for attempt in 0..ATTEMPTS {
            let temperature = if attempt == 0 { 0.0 } else { 0.3 };
            let result = self
                .chat(
                    SYSTEM_PROMPT,
                    std::slice::from_ref(&masked.text),
                    temperature,
                )
                .await;
            if let Ok(lines) = result
                && lines.len() == 1
                && let Ok(ok) = accept(masked, source, &lines[0])
            {
                return Ok(ok);
            }
        }
        let fallback = self.translate_by_pieces(masked).await?;
        if !looks_complete(source, &fallback) {
            bail!("không dịch được câu: \"{source}\"");
        }
        Ok(fallback)
    }

    /// Translate a batch; any line that fails the checks is redone on its own.
    async fn translate_batch(&self, masked: &[Masked], sources: &[String]) -> Result<Vec<String>> {
        let input: Vec<String> = masked.iter().map(|m| m.text.clone()).collect();
        let first = self
            .chat(SYSTEM_PROMPT, &input, 0.0)
            .await
            .unwrap_or_default();
        let aligned = first.len() == input.len();
        let mut out = Vec::with_capacity(masked.len());
        for (i, (m, src)) in masked.iter().zip(sources).enumerate() {
            let good = if aligned {
                accept(m, src, &first[i]).ok()
            } else {
                None
            };
            let line = match good {
                Some(line) => line,
                None => self.translate_one(m, src).await?,
            };
            out.push(line);
        }
        Ok(out)
    }

    /// Translate all sentences in parallel batches; output order and count equal the input.
    pub async fn translate_all(
        &self,
        glossary: &Glossary,
        sources: &[String],
        report: &Reporter,
    ) -> Result<Vec<String>> {
        let masked: Vec<Masked> = sources.iter().map(|s| glossary.mask(s)).collect();
        let total = sources.len();
        let done = AtomicUsize::new(0);
        report.count(Phase::Translate, 0, total);
        let batches: Vec<(usize, &[Masked], &[String])> = masked
            .chunks(BATCH)
            .zip(sources.chunks(BATCH))
            .enumerate()
            .map(|(i, (m, s))| (i, m, s))
            .collect();
        let mut results: Vec<(usize, Vec<String>)> = stream::iter(batches)
            .map(|(i, m, s)| {
                let done = &done;
                async move {
                    let lines = self.translate_batch(m, s).await?;
                    let n = done.fetch_add(lines.len(), Ordering::Relaxed) + lines.len();
                    report.count(Phase::Translate, n, total);
                    Ok::<_, anyhow::Error>((i, lines))
                }
            })
            .buffer_unordered(self.jobs)
            .collect::<Vec<_>>()
            .await
            .into_iter()
            .collect::<Result<_>>()?;
        results.sort_by_key(|(i, _)| *i);
        let out: Vec<String> = results.into_iter().flat_map(|(_, lines)| lines).collect();
        if out.len() != total {
            bail!("số câu dịch ({}) khác số câu gốc ({total})", out.len());
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completeness_rejects_empty_and_too_short() {
        assert!(!looks_complete("Hello there", ""));
        assert!(looks_complete("Hi.", "Chào."));
        let long = "This is a fairly long sentence about forex leverage and margin.";
        assert!(!looks_complete(long, "Đòn bẩy."));
        assert!(looks_complete(
            long,
            "Đây là một câu khá dài về đòn bẩy forex và ký quỹ."
        ));
    }

    #[test]
    fn pieces_split_around_terms() {
        let g = Glossary::parse("stop loss").unwrap();
        let m = g.mask("Put your stop loss here.");
        let p = pieces(&m);
        assert_eq!(
            p,
            vec![
                (false, "Put your ".into()),
                (true, "stop loss".into()),
                (false, " here.".into())
            ]
        );
    }

    #[test]
    fn rejects_untranslated_and_chinese_output() {
        let g = Glossary::parse("pip").unwrap();
        let src = "Let's start with a pip and see how it works.";
        let m = g.mask(src);
        assert!(
            accept(
                &m,
                src,
                "Let's start with a <t0>pip</t0> and see how it works."
            )
            .is_err()
        );
        assert!(accept(&m, src, "我们从 <t0>pip</t0> 开始，看看它是如何工作的。").is_err());
        assert!(
            accept(
                &m,
                src,
                "Hãy bắt đầu với một <t0>pip</t0> và xem nó hoạt động thế nào."
            )
            .is_ok()
        );
    }

    #[test]
    fn short_term_only_lines_pass_language_check() {
        let g = Glossary::parse("pips\npipettes\nlots").unwrap();
        let src = "Pips, pipettes and lots.";
        let m = g.mask(src);
        assert!(
            accept(
                &m,
                src,
                "<t0>Pips</t0>, <t1>pipettes</t1> và <t2>lots</t2>."
            )
            .is_ok()
        );
    }

    #[test]
    fn removes_vietnamese_gloss_next_to_term() {
        assert_eq!(
            remove_gloss_doubles("Nếu cặp currency pair EUR/USD tăng, các currency pairs khác"),
            "Nếu currency pair EUR/USD tăng, các currency pairs khác"
        );
        assert_eq!(
            remove_gloss_doubles("một số nhà môi giới brokers"),
            "một số brokers"
        );
        assert_eq!(remove_gloss_doubles("cặp tiền tệ"), "cặp tiền tệ");
    }

    #[test]
    fn accept_restores_terms() {
        let g = Glossary::parse("pip").unwrap();
        let m = g.mask("One pip is small.");
        assert_eq!(
            accept(&m, "One pip is small.", "Một <t0>pip</t0> là nhỏ.").unwrap(),
            "Một pip là nhỏ."
        );
        assert!(accept(&m, "One pip is small.", "Một điểm là nhỏ.").is_err());
    }
}
