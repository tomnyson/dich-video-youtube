//! ytdich: dịch và lồng tiếng video YouTube Anh → Việt, giữ nguyên thuật ngữ Forex.

use anyhow::Result;
use clap::Parser;
use std::io::{BufRead, Write};
use std::path::PathBuf;
use ytdich::glossary::Glossary;
use ytdich::pipeline::{self, Outputs, Settings};
use ytdich::progress::Reporter;
use ytdich::translate::Translator;
use ytdich::tts::{self, Voice};
use ytdich::youtube::Link;
use ytdich::{ollama, tools};

/// Dịch video YouTube tiếng Anh sang tiếng Việt (lồng tiếng, tắt tiếng gốc),
/// giữ nguyên thuật ngữ Forex. Chạy không có link để vào chế độ dán link.
#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// Link YouTube. Bỏ trống để dán link khi chạy.
    link: Option<String>,
    /// Giọng đọc. Bỏ trống thì hỏi (chế độ dán link) hoặc dùng giọng nữ.
    #[arg(short, long, value_enum)]
    giong: Option<Voice>,
    /// Model Ollama để dịch (chạy trên máy).
    #[arg(short, long, default_value = "gemma3:12b")]
    model: String,
    /// Thư mục lưu video đã dịch.
    #[arg(short, long, default_value = "output")]
    out: PathBuf,
    /// File thuật ngữ bổ sung (mỗi dòng một thuật ngữ, "!cụm" = ngoại lệ).
    #[arg(long)]
    glossary: Option<PathBuf>,
    /// Số câu dịch song song (bằng số luồng của Ollama).
    #[arg(long, default_value_t = 8)]
    jobs: usize,
    /// Tên giọng VieNeu cụ thể (vd "Thùy Dung"), thay cho --giong.
    #[arg(long)]
    ten_giong: Option<String>,
    /// Thiết bị chạy VieNeu: mps (GPU Mac) hoặc cpu.
    #[arg(long, default_value = "mps")]
    tts_device: String,
    /// Số câu VieNeu đọc cùng lúc trong một lượt GPU.
    #[arg(long, default_value_t = 48)]
    tts_batch: usize,
    /// Tốc độ đọc nhanh tối đa khi câu tiếng Việt dài hơn chỗ trống.
    #[arg(long, default_value_t = 1.5)]
    max_tempo: f64,
}

fn ask(prompt: &str) -> Result<Option<String>> {
    eprint!("{prompt}");
    std::io::stderr().flush()?;
    let mut line = String::new();
    let read = std::io::stdin().lock().read_line(&mut line)?;
    Ok((read > 0).then(|| line.trim().to_string()))
}

fn clipboard_link() -> Option<Link> {
    let out = std::process::Command::new("pbpaste").output().ok()?;
    Link::parse(&String::from_utf8_lossy(&out.stdout)).ok()
}

fn ask_voice() -> Result<Voice> {
    let answer = ask("Chọn giọng: 1) Nữ  2) Nam  [1]: ")?.unwrap_or_default();
    Ok(match answer.to_lowercase().as_str() {
        "2" | "nam" | "m" => Voice::Nam,
        _ => Voice::Nu,
    })
}

/// Ask for a link; Enter reuses a YouTube link found in the clipboard. None = quit.
fn ask_link() -> Result<Option<Link>> {
    loop {
        let clip = clipboard_link();
        let hint = clip
            .as_ref()
            .map(|l| format!(" (Enter = {})", l.as_str()))
            .unwrap_or_default();
        let Some(input) = ask(&format!("\nDán link YouTube{hint}, q để thoát: "))? else {
            return Ok(None);
        };
        if input.eq_ignore_ascii_case("q") {
            return Ok(None);
        }
        if input.is_empty() {
            match clip {
                Some(link) => return Ok(Some(link)),
                None => continue,
            }
        }
        match Link::parse(&input) {
            Ok(link) => return Ok(Some(link)),
            Err(e) => eprintln!("✘ {e}"),
        }
    }
}

fn print_result(result: Result<Outputs>) {
    match result {
        Ok(o) => {
            eprintln!("  Video : {}", o.video.display());
            eprintln!("  Sub VI: {}", o.srt_vi.display());
            eprintln!("  Sub EN: {}", o.srt_en.display());
            // Launched from YTDich.app: show the finished video in Finder.
            if std::env::var_os("YTDICH_REVEAL").is_some() {
                let _ = std::process::Command::new("open")
                    .arg("-R")
                    .arg(&o.video)
                    .status();
            }
        }
        Err(e) => eprintln!("✘ Lỗi: {e:#}"),
    }
}

fn check_tools() -> Result<()> {
    tools::require("yt-dlp", "brew install yt-dlp")?;
    tools::require("ffmpeg", "brew install ffmpeg")
}

fn voice_name(cli: &Cli, voice: Voice) -> String {
    cli.ten_giong
        .clone()
        .unwrap_or_else(|| voice.preset().to_string())
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    anyhow::ensure!(
        cli.jobs > 0 && cli.tts_batch > 0,
        "--jobs và --tts-batch phải > 0"
    );
    anyhow::ensure!(
        (1.0..=2.0).contains(&cli.max_tempo),
        "--max-tempo phải trong khoảng 1.0–2.0"
    );
    check_tools()?;
    let glossary = Glossary::load(cli.glossary.as_deref())?;
    let base = ollama::base_url();
    let report = Reporter::stderr();
    ollama::ensure_server(&base, cli.jobs, &report).await?;
    ollama::ensure_model(&base, &cli.model, &report).await?;
    let translator = Translator::new(&base, &cli.model, cli.jobs)?;
    let tts = tts::VieNeu::locate(&cli.tts_device, cli.tts_batch)?;
    let settings = |voice| Settings {
        voice: voice_name(&cli, voice),
        out_dir: cli.out.clone(),
        cache_dir: PathBuf::from(".ytdich-cache"),
        decode_jobs: 8,
        max_tempo: cli.max_tempo,
    };

    if let Some(raw) = &cli.link {
        let link = Link::parse(raw)?;
        let outputs = pipeline::run(
            &link,
            &settings(cli.giong.unwrap_or(Voice::Nu)),
            &translator,
            &tts,
            &glossary,
            &report,
        )
        .await?;
        print_result(Ok(outputs));
        return Ok(());
    }

    eprintln!("=== Dịch video YouTube Anh → Việt (giữ thuật ngữ Forex) ===");
    while let Some(link) = ask_link()? {
        let voice = match (cli.giong, &cli.ten_giong) {
            (Some(v), _) => v,
            (None, Some(_)) => Voice::Nu,
            (None, None) => ask_voice()?,
        };
        print_result(
            pipeline::run(
                &link,
                &settings(voice),
                &translator,
                &tts,
                &glossary,
                &report,
            )
            .await,
        );
    }
    Ok(())
}
