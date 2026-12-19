//! Forex glossary: find terms that must stay in English and protect them during translation.

use anyhow::{Context, Result, bail};
use regex::{Regex, RegexBuilder};
use std::path::Path;
use std::sync::LazyLock;

const DEFAULT_GLOSSARY: &str = include_str!("../glossary.txt");

/// Currency pairs such as EURUSD, EUR/USD, XAUUSD, gbp jpy are always protected.
const PAIR_PATTERN: &str = r"\b(?:EUR|USD|GBP|JPY|AUD|NZD|CAD|CHF|XAU|XAG|SGD|HKD|CNH|BTC)\s?/?\s?(?:EUR|USD|GBP|JPY|AUD|NZD|CAD|CHF|SGD|HKD|CNH)\b";

/// Restores markers like `<t3>…</t3>` (whatever the model put inside) to the original term.
static TAG: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(r"<\s*t\s*(\d+)\s*>.*?<\s*/\s*t\s*(\d+)\s*>")
        .case_insensitive(true)
        .build()
        .expect("valid regex")
});
static LEFTOVER_TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)<\s*/?\s*t\s*\d+\s*>").expect("valid regex"));

pub struct Glossary {
    terms: Regex,
    /// Each exception's capture group 1 is the blocked region.
    exceptions: Vec<Regex>,
}

/// Text with protected terms wrapped as `<tN>term</tN>`.
#[derive(Debug, Clone, PartialEq)]
pub struct Masked {
    pub text: String,
    pub terms: Vec<String>,
}

fn word_bounded(term: &str) -> String {
    let escaped = regex::escape(term)
        .replace(r"\ ", r"\s+")
        .replace(' ', r"\s+");
    let starts_word = term.chars().next().is_some_and(char::is_alphanumeric);
    let ends_word = term.chars().last().is_some_and(char::is_alphanumeric);
    let plural = if term.chars().last().is_some_and(char::is_alphabetic) {
        "(?:e?s)?"
    } else {
        ""
    };
    format!(
        "{}{}{}{}",
        if starts_word { r"\b" } else { "" },
        escaped,
        plural,
        if ends_word { r"\b" } else { "" }
    )
}

fn alternation(items: &[&str]) -> Option<String> {
    if items.is_empty() {
        return None;
    }
    let mut sorted = items.to_vec();
    sorted.sort_by_key(|t| std::cmp::Reverse(t.len()));
    Some(
        sorted
            .iter()
            .map(|t| word_bounded(t))
            .collect::<Vec<_>>()
            .join("|"),
    )
}

fn phrase_pattern(phrase: &str) -> String {
    let escaped = regex::escape(phrase).replace(' ', r"\s+");
    let starts_word = phrase.chars().next().is_some_and(char::is_alphanumeric);
    let ends_word = phrase.chars().last().is_some_and(char::is_alphanumeric);
    format!(
        "{}{escaped}{}",
        if starts_word { r"\b" } else { "" },
        if ends_word { r"\b" } else { "" }
    )
}

/// `a lot of` blocks the whole phrase; `[quote] currency pairs` blocks only "quote".
fn exception_pattern(line: &str) -> String {
    match (line.find('['), line.find(']')) {
        (Some(open), Some(close)) if open < close => {
            let (before, inside, after) =
                (&line[..open], &line[open + 1..close], &line[close + 1..]);
            let part = |t: &str| regex::escape(t).replace(' ', r"\s+");
            let lead = if before.is_empty() { r"\b" } else { "" };
            let tail = if after.is_empty() { r"\b" } else { "" };
            let start = if before.is_empty() {
                String::new()
            } else {
                phrase_pattern(before.trim_end()) + r"\s+"
            };
            let end = if after.is_empty() {
                String::new()
            } else {
                r"\s+".to_string() + &phrase_pattern(after.trim_start())
            };
            format!("{start}{lead}({}){tail}{end}", part(inside))
        }
        _ => format!("({})", phrase_pattern(line)),
    }
}

fn build_regex(pattern: &str) -> Result<Regex> {
    RegexBuilder::new(pattern)
        .case_insensitive(true)
        .size_limit(50 << 20)
        .build()
        .context("glossary không hợp lệ")
}

impl Glossary {
    /// Build from glossary text: one term per line, `!phrase` = exception, `#` = comment.
    pub fn parse(source: &str) -> Result<Self> {
        let lines: Vec<&str> = source
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .collect();
        let exceptions: Vec<&str> = lines
            .iter()
            .filter_map(|l| l.strip_prefix('!'))
            .map(str::trim)
            .collect();
        let terms: Vec<&str> = lines
            .iter()
            .copied()
            .filter(|l| !l.starts_with('!'))
            .collect();
        let term_alt = alternation(&terms).unwrap_or_default();
        let pattern = if term_alt.is_empty() {
            PAIR_PATTERN.to_string()
        } else {
            format!("{PAIR_PATTERN}|{term_alt}")
        };
        Ok(Self {
            terms: build_regex(&pattern)?,
            exceptions: exceptions
                .iter()
                .map(|e| build_regex(&exception_pattern(e)))
                .collect::<Result<_>>()?,
        })
    }

