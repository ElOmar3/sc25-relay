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
    copy_text_to_clipboard, normalize_local_port, parse_optional_local_port, spawn_host_engine,
    ActiveSessionInfo, FriendlyError, HostConfig, HostHandle, HostStatus, ScanReason,
    DEFAULT_RELAY_ADDR, RELAY_ENV_VAR,
};
use tokio::task::JoinHandle;

use crate::i18n::{Language, Strings};
use crate::theme::{
    apply_carbon_theme, card_frame, hero_card_frame, paint_badge_pill, paint_brand_mark,
    paint_compact_copper_button, paint_copper_button, paint_copper_button_enabled,
    paint_lang_selector, paint_secondary_button, paint_status_badge, paint_step_number,
    paint_toggle_switch, BG_CARBON, BORDER_CRISP, CARD_BG, COPPER, COPPER_HOVER, STATUS_AMBER,
    STATUS_GREEN, STATUS_RED, SURFACE_SUBTLE, TEXT_PRIMARY, TEXT_SECONDARY,
};

const WEB_DIRECTORY_URL: &str = "https://sc25-web.pages.dev/";
const COPY_FEEDBACK_DURATION: Duration = Duration::from_secs(2);
const PASSWORD_SYNC_FEEDBACK_DURATION: Duration = Duration::from_secs(3);
const SHUTDOWN_GRACE_TIMEOUT: Duration = Duration::from_millis(500);
const GUI_MAX_REGISTER_ATTEMPTS: u32 = 6;
const MAX_PASSWORD_INPUT_CHARS: usize = 48;
const MAX_PORT_INPUT_CHARS: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
enum GuiStatus {
    Idle,
    Engine(HostStatus),
}

