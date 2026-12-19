//! Background side of the app: one tokio runtime that prepares the tools and runs jobs in order.

use anyhow::Result;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::sync::{Notify, mpsc};
use ytdich::glossary::Glossary;
use ytdich::pipeline::{self, Settings};
use ytdich::progress::{Event, Phase, Reporter, overall};
use ytdich::translate::Translator;
use ytdich::tts::VieNeu;
use ytdich::youtube::Link;
use ytdich::{ollama, tools};

pub const MODEL: &str = "gemma3:12b";
const LLM_JOBS: usize = 8;
const TTS_BATCH: usize = 48;
const DECODE_JOBS: usize = 8;
const MAX_TEMPO: f64 = 1.5;

#[derive(Debug, Clone, PartialEq)]
pub enum Readiness {
    Starting(String),
    Ready,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Queued,
    Running,
    Done { video: PathBuf, srt_vi: PathBuf },
    Failed(String),
    Cancelled,
}

#[derive(Debug, Clone)]
pub struct Job {
    pub id: u64,
    pub link: String,
    pub voice: String,
    pub title: Option<String>,
    pub status: Status,
    pub stage: String,
    pub progress: f32,
    pub detail: Option<(usize, usize)>,
    pub started: Option<Instant>,
    pub elapsed: Option<Duration>,
    pub log: Vec<String>,
    cancel: Arc<Notify>,
    cancel_requested: bool,
}

impl Job {
    pub fn is_active(&self) -> bool {
        matches!(self.status, Status::Queued | Status::Running)
    }

    pub fn running_time(&self) -> Option<Duration> {
        self.elapsed.or_else(|| self.started.map(|s| s.elapsed()))
    }
}

pub struct State {
    pub readiness: Readiness,
    pub jobs: Vec<Job>,
    pub out_dir: PathBuf,
    next_id: u64,
}

#[derive(Clone)]
pub struct Backend {
    state: Arc<Mutex<State>>,
    queue: mpsc::UnboundedSender<u64>,
}

struct Engines {
    translator: Translator,
    tts: VieNeu,
    glossary: Glossary,
}

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
}

