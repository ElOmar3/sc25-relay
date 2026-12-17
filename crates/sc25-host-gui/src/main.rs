#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod i18n;
mod icon;
mod icon_pixels;
mod theme;

use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Color32, CornerRadius, CursorIcon, FontId, Frame, Margin, RichText, Stroke,
};
use sc25_host::{
    copy_text_to_clipboard, spawn_host_engine, ActiveSessionInfo, FriendlyError, HostConfig,
    HostHandle, HostStatus, DEFAULT_RELAY_ADDR, RELAY_ENV_VAR,
};
use tokio::task::JoinHandle;

use crate::i18n::{Language, Strings};
use crate::theme::{
    apply_carbon_theme, card_frame, hero_card_frame, paint_badge_pill, paint_brand_mark,
    paint_copper_button, paint_lang_selector, paint_secondary_button, paint_status_badge,
    paint_step_number, paint_toggle_switch, BG_CARBON, BORDER_CRISP, COPPER, COPPER_HOVER,
    STATUS_AMBER, STATUS_GREEN, STATUS_RED, SURFACE_SUBTLE, TEXT_PRIMARY, TEXT_SECONDARY,
};

const WEB_DIRECTORY_URL: &str = "https://sc25-web.pages.dev/";
const COPY_FEEDBACK_DURATION: Duration = Duration::from_secs(2);
const SHUTDOWN_GRACE_TIMEOUT: Duration = Duration::from_millis(500);
const GUI_MAX_REGISTER_ATTEMPTS: u32 = 6;

fn build_gui_host_config() -> HostConfig {
    let relay = std::env::var(RELAY_ENV_VAR)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_RELAY_ADDR.to_owned());

    let mut cfg = HostConfig::new(relay);
    cfg.emit_console_logs = false;
    cfg.copy_to_clipboard = false; // Handled directly in UI so feedback badge triggers cleanly
    cfg.public_listing = false; // Always private by default; toggled live by the user
    cfg.max_register_attempts = Some(GUI_MAX_REGISTER_ATTEMPTS);
    cfg
}

fn open_external_url(url: &str) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};

        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = Command::new("cmd")
            .args(["/C", "start", "", url])
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }

    #[cfg(not(windows))]
    {
        use std::process::{Command, Stdio};
        let _ = Command::new("xdg-open")
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
}

struct Sc25HostApp {
    runtime: Option<tokio::runtime::Runtime>,
    handle: Option<HostHandle>,
    engine_task: Option<JoinHandle<std::io::Result<()>>>,
    watcher_task: Option<JoinHandle<()>>,
    egui_ctx: egui::Context,
    lang: Language,
    status: HostStatus,
    desired_public: bool,
    auto_copied_address: Option<String>,
    copied_until: Option<Instant>,
    closing_started: Option<Instant>,
    allow_close: bool,
    started_at: Instant,
}