fn build_gui_host_config(local_port: Option<u16>) -> HostConfig {
    let relay = std::env::var(RELAY_ENV_VAR)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_RELAY_ADDR.to_owned());

    let mut cfg = HostConfig::new(relay);
    cfg.local_port = normalize_local_port(local_port);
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
    status: GuiStatus,
    desired_public: bool,
    share_password: bool,
    password_input: String,
    password_synced_until: Option<Instant>,
    advanced_open: bool,
    local_port_input: String,
    active_local_port: Option<u16>,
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

        Self {
            runtime,
            handle: None,
            engine_task: None,
            watcher_task: None,
            egui_ctx: cc.egui_ctx.clone(),
            lang: Language::Es,
            status: GuiStatus::Idle,
            desired_public: false,
            share_password: false,
            password_input: String::new(),
            password_synced_until: None,
            advanced_open: false,
            local_port_input: String::new(),
            active_local_port: None,
            auto_copied_address: None,
            copied_until: None,
            closing_started: None,
            allow_close: false,
            started_at: Instant::now(),
        }
    }

    fn is_idle(&self) -> bool {
        matches!(self.status, GuiStatus::Idle)
    }

    fn parsed_local_port(&self) -> Result<Option<u16>, String> {
        parse_optional_local_port(&self.local_port_input)
    }

    fn reset_password_ui(&mut self) {
        self.share_password = false;
        self.password_input.clear();
        self.password_synced_until = None;
    }

    fn apply_public_password(&mut self) {
        let trimmed = self.password_input.trim().to_owned();
        if trimmed.is_empty() {
            if let Some(ref handle) = self.handle {
                let _ = handle.set_public_password(None);
            }
            self.password_synced_until = None;
            return;
        }
        if let Some(ref handle) = self.handle {
            let _ = handle.set_public_password(Some(trimmed));
        }
        self.password_synced_until = Some(Instant::now() + PASSWORD_SYNC_FEEDBACK_DURATION);
    }

    fn start_engine(&mut self) {
        let Ok(local_port) = self.parsed_local_port() else {
            return;
        };

        self.stop_engine_handles();

        let Some(ref rt) = self.runtime else {
            self.status = GuiStatus::Engine(HostStatus::Error(FriendlyError::ServiceUnavailable));
            return;
        };

        let mut cfg = build_gui_host_config(local_port);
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

        self.active_local_port = local_port;
        self.status = GuiStatus::Engine(HostStatus::Scanning {
            reason: ScanReason::Initial,
        });
        self.auto_copied_address = None;
        self.copied_until = None;
        self.reset_password_ui();
        self.handle = Some(handle);
        self.engine_task = Some(engine_task);
        self.watcher_task = Some(watcher_task);
    }

    fn stop_engine_to_idle(&mut self) {
        self.stop_engine_handles();
        self.handle = None;
        self.active_local_port = None;
        self.auto_copied_address = None;
        self.copied_until = None;
        self.reset_password_ui();
        self.status = GuiStatus::Idle;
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
        if self.is_idle() {
            self.allow_close = true;
            self.egui_ctx
                .send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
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
        let was_active = matches!(self.status, GuiStatus::Engine(HostStatus::Active(_)));
        if let Some(ref handle) = self.handle {
            self.status = GuiStatus::Engine(handle.status());
        }

        // Auto-copy to clipboard the first time we obtain a live public address, and reset
        // transient password UI if the world closes or stops requiring a password.
        let active_snapshot = match &self.status {
            GuiStatus::Engine(HostStatus::Active(info)) => {
                Some((info.public_address.clone(), info.password_required))
            }
            _ => None,
        };
        if let Some((public_address, password_required)) = active_snapshot {
            let needs_auto_copy = self
                .auto_copied_address
                .as_deref()
                .map(|prev| prev != public_address.as_str())
                .unwrap_or(true);
            if needs_auto_copy {
                self.auto_copied_address = Some(public_address.clone());
                self.trigger_copy(&public_address);
            }
            if !password_required || !self.desired_public {
                self.reset_password_ui();
            }
        } else if was_active {
            self.auto_copied_address = None;
            self.copied_until = None;
            self.reset_password_ui();
        }
    }

    fn is_copied_active(&self) -> bool {
        self.copied_until
            .map(|until| Instant::now() < until)
            .unwrap_or(false)
    }

    fn is_password_sync_banner_active(&self) -> bool {
        self.password_synced_until
            .map(|until| Instant::now() < until)
            .unwrap_or(false)
    }

    fn engine_finished(&self) -> bool {
        matches!(
            self.status,
            GuiStatus::Idle | GuiStatus::Engine(HostStatus::Stopped | HostStatus::Error(_))
        ) || self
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
            match &self.status {
                GuiStatus::Idle => (TEXT_SECONDARY, s.status_idle, None),
                GuiStatus::Engine(HostStatus::Scanning { .. }) => {
                    (STATUS_AMBER, s.status_scanning, Some(phase))
                }
                GuiStatus::Engine(HostStatus::Connecting) => {
                    (STATUS_AMBER, s.status_connecting, Some(phase))
                }
                GuiStatus::Engine(HostStatus::Active(_)) => (STATUS_GREEN, s.status_active, None),
                GuiStatus::Engine(HostStatus::Error(_)) => (STATUS_RED, s.status_error, None),
                GuiStatus::Engine(HostStatus::Stopped) => (TEXT_SECONDARY, s.status_stopped, None),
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

    fn render_idle_card(&mut self, ui: &mut egui::Ui, s: &Strings) {
        let port_valid = self.parsed_local_port().is_ok();

        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(s.idle_title)
                    .size(16.0)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.add_space(12.0);

            for (num, text) in [
                ("1", s.idle_step1),
                ("2", s.idle_step2),
                ("3", s.idle_step3),
            ] {
                ui.horizontal(|ui| {
                    paint_step_number(ui, num);
                    ui.add_space(4.0);
                    ui.add(
                        egui::Label::new(RichText::new(text).size(13.5).color(TEXT_PRIMARY)).wrap(),
                    );
                });
                ui.add_space(8.0);
            }

            ui.add_space(8.0);
            if paint_copper_button_enabled(ui, s.start_host_button, false, port_valid).clicked() {
                self.start_engine();
            }
        });
    }

    fn render_advanced_options(&mut self, ui: &mut egui::Ui, s: &Strings) {
        let is_idle = self.is_idle();
        let parsed = self.parsed_local_port();
        let active_badge_port = if is_idle {
            parsed.as_ref().ok().copied().flatten()
        } else {
            self.active_local_port
        };

        Frame::new()
            .fill(CARD_BG)
            .stroke(Stroke::new(1.0, BORDER_CRISP))
            .corner_radius(CornerRadius::same(11))
            .inner_margin(Margin::symmetric(14, 10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());

                let chevron = if self.advanced_open { "▾" } else { "▸" };
                let header_text = format!("{chevron}  {}", s.advanced_options_title);
                let header_row = ui.horizontal(|ui| {
                    let resp = ui
                        .add(
                            egui::Label::new(
                                RichText::new(header_text)
                                    .size(12.5)
                                    .strong()
                                    .color(TEXT_SECONDARY),
                            )
                            .sense(egui::Sense::click()),
                        )
                        .on_hover_cursor(CursorIcon::PointingHand);

                    if !self.advanced_open {
                        if let Some(port) = active_badge_port {
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    let badge = format!("{} {port}", s.game_port_badge_prefix);
                                    paint_badge_pill(
                                        ui,
                                        Color32::from_rgba_unmultiplied(0xE0, 0x8E, 0x45, 24),
                                        Color32::from_rgba_unmultiplied(0xE0, 0x8E, 0x45, 95),
                                        COPPER_HOVER,
                                        &badge,
                                    );
                                },
                            );
                        }
                    }

                    resp
                });

                if header_row.inner.clicked() {
                    self.advanced_open = !self.advanced_open;
                }

                if self.advanced_open {
                    ui.add_space(10.0);
                    let (divider_rect, _) = ui.allocate_exact_size(
                        egui::Vec2::new(ui.available_width(), 1.0),
                        egui::Sense::hover(),
                    );
                    ui.painter().rect_filled(divider_rect, 0.0, BORDER_CRISP);
                    ui.add_space(10.0);

                    ui.label(
                        RichText::new(s.game_port_label)
                            .size(12.5)
                            .strong()
                            .color(TEXT_PRIMARY),
                    );
                    ui.add_space(6.0);

                    ui.add_enabled_ui(is_idle, |ui| {
                        let resp = ui.add_sized(
                            egui::Vec2::new(ui.available_width(), 32.0),
                            egui::TextEdit::singleline(&mut self.local_port_input)
                                .char_limit(MAX_PORT_INPUT_CHARS)
                                .hint_text(
                                    RichText::new(s.game_port_placeholder)
                                        .size(12.5)
                                        .color(TEXT_SECONDARY),
                                )
                                .margin(Margin::symmetric(10, 6)),
                        );
                        if resp.changed() {
                            self.local_port_input.retain(|c| c.is_ascii_digit());
                        }
                    });

                    ui.add_space(6.0);
                    if !is_idle {
                        ui.add(
                            egui::Label::new(
                                RichText::new(s.game_port_locked_hint)
                                    .size(11.5)
                                    .color(TEXT_SECONDARY),
                            )
                            .wrap(),
                        );
                    } else if parsed.is_err() {
                        ui.add(
                            egui::Label::new(
                                RichText::new(s.game_port_invalid)
                                    .size(11.5)
                                    .color(STATUS_RED),
                            )
                            .wrap(),
                        );
                    } else {
                        ui.add(
                            egui::Label::new(
                                RichText::new(s.game_port_helper)
                                    .size(11.5)
                                    .color(TEXT_SECONDARY),
                            )
                            .wrap(),
                        );
                    }
                }
            });
    }

    fn render_scanning_card(&mut self, ui: &mut egui::Ui, reason: ScanReason, s: &Strings) {
        let custom_port = self.active_local_port;
        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());

            if reason == ScanReason::WorldClosed {
                Frame::new()
                    .fill(Color32::from_rgba_unmultiplied(0xF5, 0x9E, 0x0B, 24))
                    .stroke(Stroke::new(
                        1.0,
                        Color32::from_rgba_unmultiplied(0xF5, 0x9E, 0x0B, 95),
                    ))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(11))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.add(
                            egui::Label::new(
                                RichText::new(s.world_closed_notice)
                                    .size(12.5)
                                    .color(STATUS_AMBER),
                            )
                            .wrap(),
                        );
                    });
                ui.add_space(12.0);
            }

            if let Some(port) = custom_port {
                let notice = s
                    .custom_port_scanning_notice
                    .replace("{port}", &port.to_string());
                Frame::new()
                    .fill(Color32::from_rgba_unmultiplied(0xF5, 0x9E, 0x0B, 20))
                    .stroke(Stroke::new(
                        1.0,
                        Color32::from_rgba_unmultiplied(0xF5, 0x9E, 0x0B, 85),
                    ))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(11))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.add(
                            egui::Label::new(RichText::new(notice).size(12.5).color(STATUS_AMBER))
                                .wrap(),
                        );
                    });
                ui.add_space(12.0);
            }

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

            ui.add_space(14.0);
            if paint_secondary_button(ui, s.stop_button, true).clicked() {
                self.stop_engine_to_idle();
            }
        });
    }

    fn render_connecting_card(&mut self, ui: &mut egui::Ui, s: &Strings) {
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
            ui.add_space(14.0);
            if paint_secondary_button(ui, s.stop_button, true).clicked() {
                self.stop_engine_to_idle();
            }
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
                        if !is_public {
                            self.reset_password_ui();
                        }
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

            // Optional shared public password block (strictly opt-in, only when public + world has password)
            if self.desired_public && info.password_required {
                ui.add_space(12.0);
                let (divider_rect, _) = ui.allocate_exact_size(
                    egui::Vec2::new(ui.available_width(), 1.0),
                    egui::Sense::hover(),
                );
                ui.painter().rect_filled(divider_rect, 0.0, BORDER_CRISP);
                ui.add_space(10.0);

                let mut share_pw = self.share_password;
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(s.share_password_title)
                            .size(13.0)
                            .strong()
                            .color(TEXT_PRIMARY),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if paint_toggle_switch(ui, &mut share_pw) {
                            self.share_password = share_pw;
                            if !share_pw {
                                self.password_synced_until = None;
                                if let Some(ref handle) = self.handle {
                                    let _ = handle.set_public_password(None);
                                }
                            }
                        }
                    });
                });

                if self.share_password {
                    ui.add_space(8.0);
                    let mut submit_now = false;
                    let apply_enabled = !self.password_input.trim().is_empty();

                    ui.horizontal(|ui| {
                        let input_width = (ui.available_width() - 84.0).max(120.0);
                        let resp = ui.add_sized(
                            egui::Vec2::new(input_width, 30.0),
                            egui::TextEdit::singleline(&mut self.password_input)
                                .char_limit(MAX_PASSWORD_INPUT_CHARS)
                                .hint_text(
                                    RichText::new(s.share_password_hint)
                                        .size(12.5)
                                        .color(TEXT_SECONDARY),
                                )
                                .margin(Margin::symmetric(10, 6)),
                        );
                        if resp.lost_focus()
                            && ui.input(|i| i.key_pressed(egui::Key::Enter))
                            && apply_enabled
                        {
                            submit_now = true;
                        }
                        if paint_compact_copper_button(ui, s.share_password_apply, apply_enabled)
                            .clicked()
                        {
                            submit_now = true;
                        }
                    });

                    if submit_now {
                        self.apply_public_password();
                    }

                    ui.add_space(6.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(s.share_password_warning)
                                .size(11.5)
                                .color(STATUS_AMBER),
                        )
                        .wrap(),
                    );

                    if self.is_password_sync_banner_active() || info.public_password.is_some() {
                        ui.add_space(6.0);
                        paint_badge_pill(
                            ui,
                            Color32::from_rgba_unmultiplied(0x34, 0xD3, 0x99, 26),
                            Color32::from_rgba_unmultiplied(0x34, 0xD3, 0x99, 85),
                            STATUS_GREEN,
                            s.share_password_synced,
                        );
                    }
                }
            }
        });

        ui.add_space(10.0);
        if paint_secondary_button(ui, s.stop_button, true).clicked() {
            self.stop_engine_to_idle();
        }
    }

    fn render_error_card(&mut self, ui: &mut egui::Ui, err: FriendlyError, s: &Strings) {
        let (title, body) = s.error_copy(err);
        let port_valid = self.parsed_local_port().is_ok();
        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(title).size(16.0).strong().color(STATUS_RED));
            ui.add_space(8.0);
            ui.add(egui::Label::new(RichText::new(body).size(13.5).color(TEXT_SECONDARY)).wrap());
            ui.add_space(14.0);
            if paint_copper_button_enabled(ui, s.retry_button, false, port_valid).clicked() {
                self.start_engine();
            }
            ui.add_space(8.0);
            if paint_secondary_button(ui, s.stop_button, true).clicked() {
                self.stop_engine_to_idle();
            }
        });
    }

    fn render_footer(&mut self, ui: &mut egui::Ui, s: &Strings) {
        let closing = self.closing_started.is_some();
        let is_idle = self.is_idle();
        ui.horizontal(|ui| {
            let btn_label = if closing {
                s.closing_label
            } else if is_idle {
                s.close_button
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

        // Low-overhead periodic repaints only for subtle scanning/connecting pulse or feedback timers.
        if matches!(
            self.status,
            GuiStatus::Engine(HostStatus::Scanning { .. } | HostStatus::Connecting)
        ) {
            ctx.request_repaint_after(Duration::from_millis(200));
        } else {
            let now = Instant::now();
            let mut next_wake: Option<Duration> = None;

            if let Some(until) = self.copied_until {
                if now < until {
                    next_wake = Some(until.saturating_duration_since(now));
                } else {
                    self.copied_until = None;
                }
            }

            if let Some(until) = self.password_synced_until {
                if now < until {
                    let rem = until.saturating_duration_since(now);
                    next_wake = Some(next_wake.map_or(rem, |prev| prev.min(rem)));
                } else {
                    self.password_synced_until = None;
                }
            }

            if let Some(delay) = next_wake {
                ctx.request_repaint_after(delay);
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
                    .show(ui, |ui| {
                        match &status_snapshot {
                            GuiStatus::Idle => {
                                self.render_idle_card(ui, s);
                            }
                            GuiStatus::Engine(HostStatus::Scanning { reason }) => {
                                self.render_scanning_card(ui, *reason, s);
                            }
                            GuiStatus::Engine(HostStatus::Connecting) => {
                                self.render_connecting_card(ui, s);
                            }
                            GuiStatus::Engine(HostStatus::Active(info)) => {
                                self.render_active_view(ui, info, s);
                            }
                            GuiStatus::Engine(HostStatus::Error(err)) => {
                                self.render_error_card(ui, *err, s);
                            }
                            GuiStatus::Engine(HostStatus::Stopped) => {
                                card_frame().show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.label(
                                        RichText::new(s.closing_label)
                                            .size(14.0)
                                            .color(TEXT_SECONDARY),
                                    );
                                });
                            }
                        }

                        ui.add_space(10.0);
                        self.render_advanced_options(ui, s);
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
        .with_inner_size([440.0, 620.0])
        .with_min_inner_size([400.0, 520.0])
        .with_max_inner_size([560.0, 780.0])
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

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn gui_host_config_handles_automatic_and_custom_local_ports() {
        let auto_cfg = build_gui_host_config(None);
        assert_eq!(auto_cfg.local_port, None);
        assert!(auto_cfg.validate().is_ok());

        let zero_cfg = build_gui_host_config(Some(0));
        assert_eq!(zero_cfg.local_port, None);
        assert!(zero_cfg.validate().is_ok());

        let custom_cfg = build_gui_host_config(Some(45123));
        assert_eq!(custom_cfg.local_port, Some(45123));
        assert!(custom_cfg.validate().is_ok());
    }
}