impl Backend {
    /// Start the worker thread; `repaint` wakes the window when state changes.
    pub fn start(repaint: impl Fn() + Send + Sync + 'static) -> Self {
        let state = Arc::new(Mutex::new(State {
            readiness: Readiness::Starting("Đang khởi động...".into()),
            jobs: Vec::new(),
            out_dir: home().join("Movies/YTDich"),
            next_id: 1,
        }));
        let (queue, rx) = mpsc::unbounded_channel();
        let backend = Self { state, queue };
        let worker = backend.clone();
        let repaint: Arc<dyn Fn() + Send + Sync> = Arc::new(repaint);
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Runtime::new().expect("tokio runtime");
            runtime.block_on(worker.run(rx, repaint));
        });
        backend
    }

    /// Sample state for UI snapshot tests (no worker thread).
    #[cfg(test)]
    pub fn preview() -> Self {
        let job =
            |id: u64, title: Option<&str>, status: Status, stage: &str, progress: f32, detail| {
                Job {
                    id,
                    link: "https://youtu.be/D1YjpXDAG-c".into(),
                    voice: if id.is_multiple_of(2) {
                        "Minh Đức".into()
                    } else {
                        "Mai Anh".into()
                    },
                    title: title.map(str::to_string),
                    status,
                    stage: stage.into(),
                    progress,
                    detail,
                    started: None,
                    elapsed: Some(Duration::from_secs(95 + id * 20)),
                    log: vec!["Đọc thông tin video...".into()],
                    cancel: Arc::new(Notify::new()),
                    cancel_requested: false,
                }
            };
        let jobs = vec![
            job(4, None, Status::Queued, "Đang chờ...", 0.0, None),
            job(
                3,
                Some("Forex Leverage for Beginners Explained"),
                Status::Running,
                "Lồng tiếng VieNeu, giọng Minh Đức...",
                0.62,
                Some((9, 40)),
            ),
            job(
                2,
                Some("Pips and Lots Explained In 2 Minutes"),
                Status::Done {
                    video: "/tmp/a.vi.mp4".into(),
                    srt_vi: "/tmp/a.vi.srt".into(),
                },
                "Hoàn tất",
                1.0,
                None,
            ),
            job(
                1,
                Some("Video lỗi"),
                Status::Failed("video không có phụ đề tiếng Anh".into()),
                "Lỗi",
                0.1,
                None,
            ),
        ];
        let (queue, _rx) = mpsc::unbounded_channel();
        Self {
            state: Arc::new(Mutex::new(State {
                readiness: Readiness::Ready,
                jobs,
                out_dir: PathBuf::from("/tmp"),
                next_id: 5,
            })),
            queue,
        }
    }

    pub fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Queue a video. Returns an error message for an invalid link.
    pub fn add(&self, link: &str, voice: &str) -> Result<(), String> {
        let link = Link::parse(link).map_err(|e| e.to_string())?;
        let id = {
            let mut st = self.lock();
            let id = st.next_id;
            st.next_id += 1;
            st.jobs.insert(
                0,
                Job {
                    id,
                    link: link.as_str().to_string(),
                    voice: voice.to_string(),
                    title: None,
                    status: Status::Queued,
                    stage: "Đang chờ...".into(),
                    progress: 0.0,
                    detail: None,
                    started: None,
                    elapsed: None,
                    log: Vec::new(),
                    cancel: Arc::new(Notify::new()),
                    cancel_requested: false,
                },
            );
            id
        };
        self.queue
            .send(id)
            .map_err(|_| "bộ xử lý đã dừng".to_string())
    }

    pub fn cancel(&self, id: u64) {
        let mut st = self.lock();
        if let Some(job) = st.jobs.iter_mut().find(|j| j.id == id) {
            job.cancel_requested = true;
            job.cancel.notify_one();
            if job.status == Status::Queued {
                job.status = Status::Cancelled;
                job.stage = "Đã huỷ".into();
            }
        }
    }

    pub fn remove_finished(&self) {
        self.lock().jobs.retain(Job::is_active);
    }

    fn update(&self, id: u64, f: impl FnOnce(&mut Job)) {
        if let Some(job) = self.lock().jobs.iter_mut().find(|j| j.id == id) {
            f(job);
        }
    }

    fn set_readiness(&self, r: Readiness) {
        self.lock().readiness = r;
    }

    async fn prepare(&self, repaint: &Arc<dyn Fn() + Send + Sync>) -> Result<Engines> {
        let step = |text: &str| {
            self.set_readiness(Readiness::Starting(text.to_string()));
            repaint();
        };
        step("Kiểm tra yt-dlp, ffmpeg...");
        tools::require("yt-dlp", "brew install yt-dlp")?;
        tools::require("ffmpeg", "brew install ffmpeg")?;
        step("Kiểm tra VieNeu-TTS...");
        let tts = VieNeu::locate("mps", TTS_BATCH)?;
        let glossary = Glossary::load(None)?;
        let base = ollama::base_url();
        let info = {
            let this = self.clone();
            let repaint = repaint.clone();
            Reporter::new(move |e| {
                if let Event::Info(text) = e {
                    this.set_readiness(Readiness::Starting(text));
                    repaint();
                }
            })
        };
        step("Khởi động Ollama...");
        ollama::ensure_server(&base, LLM_JOBS, &info).await?;
        step(&format!("Kiểm tra model dịch {MODEL}..."));
        ollama::ensure_model(&base, MODEL, &info).await?;
        let translator = Translator::new(&base, MODEL, LLM_JOBS)?;
        Ok(Engines {
            translator,
            tts,
            glossary,
        })
    }

    fn reporter(&self, id: u64, repaint: Arc<dyn Fn() + Send + Sync>) -> Reporter {
        let this = self.clone();
        Reporter::new(move |event| {
            this.update(id, |job| match event {
                Event::Stage(phase, text) => {
                    job.stage = text.clone();
                    job.progress = job.progress.max(overall(phase, 0, 1));
                    job.detail = None;
                    job.log.push(text);
                }
                Event::Info(text) => job.log.push(text),
                Event::Title(title) => job.title = Some(title),
                Event::Count { phase, done, total } => {
                    job.progress = job.progress.max(overall(phase, done, total));
                    if phase != Phase::Assemble {
                        job.detail = Some((done, total));
                    }
                }
            });
            repaint();
        })
    }

    async fn run(self, mut rx: mpsc::UnboundedReceiver<u64>, repaint: Arc<dyn Fn() + Send + Sync>) {
        let engines = match self.prepare(&repaint).await {
            Ok(e) => {
                self.set_readiness(Readiness::Ready);
                e
            }
            Err(e) => {
                self.set_readiness(Readiness::Failed(format!("{e:#}")));
                repaint();
                return;
            }
        };
        repaint();
        while let Some(id) = rx.recv().await {
            self.run_job(id, &engines, &repaint).await;
            repaint();
        }
    }

    async fn run_job(&self, id: u64, engines: &Engines, repaint: &Arc<dyn Fn() + Send + Sync>) {
        let Some((link, voice, cancel, skip)) =
            self.lock().jobs.iter_mut().find(|j| j.id == id).map(|job| {
                let skip = job.cancel_requested;
                if !skip {
                    job.status = Status::Running;
                    job.started = Some(Instant::now());
                }
                (
                    job.link.clone(),
                    job.voice.clone(),
                    job.cancel.clone(),
                    skip,
                )
            })
        else {
            return;
        };
        if skip {
            return;
        }
        let settings = Settings {
            voice,
            out_dir: self.lock().out_dir.clone(),
            cache_dir: home().join("Library/Caches/ytdich"),
            decode_jobs: DECODE_JOBS,
            max_tempo: MAX_TEMPO,
        };
        let report = self.reporter(id, repaint.clone());
        let result = match Link::parse(&link) {
            Ok(link) => tokio::select! {
                r = pipeline::run(&link, &settings, &engines.translator, &engines.tts, &engines.glossary, &report) => Some(r),
                _ = cancel.notified() => None,
            },
            Err(e) => Some(Err(e)),
        };
        if result.is_none() {
            engines.translator.unload().await;
        }
        self.update(id, |job| {
            job.elapsed = job.started.map(|s| s.elapsed());
            match result {
                Some(Ok(out)) => {
                    job.title = Some(out.title);
                    job.progress = 1.0;
                    job.stage = "Hoàn tất".into();
                    job.status = Status::Done {
                        video: out.video,
                        srt_vi: out.srt_vi,
                    };
                }
                Some(Err(e)) => {
                    job.stage = "Lỗi".into();
                    job.status = Status::Failed(format!("{e:#}"));
                }
                None => {
                    job.stage = "Đã huỷ".into();
                    job.status = Status::Cancelled;
                }
            }
        });
    }
}
