//! Progress reporting shared by the CLI (prints to stderr) and the GUI (updates the window).

use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Prepare,
    Translate,
    Speak,
    Assemble,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// A new step started (shown as the current status).
    Stage(Phase, String),
    /// Extra information such as the video title or timings.
    Info(String),
    /// Count of finished items within the current phase.
    Count {
        phase: Phase,
        done: usize,
        total: usize,
    },
    /// The video title became known.
    Title(String),
}

#[derive(Clone)]
pub struct Reporter(Arc<dyn Fn(Event) + Send + Sync>);

impl Reporter {
    pub fn new(f: impl Fn(Event) + Send + Sync + 'static) -> Self {
        Self(Arc::new(f))
    }

    pub fn send(&self, event: Event) {
        (self.0)(event);
    }

    pub fn stage(&self, phase: Phase, text: impl Into<String>) {
        self.send(Event::Stage(phase, text.into()));
    }

    pub fn info(&self, text: impl Into<String>) {
        self.send(Event::Info(text.into()));
    }

    pub fn count(&self, phase: Phase, done: usize, total: usize) {
        self.send(Event::Count { phase, done, total });
    }

    /// Terminal output used by the command-line tool.
    pub fn stderr() -> Self {
        Self::new(|event| match event {
            Event::Stage(_, text) => eprintln!("▶ {text}"),
            Event::Info(text) => eprintln!("  {text}"),
            Event::Title(_) => {}
            Event::Count { phase, done, total } => {
                let label = if phase == Phase::Speak {
                    "Lồng tiếng"
                } else {
                    "Dịch"
                };
                eprint!("\r  {label}: {done}/{total} câu   ");
                if done == total {
                    eprintln!();
                }
            }
        })
    }

    /// Reporter that ignores everything (tests, background checks).
    pub fn silent() -> Self {
        Self::new(|_| {})
    }
}

/// Overall completion 0..=1 from the current phase and its count.
/// Weights: prepare 5%, translate 40%, speak 50%, assemble 5%.
pub fn overall(phase: Phase, done: usize, total: usize) -> f32 {
    let frac = if total == 0 {
        0.0
    } else {
        (done.min(total) as f32) / (total as f32)
    };
    match phase {
        Phase::Prepare => 0.05 * frac,
        Phase::Translate => 0.05 + 0.40 * frac,
        Phase::Speak => 0.45 + 0.50 * frac,
        Phase::Assemble => 0.95 + 0.05 * frac,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn reporter_forwards_events() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = seen.clone();
        let r = Reporter::new(move |e| sink.lock().unwrap().push(e));
        r.stage(Phase::Translate, "x");
        r.count(Phase::Translate, 1, 2);
        assert_eq!(seen.lock().unwrap().len(), 2);
    }

    #[test]
    fn overall_is_monotonic_across_phases() {
        let points = [
            overall(Phase::Prepare, 0, 1),
            overall(Phase::Translate, 0, 10),
            overall(Phase::Translate, 10, 10),
            overall(Phase::Speak, 5, 10),
            overall(Phase::Assemble, 1, 1),
        ];
        assert!(points.windows(2).all(|w| w[0] <= w[1]));
        assert_eq!(points[4], 1.0);
        assert_eq!(overall(Phase::Speak, 3, 0), 0.45);
    }
}
