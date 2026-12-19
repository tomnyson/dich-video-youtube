//! The window: paste a link, pick a voice, follow each video's progress.

use crate::backend::{Backend, Job, MODEL, Readiness, Status};
use eframe::egui::{self, Color32, RichText};
use std::path::Path;
use std::time::Duration;
use ytdich::tts::PRESETS;
use ytdich::youtube::Link;

const FEMALE_DEFAULT: &str = "Mai Anh";
const MALE_DEFAULT: &str = "Minh Đức";
const ACCENT: Color32 = Color32::from_rgb(220, 38, 38);
const OK_GREEN: Color32 = Color32::from_rgb(22, 163, 74);

pub struct AppView {
    backend: Backend,
    link: String,
    voice: String,
    message: Option<(bool, String)>,
}

fn open_path(path: &Path, reveal: bool) {
    let mut cmd = std::process::Command::new("open");
    if reveal {
        cmd.arg("-R");
    }
    let _ = cmd.arg(path).spawn();
}

fn clipboard() -> String {
    std::process::Command::new("pbpaste")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

fn is_male(voice: &str) -> bool {
    PRESETS
        .iter()
        .find(|p| p.name == voice)
        .is_some_and(|p| p.male)
}

fn fmt_duration(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 60 {
        format!("{}:{:02}", s / 60, s % 60)
    } else {
        format!("{s}s")
    }
}

impl AppView {
    pub fn new(backend: Backend) -> Self {
        let link = Link::parse(&clipboard())
            .map(|l| l.as_str().to_string())
            .unwrap_or_default();
        Self {
            backend,
            link,
            voice: FEMALE_DEFAULT.into(),
            message: None,
        }
    }

    fn submit(&mut self) {
        match self.backend.add(&self.link, &self.voice) {
            Ok(()) => {
                self.message = Some((true, "Đã thêm vào danh sách.".into()));
                self.link.clear();
            }
            Err(e) => self.message = Some((false, e)),
        }
    }

    fn header(&self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("▶").size(26.0).color(ACCENT));
            ui.vertical(|ui| {
                ui.label(RichText::new("YTDich").size(22.0).strong());
                ui.label(
                    RichText::new(
                        "Dịch & lồng tiếng video YouTube Anh → Việt · giữ nguyên thuật ngữ Forex",
                    )
                    .weak(),
                );
            });
        });
        let readiness = self.backend.lock().readiness.clone();
        let (color, text) = match readiness {
            Readiness::Starting(t) => (Color32::from_rgb(202, 138, 4), format!("● {t}")),
            Readiness::Ready => (
                OK_GREEN,
                format!("● Sẵn sàng · dịch bằng {MODEL} · giọng VieNeu · chạy trên máy"),
            ),
            Readiness::Failed(e) => (ACCENT, format!("● Lỗi khởi động: {e}")),
        };
        ui.add_space(4.0);
        ui.label(RichText::new(text).color(color));
        ui.add_space(6.0);
    }

    fn voice_picker(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Giọng đọc:").strong());
            let male = is_male(&self.voice);
            if ui.radio(!male, "Nữ").clicked() && male {
                self.voice = FEMALE_DEFAULT.into();
            }
            if ui.radio(male, "Nam").clicked() && !male {
                self.voice = MALE_DEFAULT.into();
            }
            ui.add_space(12.0);
            egui::ComboBox::from_id_salt("voice")
                .selected_text(&self.voice)
                .width(170.0)
                .show_ui(ui, |ui| {
                    for p in PRESETS.iter().filter(|p| p.male == male) {
                        let label = format!("{} · giọng {}", p.name, p.region);
                        ui.selectable_value(&mut self.voice, p.name.to_string(), label);
                    }
                });
        });
    }

    fn new_video_card(&mut self, ui: &mut egui::Ui) {
        egui::Frame::group(ui.style())
            .inner_margin(12)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("Link video YouTube").strong());
                let mut submit = false;
                ui.horizontal(|ui| {
                    let field = egui::TextEdit::singleline(&mut self.link)
                        .hint_text("Dán link vào đây (Cmd+V), ví dụ https://youtu.be/...")
                        .desired_width(ui.available_width() - 90.0);
                    let resp = ui.add(field);
                    if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        submit = true;
                    }
                    if ui
                        .button("Dán link")
                        .on_hover_text("Lấy link từ clipboard")
                        .clicked()
                    {
                        self.link = clipboard();
                    }
                });
                ui.add_space(6.0);
                self.voice_picker(ui);
                ui.add_space(8.0);
                let ready = self.backend.lock().readiness == Readiness::Ready;
                let valid = Link::parse(&self.link).is_ok();
                let button = egui::Button::new(
                    RichText::new("▶  Dịch & lồng tiếng")
                        .size(16.0)
                        .color(Color32::WHITE),
                )
                .fill(ACCENT)
                .min_size(egui::vec2(220.0, 36.0));
                ui.horizontal(|ui| {
                    let clicked = ui.add_enabled(valid && ready, button).clicked();
                    if (clicked || submit) && ready {
                        self.submit();
                    }
                    if !self.link.trim().is_empty() && !valid {
                        ui.label(RichText::new("Link không phải video YouTube").color(ACCENT));
                    } else if !ready {
                        ui.label(RichText::new("Chờ khởi động xong...").weak());
                    } else if let Some((ok, msg)) = &self.message {
                        ui.label(RichText::new(msg).color(if *ok { OK_GREEN } else { ACCENT }));
                    }
                });
            });
    }

    fn job_card(&self, ui: &mut egui::Ui, job: &Job) {
        egui::Frame::group(ui.style())
            .inner_margin(10)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let title = job.title.clone().unwrap_or_else(|| job.link.clone());
                ui.horizontal(|ui| {
                    ui.label(RichText::new(title).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if let Some(t) = job.running_time() {
                            ui.label(RichText::new(fmt_duration(t)).weak());
                        }
                        ui.label(RichText::new(format!("giọng {}", job.voice)).weak());
                    });
                });
                let (icon, color) = match &job.status {
                    Status::Queued => ("…", ui.visuals().weak_text_color()),
                    Status::Running => ("›", ui.visuals().text_color()),
                    Status::Done { .. } => ("✔", OK_GREEN),
                    Status::Failed(_) => ("✘", ACCENT),
                    Status::Cancelled => ("■", ui.visuals().weak_text_color()),
                };
                let detail = job
                    .detail
                    .map(|(d, t)| format!("  ({d}/{t} câu)"))
                    .unwrap_or_default();
                ui.label(RichText::new(format!("{icon} {}{detail}", job.stage)).color(color));
                if matches!(job.status, Status::Running | Status::Done { .. }) {
                    let bar = egui::ProgressBar::new(job.progress)
                        .show_percentage()
                        .desired_height(14.0);
                    ui.add(bar.fill(if matches!(job.status, Status::Done { .. }) {
                        OK_GREEN
                    } else {
                        ACCENT
                    }));
                }
                if let Status::Failed(e) = &job.status {
                    ui.label(RichText::new(e).color(ACCENT).small());
                }
                ui.horizontal(|ui| match &job.status {
                    Status::Done { video, srt_vi } => {
                        if ui.button("Xem video").clicked() {
                            open_path(video, false);
                        }
                        if ui.button("Hiện trong Finder").clicked() {
                            open_path(video, true);
                        }
                        if ui.button("Phụ đề tiếng Việt").clicked() {
                            open_path(srt_vi, false);
                        }
                    }
                    Status::Queued | Status::Running => {
                        if ui.button("Huỷ").clicked() {
                            self.backend.cancel(job.id);
                        }
                    }
                    Status::Failed(_) | Status::Cancelled => {}
                });
                if !job.log.is_empty() {
                    egui::CollapsingHeader::new(RichText::new("Chi tiết").small())
                        .id_salt(("log", job.id))
                        .show(ui, |ui| {
                            for line in &job.log {
                                ui.label(RichText::new(line).small().weak());
                            }
                        });
                }
            });
    }

    fn jobs_list(&self, ui: &mut egui::Ui) {
        let (jobs, out_dir) = {
            let st = self.backend.lock();
            (st.jobs.clone(), st.out_dir.clone())
        };
        ui.horizontal(|ui| {
            ui.label(RichText::new("Danh sách video").strong().size(16.0));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .button("Mở thư mục kết quả")
                    .on_hover_text(out_dir.display().to_string())
                    .clicked()
                {
                    let _ = std::fs::create_dir_all(&out_dir);
                    open_path(&out_dir, false);
                }
                if jobs.iter().any(|j| !j.is_active()) && ui.button("Xoá mục đã xong").clicked()
                {
                    self.backend.remove_finished();
                }
            });
        });
        ui.add_space(4.0);
        if jobs.is_empty() {
            ui.label(RichText::new("Chưa có video nào. Dán link ở trên rồi bấm Dịch.").weak());
            return;
        }
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for job in &jobs {
                    self.job_card(ui, job);
                    ui.add_space(6.0);
                }
            });
        if jobs.iter().any(|j| j.status == Status::Running) {
            ui.ctx().request_repaint_after(Duration::from_millis(500));
        }
    }
}

impl AppView {
    pub fn show(&mut self, ui: &mut egui::Ui) {
        egui::Panel::top("header").show(ui, |ui| self.header(ui));
        egui::CentralPanel::default().show(ui, |ui| {
            self.new_video_card(ui);
            ui.add_space(12.0);
            self.jobs_list(ui);
        });
    }
}

impl eframe::App for AppView {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;

    #[test]
    fn main_window_snapshot() {
        let mut view = AppView {
            backend: Backend::preview(),
            link: "https://youtu.be/D1YjpXDAG-c".into(),
            voice: MALE_DEFAULT.into(),
            message: None,
        };
        let mut harness = Harness::builder()
            .with_size(egui::vec2(760.0, 680.0))
            .build_ui(move |ui| view.show(ui));
        crate::install_fonts(&harness.ctx);
        harness.run_steps(4);
        harness.snapshot("main_window");
    }
}