    /// Built-in glossary plus an optional user file.
    pub fn load(extra: Option<&Path>) -> Result<Self> {
        let user = match extra {
            Some(path) => std::fs::read_to_string(path)
                .with_context(|| format!("không đọc được glossary {}", path.display()))?,
            None => String::new(),
        };
        Self::parse(&format!("{DEFAULT_GLOSSARY}\n{user}"))
    }

    /// Byte spans of protected terms. A term touching a blocked region is skipped and the
    /// search resumes after that region, so other terms in the phrase are still found.
    pub fn find(&self, text: &str) -> Vec<(usize, usize)> {
        let blocked: Vec<(usize, usize)> = self
            .exceptions
            .iter()
            .flat_map(|re| {
                re.captures_iter(text)
                    .filter_map(|c| c.get(1))
                    .map(|m| (m.start(), m.end()))
            })
            .collect();
        let mut spans = Vec::new();
        let mut pos = 0;
        while let Some(m) = self.terms.find_at(text, pos) {
            match blocked
                .iter()
                .find(|(bs, be)| m.start() < *be && m.end() > *bs)
            {
                Some((_, blocked_end)) => pos = *blocked_end,
                None => {
                    spans.push((m.start(), m.end()));
                    pos = m.end();
                }
            }
            if pos >= text.len() {
                break;
            }
        }
        spans
    }

    /// Wrap every protected term in a numbered tag.
    pub fn mask(&self, text: &str) -> Masked {
        let spans = self.find(text);
        let mut out = String::with_capacity(text.len() + spans.len() * 10);
        let mut last = 0;
        let terms: Vec<String> = spans
            .iter()
            .map(|(s, e)| text[*s..*e].to_string())
            .collect();
        for (i, (s, e)) in spans.iter().enumerate() {
            out.push_str(&text[last..*s]);
            out.push_str(&format!("<t{i}>{}</t{i}>", &text[*s..*e]));
            last = *e;
        }
        out.push_str(&text[last..]);
        Masked { text: out, terms }
    }
}

/// Put the original English terms back. Fails if a term went missing or tags are broken.
pub fn unmask(translated: &str, terms: &[String]) -> Result<String> {
    let mut seen = vec![false; terms.len()];
    let mut error = None;
    let restored = TAG.replace_all(translated, |caps: &regex::Captures| {
        let idx: usize = caps[1].parse().unwrap_or(usize::MAX);
        match terms.get(idx) {
            Some(term) if caps[1] == caps[2] => {
                seen[idx] = true;
                term.clone()
            }
            _ => {
                error = Some(format!("thẻ thuật ngữ lạ: {}", &caps[0]));
                String::new()
            }
        }
    });
    if let Some(e) = error {
        bail!(e);
    }
    if LEFTOVER_TAG.is_match(&restored) {
        bail!("thẻ thuật ngữ bị hỏng");
    }
    if let Some(i) = seen.iter().position(|s| !s) {
        bail!("mất thuật ngữ \"{}\"", terms[i]);
    }
    Ok(restored.into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn g() -> Glossary {
        Glossary::load(None).unwrap()
    }

    #[test]
    fn masks_longest_terms_and_pairs() {
        let m = g().mask("Set a stop loss on EUR/USD and take profit at resistance.");
        assert_eq!(
            m.terms,
            ["stop loss", "EUR/USD", "take profit", "resistance"]
        );
        assert_eq!(
            m.text,
            "Set a <t0>stop loss</t0> on <t1>EUR/USD</t1> and <t2>take profit</t2> at <t3>resistance</t3>."
        );
    }

    #[test]
    fn exceptions_are_not_protected() {
        let m = g().mask("You can make a lot of money, so support the channel. One lot is 100k.");
        assert_eq!(m.terms, ["lot"]);
    }

    #[test]
    fn verb_quote_is_not_quote_currency() {
        let m = g().mask("Brokers don't quote currency pairs to four decimals.");
        assert_eq!(m.terms, ["Brokers", "currency pairs"]);
    }

    #[test]
    fn plural_forms_match() {
        assert_eq!(
            g().mask("two mini lots and three SLs").terms,
            ["mini lots", "SLs"]
        );
    }

    #[test]
    fn does_not_match_inside_words() {
        assert!(g().mask("The pipeline is masterful.").terms.is_empty());
    }

    #[test]
    fn unmask_restores_original_even_if_model_translated_inside_tag() {
        let terms = vec!["stop loss".to_string(), "spread".to_string()];
        let out = unmask("Đặt <t0>dừng lỗ</t0> khi <T1>spread</t1> thấp", &terms).unwrap();
        assert_eq!(out, "Đặt stop loss khi spread thấp");
    }

    #[test]
    fn unmask_fails_on_missing_term() {
        let terms = vec!["pip".to_string(), "lot".to_string()];
        let err = unmask("một <t0>pip</t0> và một lô", &terms).unwrap_err();
        assert!(err.to_string().contains("lot"));
    }

    #[test]
    fn unmask_fails_on_broken_tag() {
        let terms = vec!["pip".to_string()];
        assert!(unmask("một <t0>pip", &terms).is_err());
    }

    #[test]
    fn user_glossary_adds_terms() {
        let gl = Glossary::parse("gold\n!gold medal").unwrap();
        assert_eq!(gl.mask("gold medal and gold price").terms, ["gold"]);
    }
}
