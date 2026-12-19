//! YTDich desktop app: a window around the ytdich pipeline.

mod backend;
mod view;

use eframe::egui;
use std::sync::Arc;

/// Fonts with full Vietnamese coverage, first one found wins.
const FONT_CANDIDATES: &[&str] = &[
    "/System/Library/Fonts/Supplemental/Arial.ttf",
    "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
    "/Library/Fonts/Arial Unicode.ttf",
];

/// Apps opened from Finder get a minimal PATH; add Homebrew so yt-dlp, ffmpeg, ollama are found.
fn extend_path() {
    let current = std::env::var("PATH").unwrap_or_default();
    let extra = ["/opt/homebrew/bin", "/usr/local/bin"];
    let missing: Vec<&str> = extra
        .iter()
        .copied()
        .filter(|p| !current.split(':').any(|c| c == *p))
        .collect();
    if missing.is_empty() {
        return;
    }
    let path = format!("{}:{current}", missing.join(":"));
    // SAFETY: called first thing in main, before any other thread exists.
    unsafe { std::env::set_var("PATH", path) };
}

pub(crate) fn install_fonts(ctx: &egui::Context) {
    let Some(bytes) = FONT_CANDIDATES.iter().find_map(|p| std::fs::read(p).ok()) else {
        return;
    };
    let mut fonts = egui::FontDefinitions::default();
    fonts
        .font_data
        .insert("vi".to_owned(), Arc::new(egui::FontData::from_owned(bytes)));
    fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default()
        .insert(0, "vi".to_owned());
    fonts
        .families
        .entry(egui::FontFamily::Monospace)
        .or_default()
        .push("vi".to_owned());
    ctx.set_fonts(fonts);
}

fn main() -> eframe::Result {
    extend_path();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("YTDich - Dịch video YouTube")
            .with_inner_size([760.0, 680.0])
            .with_min_inner_size([560.0, 480.0]),
        ..Default::default()
    };
    eframe::run_native(
        "YTDich",
        options,
        Box::new(|cc| {
            install_fonts(&cc.egui_ctx);
            cc.egui_ctx.set_zoom_factor(1.1);
            let ctx = cc.egui_ctx.clone();
            let backend = backend::Backend::start(move || ctx.request_repaint());
            Ok(Box::new(view::AppView::new(backend)))
        }),
    )
}