impl Sc25HostApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        apply_carbon_theme(&cc.egui_ctx);

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .ok();

        let mut app = Self {
            runtime,
            handle: None,
            engine_task: None,
            watcher_task: None,
            egui_ctx: cc.egui_ctx.clone(),
            lang: Language::Es,
            status: HostStatus::Scanning,
            desired_public: false,
            auto_copied_address: None,
            copied_until: None,
            closing_started: None,
            allow_close: false,
            started_at: Instant::now(),
        };

        app.start_engine();
        app
    }

    fn start_engine(&mut self) {
        self.stop_engine_handles();

        let Some(ref rt) = self.runtime else {
            self.status = HostStatus::Error(FriendlyError::ServiceUnavailable);
            return;
        };

        let mut cfg = build_gui_host_config();
        cfg.public_listing = self.desired_public;

        let (handle, engine_task) = {
            let _guard = rt.enter();
            spawn_host_engine(cfg)
        };

        let mut status_rx = handle.subscribe();
        let ctx_clone = self.egui_ctx.clone();
        let watcher_task = rt.spawn(async move {
            while status_rx.changed().await.is_ok() {
                ctx_clone.request_repaint();
            }
            ctx_clone.request_repaint();
        });

        self.status = HostStatus::Scanning;
        self.auto_copied_address = None;
        self.handle = Some(handle);
        self.engine_task = Some(engine_task);
        self.watcher_task = Some(watcher_task);
    }

    fn stop_engine_handles(&mut self) {
        if let Some(ref handle) = self.handle {
            let _ = handle.shutdown();
        }
        if let Some(watcher) = self.watcher_task.take() {
            watcher.abort();
        }
    }

    fn begin_graceful_close(&mut self) {
        if self.closing_started.is_none() {
            self.closing_started = Some(Instant::now());
            if let Some(ref handle) = self.handle {
                let _ = handle.shutdown();
            }
            self.egui_ctx.request_repaint();
        }
    }

    fn trigger_copy(&mut self, address: &str) {
        if copy_text_to_clipboard(address) {
            self.copied_until = Some(Instant::now() + COPY_FEEDBACK_DURATION);
        }
    }

    fn sync_status(&mut self) {
        if let Some(ref handle) = self.handle {
            self.status = handle.status();
        }

        // Auto-copy to clipboard the first time we obtain a live public address.
        if let HostStatus::Active(ref info) = self.status {
            let needs_auto_copy = self
                .auto_copied_address
                .as_deref()
                .map(|prev| prev != info.public_address.as_str())
                .unwrap_or(true);
            if needs_auto_copy {
                let addr = info.public_address.clone();
                self.auto_copied_address = Some(addr.clone());
                self.trigger_copy(&addr);
            }
        }
    }

    fn is_copied_active(&self) -> bool {
        self.copied_until
            .map(|until| Instant::now() < until)
            .unwrap_or(false)
    }

    fn engine_finished(&self) -> bool {
        matches!(self.status, HostStatus::Stopped | HostStatus::Error(_))
            || self
                .engine_task
                .as_ref()
                .map(JoinHandle::is_finished)
                .unwrap_or(true)
    }

    fn render_header(&mut self, ui: &mut egui::Ui, s: &Strings) {
        let (dot_color, badge_label, pulse) = if self.closing_started.is_some() {
            (STATUS_AMBER, s.status_stopped, None)
        } else {
            let phase = self.started_at.elapsed().as_secs_f32() * 3.0;
            match self.status {
                HostStatus::Scanning => (STATUS_AMBER, s.status_scanning, Some(phase)),
                HostStatus::Connecting => (STATUS_AMBER, s.status_connecting, Some(phase)),
                HostStatus::Active(_) => (STATUS_GREEN, s.status_active, None),
                HostStatus::Error(_) => (STATUS_RED, s.status_error, None),
                HostStatus::Stopped => (TEXT_SECONDARY, s.status_stopped, None),
            }
        };

        ui.horizontal(|ui| {
            paint_brand_mark(ui, 30.0);
            ui.add_space(2.0);
            ui.label(
                RichText::new(s.app_title)
                    .size(18.0)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                paint_lang_selector(ui, &mut self.lang);
            });
        });

        ui.add_space(10.0);
        paint_status_badge(ui, dot_color, badge_label, pulse);
    }

    fn render_scanning_card(&self, ui: &mut egui::Ui, s: &Strings) {
        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(s.scanning_title)
                    .size(16.0)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.add_space(12.0);

            ui.horizontal(|ui| {
                paint_step_number(ui, "1");
                ui.add_space(4.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(s.scanning_step1)
                            .size(13.5)
                            .color(TEXT_PRIMARY),
                    )
                    .wrap(),
                );
            });

            ui.add_space(10.0);

            ui.horizontal(|ui| {
                paint_step_number(ui, "2");
                ui.add_space(4.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(s.scanning_step2)
                            .size(13.5)
                            .color(TEXT_PRIMARY),
                    )
                    .wrap(),
                );
            });

            ui.add_space(14.0);

            Frame::new()
                .fill(SURFACE_SUBTLE)
                .stroke(Stroke::new(1.0, BORDER_CRISP))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::same(11))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add(
                        egui::Label::new(
                            RichText::new(s.scanning_note)
                                .size(12.0)
                                .color(TEXT_SECONDARY),
                        )
                        .wrap(),
                    );
                });
        });
    }

    fn render_connecting_card(&self, ui: &mut egui::Ui, s: &Strings) {
        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(s.connecting_title)
                    .size(16.0)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.add_space(8.0);
            ui.add(
                egui::Label::new(
                    RichText::new(s.connecting_body)
                        .size(13.5)
                        .color(TEXT_SECONDARY),
                )
                .wrap(),
            );
        });
    }

    fn render_active_view(&mut self, ui: &mut egui::Ui, info: &ActiveSessionInfo, s: &Strings) {
        // 1. Hero Address Card
        hero_card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(s.address_section)
                    .size(11.0)
                    .strong()
                    .color(COPPER_HOVER),
            );
            ui.add_space(6.0);

            Frame::new()
                .fill(BG_CARBON)
                .stroke(Stroke::new(1.0, BORDER_CRISP))
                .corner_radius(CornerRadius::same(9))
                .inner_margin(Margin::symmetric(12, 11))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.with_layout(egui::Layout::top_down(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(&info.public_address)
                                .font(FontId::monospace(23.0))
                                .strong()
                                .color(TEXT_PRIMARY),
                        );
                    });
                });

            ui.add_space(6.0);
            ui.label(
                RichText::new(s.address_hint)
                    .size(12.0)
                    .color(TEXT_SECONDARY),
            );
            ui.add_space(10.0);

            let copied = self.is_copied_active();
            let btn_text = if copied {
                s.copied_button
            } else {
                s.copy_button
            };
            if paint_copper_button(ui, btn_text, copied).clicked() {
                self.trigger_copy(&info.public_address);
            }
        });

        ui.add_space(10.0);

        // 2. Your World Card
        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(s.world_section)
                    .size(11.0)
                    .strong()
                    .color(TEXT_SECONDARY),
            );
            ui.add_space(6.0);

            let world_title = if info.world_name.is_empty() {
                s.default_world_name
            } else {
                info.world_name.as_str()
            };
            ui.label(
                RichText::new(world_title)
                    .size(16.0)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.add_space(8.0);

            // Key-value rows: Host + Players
            ui.horizontal(|ui| {
                if !info.host_name.is_empty() {
                    ui.label(
                        RichText::new(format!("{}:", s.host_label))
                            .size(12.5)
                            .color(TEXT_SECONDARY),
                    );
                    ui.label(
                        RichText::new(&info.host_name)
                            .size(12.5)
                            .strong()
                            .color(TEXT_PRIMARY),
                    );
                    ui.add_space(12.0);
                }

                ui.label(
                    RichText::new(format!("{}:", s.players_label))
                        .size(12.5)
                        .color(TEXT_SECONDARY),
                );
                let players_text = if info.max_players > 0 {
                    format!("{}/{}", info.players, info.max_players)
                } else {
                    info.active_peers.to_string()
                };
                ui.label(
                    RichText::new(players_text)
                        .size(12.5)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
            });

            if info.active_peers > 0 {
                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{}:", s.connected_friends_label))
                            .size(12.0)
                            .color(TEXT_SECONDARY),
                    );
                    ui.label(
                        RichText::new(info.active_peers.to_string())
                            .size(12.0)
                            .strong()
                            .color(STATUS_GREEN),
                    );
                });
            }

            ui.add_space(10.0);

            // Badges row: password + version
            ui.horizontal_wrapped(|ui| {
                if info.password_required {
                    paint_badge_pill(
                        ui,
                        Color32::from_rgba_unmultiplied(0xF5, 0x9E, 0x0B, 28),
                        Color32::from_rgba_unmultiplied(0xF5, 0x9E, 0x0B, 90),
                        STATUS_AMBER,
                        s.password_yes,
                    );
                } else {
                    paint_badge_pill(
                        ui,
                        Color32::from_rgba_unmultiplied(0x34, 0xD3, 0x99, 26),
                        Color32::from_rgba_unmultiplied(0x34, 0xD3, 0x99, 85),
                        STATUS_GREEN,
                        s.password_no,
                    );
                }

                if !info.game_version.is_empty() {
                    let version_label = format!("SC {}", info.game_version);
                    paint_badge_pill(
                        ui,
                        SURFACE_SUBTLE,
                        BORDER_CRISP,
                        TEXT_SECONDARY,
                        &version_label,
                    );
                }
            });
        });

        ui.add_space(10.0);

        // 3. Live Public Visibility Toggle Card
        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            let mut is_public = self.desired_public;

            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(s.visibility_title)
                            .size(14.0)
                            .strong()
                            .color(TEXT_PRIMARY),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if paint_toggle_switch(ui, &mut is_public) {
                        self.desired_public = is_public;
                        if let Some(ref handle) = self.handle {
                            let _ = handle.set_public(is_public);
                        }
                    }
                });
            });

            ui.add_space(6.0);
            ui.add(
                egui::Label::new(
                    RichText::new(s.visibility_subtitle)
                        .size(12.0)
                        .color(TEXT_SECONDARY),
                )
                .wrap(),
            );
            ui.add_space(8.0);

            if info.is_public {
                paint_badge_pill(
                    ui,
                    Color32::from_rgba_unmultiplied(0xE0, 0x8E, 0x45, 28),
                    Color32::from_rgba_unmultiplied(0xE0, 0x8E, 0x45, 100),
                    COPPER_HOVER,
                    s.visibility_public_badge,
                );
            } else {
                paint_badge_pill(
                    ui,
                    SURFACE_SUBTLE,
                    BORDER_CRISP,
                    TEXT_SECONDARY,
                    s.visibility_private_badge,
                );
            }
        });
    }

    fn render_error_card(&mut self, ui: &mut egui::Ui, err: FriendlyError, s: &Strings) {
        let (title, body) = s.error_copy(err);
        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(title).size(16.0).strong().color(STATUS_RED));
            ui.add_space(8.0);
            ui.add(egui::Label::new(RichText::new(body).size(13.5).color(TEXT_SECONDARY)).wrap());
            ui.add_space(14.0);
            if paint_copper_button(ui, s.retry_button, false).clicked() {
                self.start_engine();
            }
        });
    }

    fn render_footer(&mut self, ui: &mut egui::Ui, s: &Strings) {
        let closing = self.closing_started.is_some();
        ui.horizontal(|ui| {
            let btn_label = if closing {
                s.closing_label
            } else {
                s.stop_and_close
            };
            if paint_secondary_button(ui, btn_label, !closing).clicked() {
                self.begin_graceful_close();
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let link_resp = ui
                    .add(
                        egui::Label::new(
                            RichText::new(s.web_link_label)
                                .size(12.0)
                                .color(COPPER)
                                .underline(),
                        )
                        .sense(egui::Sense::click()),
                    )
                    .on_hover_cursor(CursorIcon::PointingHand);
                if link_resp.clicked() {
                    open_external_url(WEB_DIRECTORY_URL);
                }
            });
        });
    }
}

impl eframe::App for Sc25HostApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        BG_CARBON.to_normalized_gamma_f32()
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.sync_status();

        // Intercept window X close button so we can send Unregister cleanly before exiting.
        if ctx.input(|i| i.viewport().close_requested()) && !self.allow_close {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.begin_graceful_close();
        }

        if let Some(started) = self.closing_started {
            if self.engine_finished() || started.elapsed() >= SHUTDOWN_GRACE_TIMEOUT {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            } else {
                ctx.request_repaint_after(Duration::from_millis(25));
            }
            return;
        }

        // Low-overhead periodic repaints only for subtle scanning/connecting pulse or copy banner timer.
        if matches!(self.status, HostStatus::Scanning | HostStatus::Connecting) {
            ctx.request_repaint_after(Duration::from_millis(200));
        } else if let Some(until) = self.copied_until {
            let now = Instant::now();
            if now < until {
                ctx.request_repaint_after(until.saturating_duration_since(now));
            } else {
                self.copied_until = None;
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let s = Strings::for_lang(self.lang);
        let status_snapshot = self.status.clone();

        egui::Panel::bottom("footer_panel")
            .frame(Frame::new().fill(BG_CARBON).inner_margin(Margin {
                left: 18,
                right: 18,
                top: 8,
                bottom: 16,
            }))
            .show_separator_line(false)
            .show(ui, |ui| {
                self.render_footer(ui, s);
            });

        egui::CentralPanel::default()
            .frame(Frame::new().fill(BG_CARBON).inner_margin(Margin {
                left: 18,
                right: 18,
                top: 18,
                bottom: 8,
            }))
            .show(ui, |ui| {
                self.render_header(ui, s);
                ui.add_space(14.0);

                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| match &status_snapshot {
                        HostStatus::Scanning => self.render_scanning_card(ui, s),
                        HostStatus::Connecting => self.render_connecting_card(ui, s),
                        HostStatus::Active(info) => self.render_active_view(ui, info, s),
                        HostStatus::Error(err) => self.render_error_card(ui, *err, s),
                        HostStatus::Stopped => {
                            card_frame().show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.label(
                                    RichText::new(s.closing_label)
                                        .size(14.0)
                                        .color(TEXT_SECONDARY),
                                );
                            });
                        }
                    });
            });
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.stop_engine_handles();
        if let Some(rt) = self.runtime.take() {
            rt.shutdown_timeout(SHUTDOWN_GRACE_TIMEOUT);
        }
    }
}

fn main() -> eframe::Result {
    let viewport = egui::ViewportBuilder::default()
        .with_title("SC25 Host")
        .with_inner_size([440.0, 560.0])
        .with_min_inner_size([400.0, 500.0])
        .with_max_inner_size([560.0, 720.0])
        .with_icon(Arc::new(icon::window_icon_data()));

    let options = eframe::NativeOptions {
        viewport,
        centered: true,
        persist_window: false,
        ..Default::default()
    };

    eframe::run_native(
        "SC25 Host",
        options,
        Box::new(|cc| Ok(Box::new(Sc25HostApp::new(cc)))),
    )
}
