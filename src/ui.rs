//! Native high-DPI desktop UI powered by eframe / egui.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use eframe::egui::{
    self, Align, Align2, Button, Color32, ComboBox, CornerRadius, CursorIcon, FontData,
    FontDefinitions, FontFamily, FontId, Frame, Grid, Id, Key, Layout, Margin, Popup, PopupAnchor,
    PopupCloseBehavior, Rect, RichText, ScrollArea, Sense, Shadow, Shape, Stroke, StrokeKind,
    TextEdit, TextStyle, Ui, UiBuilder, Vec2, epaint, pos2, vec2,
};

use campus_wlan_tool::network::{self, CancelToken};
use campus_wlan_tool::settings::{
    CARRIERS, CONNECTION_MODES, DEFAULT_CARRIER, MAX_INTERVAL, Profile, Settings, SettingsStore,
    base_account, carrier_label, local_timestamp, mode_label, open_url, set_startup,
    startup_enabled,
};

pub const TITLE: &str = "校园网连接工具";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const AUTHOR: &str = "mikuay12";
pub const LICENSE_NAME: &str = "PolyForm Noncommercial 1.0.0";
pub const REPO_URL: &str = "https://github.com/mikuay12/JXUSTNetworkTool";

const BOLD_FAMILY: &str = "bold";

const BACKGROUND: Color32 = Color32::from_rgb(240, 244, 249);
const CARD: Color32 = Color32::WHITE;
const CARD_BORDER: Color32 = Color32::from_rgb(218, 227, 238);
const INPUT_BORDER: Color32 = Color32::from_rgb(196, 209, 225);
const INPUT_HOVER_BORDER: Color32 = Color32::from_rgb(122, 158, 214);
const DIVIDER: Color32 = Color32::from_rgb(232, 238, 245);

const INK: Color32 = Color32::from_rgb(20, 38, 64);
const BODY_TEXT: Color32 = Color32::from_rgb(48, 64, 86);
const MUTED: Color32 = Color32::from_rgb(94, 114, 138);
const TIMESTAMP_COLOR: Color32 = Color32::from_rgb(142, 159, 180);

const BLUE: Color32 = Color32::from_rgb(23, 89, 207);
const BLUE_HOVER: Color32 = Color32::from_rgb(18, 74, 178);
const BLUE_TINT: Color32 = Color32::from_rgb(234, 242, 254);
const BLUE_ACTIVE: Color32 = Color32::from_rgb(217, 232, 253);

const GREEN: Color32 = Color32::from_rgb(21, 128, 61);
const AMBER_BG: Color32 = Color32::from_rgb(254, 243, 199);
const AMBER_INK: Color32 = Color32::from_rgb(180, 83, 9);
const IDLE_BG: Color32 = Color32::from_rgb(226, 232, 240);
const IDLE_INK: Color32 = Color32::from_rgb(71, 85, 105);

const DANGER: Color32 = Color32::from_rgb(200, 38, 46);
const DANGER_BG: Color32 = Color32::from_rgb(254, 226, 226);
const DISABLED_BG: Color32 = Color32::from_rgb(222, 231, 243);
const DISABLED_TEXT: Color32 = Color32::from_rgb(148, 163, 184);
const TIP_BG: Color32 = Color32::from_rgb(245, 248, 252);

const CONTROL_HEIGHT: f32 = 30.0;
const ACTION_HEIGHT: f32 = 32.0;
const LABEL_WIDTH: f32 = 60.0;
const LABEL_GAP: f32 = 8.0;
const MAX_LOG_LINES: usize = 250;

#[derive(Clone)]
enum JobSpec {
    Monitor {
        profile: Profile,
        mode: String,
        interval: u64,
    },
    Logout {
        profile: Profile,
    },
}

enum ActiveJobKind {
    Monitor { mode: String },
    Logout,
}

struct ActiveJob {
    id: u64,
    kind: ActiveJobKind,
    cancel: CancelToken,
}

enum WorkerEvent {
    Log(String),
    Finished(u64),
}

struct LogEntry {
    timestamp: String,
    message: String,
}

#[derive(Clone, Copy)]
enum StatusTone {
    Active,
    Busy,
    Idle,
}

pub struct CampusApp {
    ctx: egui::Context,
    store: SettingsStore,
    storage_available: bool,
    settings: Settings,

    account: String,
    form_account: String,
    password: String,
    show_password: bool,
    carrier: String,
    mode: String,
    interval_text: String,
    startup: bool,
    show_about: bool,

    logs: VecDeque<LogEntry>,
    active_job: Option<ActiveJob>,
    pending_job: Option<JobSpec>,
    next_job_id: u64,
    tx: Sender<WorkerEvent>,
    rx: Receiver<WorkerEvent>,
}

impl CampusApp {
    pub fn new(ctx: &egui::Context, default_mode: &str) -> Self {
        configure_style(ctx);

        let store = SettingsStore::default_store();
        let (settings, storage_available) = match store.load(default_mode) {
            Ok(loaded) => (loaded, true),
            Err(_) => (Settings::with_mode(default_mode), false),
        };

        let (tx, rx) = mpsc::channel();
        let initial_interval = settings.interval.to_string();
        let initial_mode = settings.mode.clone();
        let initial_account = settings.last_account.clone();

        let mut app = Self {
            ctx: ctx.clone(),
            store,
            storage_available,
            settings,
            account: String::new(),
            form_account: String::new(),
            password: String::new(),
            show_password: false,
            carrier: DEFAULT_CARRIER.to_owned(),
            mode: initial_mode,
            interval_text: initial_interval,
            startup: false,
            show_about: false,
            logs: VecDeque::with_capacity(MAX_LOG_LINES + 1),
            active_job: None,
            pending_job: None,
            next_job_id: 1,
            tx,
            rx,
        };

        app.account = initial_account;
        app.sync_account_fields();

        match startup_enabled() {
            Ok(enabled) => app.startup = enabled,
            Err(_) => app.log("无法读取 Windows 开机启动设置。"),
        }

        if !app.storage_available {
            app.log("无法读取已保存的账号。请先移出本地加密数据文件，再重新打开软件。");
        }

        if let Some(profile) = app
            .settings
            .profiles
            .get(&app.settings.last_account)
            .cloned()
        {
            let mode = app.settings.mode.clone();
            let interval = app.settings.interval;
            app.launch(JobSpec::Monitor {
                profile,
                mode,
                interval,
            });
        } else {
            app.log("输入校园网账号和密码，选择运营商和连接方式后开始运行。");
        }

        app
    }

    fn sync_account_fields(&mut self) {
        let account = base_account(&self.account);
        if account == self.form_account {
            return;
        }
        self.form_account = account.clone();
        if let Some(profile) = self.settings.profiles.get(&account) {
            self.password = profile.password.clone();
            self.carrier = profile.carrier.clone();
        } else {
            self.password.clear();
            self.carrier = DEFAULT_CARRIER.to_owned();
        }
    }

    fn current_profile(&mut self) -> Option<Profile> {
        let account = base_account(&self.account);
        if account.is_empty() || self.password.is_empty() {
            self.log("请输入账号和密码。");
            return None;
        }
        Some(Profile::new(
            account,
            self.password.clone(),
            self.carrier.clone(),
        ))
    }

    fn commit(&mut self, next: Settings) -> bool {
        if !self.storage_available {
            self.log("加密存储不可用，无法保存此次修改。");
            return false;
        }
        if next == self.settings {
            return true;
        }
        if self.store.save(&next).is_err() {
            self.log("无法保存加密设置，请检查本地用户目录权限。");
            return false;
        }
        self.settings = next;
        true
    }

    fn remember(&mut self, profile: &Profile, mode: Option<&str>, interval: Option<u64>) -> bool {
        let mut next = self.settings.clone();
        next.profiles
            .insert(profile.account.clone(), profile.clone());
        next.last_account = profile.account.clone();
        if let Some(m) = mode {
            next.mode = m.to_owned();
        }
        if let Some(i) = interval {
            next.interval = i;
        }
        self.commit(next)
    }

    fn save_account(&mut self) {
        if let Some(profile) = self.current_profile()
            && self.remember(&profile, None, None)
        {
            self.account = profile.account.clone();
            self.form_account = profile.account;
            self.log("账号已加密保存。");
        }
    }

    fn delete_account(&mut self, account: &str) {
        if !self.settings.profiles.contains_key(account) {
            return;
        }
        let mut next = self.settings.clone();
        next.profiles.remove(account);
        if next.last_account == account {
            next.last_account = next.profiles.keys().next().cloned().unwrap_or_default();
        }
        if self.commit(next) {
            if self.form_account == account {
                self.account.clear();
                self.form_account.clear();
                self.password.clear();
                self.carrier = DEFAULT_CARRIER.to_owned();
            }
            self.log(format!("已删除已保存账号：{account}。"));
        }
    }

    fn toggle_startup(&mut self) {
        let target = self.startup;
        if set_startup(target).is_err() {
            self.startup = !target;
            self.log("无法修改 Windows 开机启动设置。");
            return;
        }
        self.log(if target {
            "已启用开机启动，登录 Windows 后自动打开。"
        } else {
            "已关闭开机启动。"
        });
    }

    fn start(&mut self) {
        let interval = match self.interval_text.trim().parse::<u64>() {
            Ok(v) if (1..=MAX_INTERVAL).contains(&v) => v,
            _ => {
                self.log("请输入有效的检测间隔，单位为秒。");
                return;
            }
        };
        if let Some(profile) = self.current_profile() {
            let mode = self.mode.clone();
            self.remember(&profile, Some(&mode), Some(interval));
            self.account = profile.account.clone();
            self.form_account = profile.account.clone();
            self.submit(JobSpec::Monitor {
                profile,
                mode,
                interval,
            });
        }
    }

    fn stop(&mut self) {
        if let Some(job) = &self.active_job
            && matches!(job.kind, ActiveJobKind::Monitor { .. })
        {
            self.pending_job = None;
            job.cancel.cancel();
        }
    }

    fn logout(&mut self) {
        if let Some(profile) = self.current_profile() {
            self.submit(JobSpec::Logout { profile });
        }
    }

    fn submit(&mut self, spec: JobSpec) {
        match &self.active_job {
            None => self.launch(spec),
            Some(job) if matches!(job.kind, ActiveJobKind::Monitor { .. }) => {
                self.pending_job = Some(spec);
                job.cancel.cancel();
            }
            Some(_) => {}
        }
    }

    fn launch(&mut self, spec: JobSpec) {
        let id = self.next_job_id;
        self.next_job_id = self.next_job_id.wrapping_add(1);
        let cancel = CancelToken::new();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();

        let kind = match &spec {
            JobSpec::Monitor { mode, interval, .. } => {
                self.log(format!(
                    "已启动{}检测，每 {} 秒检查一次。",
                    mode_label(mode),
                    interval
                ));
                ActiveJobKind::Monitor { mode: mode.clone() }
            }
            JobSpec::Logout { .. } => {
                self.log("正在通过校园网自服务注销…");
                ActiveJobKind::Logout
            }
        };

        self.active_job = Some(ActiveJob {
            id,
            kind,
            cancel: cancel.clone(),
        });

        thread::spawn(move || {
            let send_log = |message: String| {
                let _ = tx.send(WorkerEvent::Log(message));
                ctx.request_repaint();
            };
            match spec {
                JobSpec::Monitor {
                    profile,
                    mode,
                    interval,
                } => {
                    network::monitor(profile, mode, interval, cancel, send_log);
                }
                JobSpec::Logout { profile } => {
                    let result = network::logout(&profile);
                    send_log(result);
                }
            }
            let _ = tx.send(WorkerEvent::Finished(id));
            ctx.request_repaint();
        });
    }

    fn poll_events(&mut self) {
        while let Ok(event) = self.rx.try_recv() {
            match event {
                WorkerEvent::Log(message) => self.log(message),
                WorkerEvent::Finished(finished_id) => {
                    let matches_active = self
                        .active_job
                        .as_ref()
                        .is_some_and(|job| job.id == finished_id);
                    if !matches_active {
                        continue;
                    }
                    if let Some(job) = self.active_job.take()
                        && matches!(job.kind, ActiveJobKind::Monitor { .. })
                        && job.cancel.is_cancelled()
                    {
                        self.log("已停止自动检测。");
                    }
                    if let Some(next) = self.pending_job.take() {
                        self.launch(next);
                    }
                }
            }
        }
    }

    fn status_info(&self) -> (String, StatusTone) {
        let monitoring = matches!(
            self.active_job.as_ref().map(|j| &j.kind),
            Some(ActiveJobKind::Monitor { .. })
        );
        let logging_out = matches!(
            self.active_job.as_ref().map(|j| &j.kind),
            Some(ActiveJobKind::Logout)
        ) || matches!(self.pending_job, Some(JobSpec::Logout { .. }));
        let stopping = monitoring
            && self
                .active_job
                .as_ref()
                .is_some_and(|j| j.cancel.is_cancelled());

        if logging_out {
            ("正在注销".into(), StatusTone::Busy)
        } else if self.pending_job.is_some() {
            ("正在应用设置".into(), StatusTone::Busy)
        } else if stopping {
            ("正在停止".into(), StatusTone::Busy)
        } else if let Some(ActiveJob {
            kind: ActiveJobKind::Monitor { mode },
            ..
        }) = &self.active_job
        {
            (format!("{}检测中", mode_label(mode)), StatusTone::Active)
        } else {
            ("待运行".into(), StatusTone::Idle)
        }
    }

    fn log(&mut self, message: impl AsRef<str>) {
        self.logs.push_back(LogEntry {
            timestamp: local_timestamp(),
            message: message.as_ref().to_owned(),
        });
        while self.logs.len() > MAX_LOG_LINES {
            self.logs.pop_front();
        }
    }

    fn render_header(&self, ui: &mut Ui, content_width: f32) {
        let (status_text, tone) = self.status_info();
        let (pill_bg, dot_color, text_color) = match tone {
            StatusTone::Active => (BLUE_TINT, BLUE, BLUE),
            StatusTone::Busy => (AMBER_BG, AMBER_INK, AMBER_INK),
            StatusTone::Idle => (IDLE_BG, IDLE_INK, IDLE_INK),
        };

        let (header_rect, _) = ui.allocate_exact_size(vec2(content_width, 28.0), Sense::hover());
        let painter = ui.painter();

        // Title on the left.
        let title_galley = painter.layout_no_wrap(
            TITLE.to_owned(),
            FontId::new(20.0, FontFamily::Name(BOLD_FAMILY.into())),
            INK,
        );
        let title_pos = pos2(
            header_rect.left(),
            header_rect.center().y - title_galley.size().y * 0.5,
        );
        painter.galley(title_pos, title_galley, INK);

        // Compact status pill on the right (exact width of dot + label, never stretches).
        let status_galley = painter.layout_no_wrap(
            status_text,
            FontId::new(12.5, FontFamily::Name(BOLD_FAMILY.into())),
            text_color,
        );
        let pad_x = 10.0;
        let dot_d = 6.0;
        let dot_gap = 6.0;
        let pill_w = pad_x + dot_d + dot_gap + status_galley.size().x + pad_x;
        let pill_h = 24.0;
        let pill_rect = Rect::from_min_size(
            pos2(
                header_rect.right() - pill_w,
                header_rect.center().y - pill_h * 0.5,
            ),
            vec2(pill_w, pill_h),
        );
        painter.rect_filled(pill_rect, CornerRadius::same(12), pill_bg);
        painter.circle_filled(
            pos2(pill_rect.left() + pad_x + dot_d * 0.5, pill_rect.center().y),
            dot_d * 0.5,
            dot_color,
        );
        let text_pos = pos2(
            pill_rect.left() + pad_x + dot_d + dot_gap,
            pill_rect.center().y - status_galley.size().y * 0.5,
        );
        painter.galley(text_pos, status_galley, text_color);
    }

    fn render_form(&mut self, ui: &mut Ui, content_width: f32) {
        let pad_x = 16.0;
        let pad_y = 12.0;
        let inner_w = (content_width - pad_x * 2.0).max(200.0);
        let field_w = (inner_w - LABEL_WIDTH - LABEL_GAP).max(120.0);

        let bg_slot = ui.painter().add(Shape::Noop);
        let outer_resp = ui.scope_builder(
            UiBuilder::new().max_rect(Rect::from_min_size(
                ui.cursor().min,
                vec2(content_width, ui.available_height()),
            )),
            |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.add_space(pad_y);
                let inner_rect = Rect::from_min_size(
                    pos2(ui.cursor().min.x + pad_x, ui.cursor().min.y),
                    vec2(inner_w, ui.available_height()),
                );
                let inner_resp = ui.scope_builder(UiBuilder::new().max_rect(inner_rect), |ui| {
                    ui.spacing_mut().item_spacing = vec2(LABEL_GAP, 8.0);

                    // Row 1: 账号 (unified combobox with integrated chevron + delete X popup)
                    ui.horizontal(|ui| {
                        form_label(ui, "账号");

                        let saved_profiles: Vec<Profile> =
                            self.settings.profiles.values().cloned().collect();
                        let has_saved = !saved_profiles.is_empty();
                        let popup_id = Id::new("account_dropdown_popup");
                        let is_open = Popup::is_id_open(ui.ctx(), popup_id);

                        let (combo_rect, edit_changed, trigger_resp) = paint_unified_account_field(
                            ui,
                            &mut self.account,
                            field_w,
                            has_saved,
                            is_open,
                        );
                        if edit_changed {
                            self.sync_account_fields();
                        }

                        let mut chosen: Option<String> = None;
                        let mut to_delete: Option<String> = None;

                        if has_saved {
                            Popup::from_toggle_button_response(&trigger_resp)
                                .id(popup_id)
                                .anchor(PopupAnchor::ParentRect(combo_rect))
                                .width(combo_rect.width())
                                .gap(4.0)
                                .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                                .frame(
                                    Frame::new()
                                        .fill(CARD)
                                        .stroke(Stroke::new(1.0_f32, CARD_BORDER))
                                        .corner_radius(CornerRadius::same(8))
                                        .inner_margin(Margin::same(5))
                                        .shadow(Shadow {
                                            offset: [0, 4],
                                            blur: 14,
                                            spread: 0,
                                            color: Color32::from_black_alpha(28),
                                        }),
                                )
                                .show(|ui| {
                                    ui.set_min_width(combo_rect.width() - 10.0);
                                    ScrollArea::vertical().max_height(190.0).show(ui, |ui| {
                                        ui.spacing_mut().item_spacing.y = 2.0;
                                        for profile in &saved_profiles {
                                            let selected = self.form_account == profile.account;
                                            let (clicked_select, clicked_delete) =
                                                paint_account_dropdown_row(
                                                    ui,
                                                    &profile.account,
                                                    carrier_label(&profile.carrier),
                                                    selected,
                                                );
                                            if clicked_delete {
                                                to_delete = Some(profile.account.clone());
                                                if saved_profiles.len() <= 1 {
                                                    ui.close();
                                                }
                                            } else if clicked_select {
                                                chosen = Some(profile.account.clone());
                                                ui.close();
                                            }
                                        }
                                    });
                                });
                        }

                        if let Some(acc) = to_delete {
                            self.delete_account(&acc);
                        } else if let Some(acc) = chosen {
                            self.account = acc.clone();
                            self.sync_account_fields();
                            if self.settings.profiles.contains_key(&acc)
                                && self.settings.last_account != acc
                            {
                                let mut next = self.settings.clone();
                                next.last_account = acc;
                                self.commit(next);
                            }
                        }
                    });

                    // Row 2: 密码 (unified password input with inline 显示/隐藏 toggle)
                    ui.horizontal(|ui| {
                        form_label(ui, "密码");
                        paint_unified_password_field(
                            ui,
                            &mut self.password,
                            &mut self.show_password,
                            field_w,
                        );
                    });

                    // Row 3: 运营商 + 连接方式 (exact pixel match with inner_w)
                    ui.horizontal(|ui| {
                        let middle_gap = 16.0;
                        let combo_w =
                            ((inner_w - LABEL_WIDTH * 2.0 - LABEL_GAP * 2.0 - middle_gap) / 2.0)
                                .max(88.0);

                        form_label(ui, "运营商");
                        let prev_carrier = self.carrier.clone();
                        ComboBox::from_id_salt("carrier_combo")
                            .width(combo_w)
                            .selected_text(carrier_label(&self.carrier))
                            .show_ui(ui, |ui| {
                                for (key, label) in CARRIERS {
                                    ui.selectable_value(&mut self.carrier, (*key).to_owned(), *label);
                                }
                            });
                        if self.carrier != prev_carrier
                            && let Some(mut profile) =
                                self.settings.profiles.get(&self.form_account).cloned()
                            && profile.carrier != self.carrier
                        {
                            profile.carrier = self.carrier.clone();
                            self.remember(&profile, None, None);
                        }

                        ui.add_space(middle_gap - LABEL_GAP);

                        form_label(ui, "连接方式");
                        let prev_mode = self.mode.clone();
                        ComboBox::from_id_salt("mode_combo")
                            .width(combo_w)
                            .selected_text(mode_label(&self.mode))
                            .show_ui(ui, |ui| {
                                for (key, label) in CONNECTION_MODES {
                                    ui.selectable_value(&mut self.mode, (*key).to_owned(), *label);
                                }
                            });
                        if self.mode != prev_mode {
                            let mut next = self.settings.clone();
                            next.mode = self.mode.clone();
                            self.commit(next);
                        }
                    });

                    // Row 4: 检测间隔
                    ui.horizontal(|ui| {
                        form_label(ui, "检测间隔");
                        paint_single_input(ui, &mut self.interval_text, "600", 88.0);
                        ui.label(RichText::new("秒").size(13.5).color(MUTED));
                    });

                    paint_divider(ui, inner_w);

                    // Row 5: 开机启动 + 保存账号
                    ui.horizontal(|ui| {
                        if ui.checkbox(&mut self.startup, "开机启动").changed() {
                            self.toggle_startup();
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add_sized([88.0, CONTROL_HEIGHT], secondary_button("保存账号"))
                                .clicked()
                            {
                                self.save_account();
                            }
                        });
                    });
                });

                let _ = inner_resp;
                ui.add_space(pad_y);
            },
        );

        let card_rect = Rect::from_min_max(
            outer_resp.response.rect.min,
            pos2(
                outer_resp.response.rect.min.x + content_width,
                outer_resp.response.rect.max.y,
            ),
        );
        ui.painter().set(
            bg_slot,
            epaint::RectShape::new(
                card_rect,
                CornerRadius::same(8),
                CARD,
                Stroke::new(1.0_f32, CARD_BORDER),
                StrokeKind::Inside,
            ),
        );
    }

    fn render_actions(&mut self, ui: &mut Ui, content_width: f32) {
        let monitoring = matches!(
            self.active_job.as_ref().map(|j| &j.kind),
            Some(ActiveJobKind::Monitor { .. })
        );
        let logging_out = matches!(
            self.active_job.as_ref().map(|j| &j.kind),
            Some(ActiveJobKind::Logout)
        ) || matches!(self.pending_job, Some(JobSpec::Logout { .. }));
        let stopping = monitoring
            && self
                .active_job
                .as_ref()
                .is_some_and(|j| j.cancel.is_cancelled());

        let start_label = if monitoring {
            "应用并运行"
        } else {
            "开始运行"
        };
        let start_enabled = !logging_out;
        let stop_enabled = monitoring && !logging_out && (!stopping || self.pending_job.is_some());
        let logout_enabled = !logging_out;

        let row_rect = Rect::from_min_size(ui.cursor().min, vec2(content_width, ACTION_HEIGHT));
        ui.scope_builder(UiBuilder::new().max_rect(row_rect), |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if ui
                    .add_enabled(
                        start_enabled,
                        primary_button(start_label, start_enabled)
                            .min_size(Vec2::new(108.0, ACTION_HEIGHT)),
                    )
                    .clicked()
                {
                    self.start();
                }
                if ui
                    .add_enabled(
                        stop_enabled,
                        secondary_button("停止运行").min_size(Vec2::new(86.0, ACTION_HEIGHT)),
                    )
                    .clicked()
                {
                    self.stop();
                }
                if ui
                    .add_enabled(
                        logout_enabled,
                        secondary_button("立即注销").min_size(Vec2::new(86.0, ACTION_HEIGHT)),
                    )
                    .clicked()
                {
                    self.logout();
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(secondary_button("关于").min_size(Vec2::new(68.0, ACTION_HEIGHT)))
                        .clicked()
                    {
                        self.show_about = true;
                    }
                });
            });
        });
    }

    fn render_logs(&mut self, ui: &mut Ui, content_width: f32) {
        let avail_h = ui.available_height().max(84.0);
        let (card_rect, _) = ui.allocate_exact_size(vec2(content_width, avail_h), Sense::hover());

        ui.painter().rect(
            card_rect,
            CornerRadius::same(8),
            CARD,
            Stroke::new(1.0_f32, CARD_BORDER),
            StrokeKind::Inside,
        );

        let inner_rect = card_rect.shrink2(vec2(16.0, 10.0));
        let inner_w = inner_rect.width().max(100.0);

        ui.scope_builder(UiBuilder::new().max_rect(inner_rect), |ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);

            // Compact 22px log header row.
            let (hdr_rect, _) = ui.allocate_exact_size(vec2(inner_w, 22.0), Sense::hover());
            let title_galley = ui.painter().layout_no_wrap(
                "运行日志".to_owned(),
                FontId::new(14.0, FontFamily::Name(BOLD_FAMILY.into())),
                INK,
            );
            ui.painter().galley(
                pos2(
                    hdr_rect.left(),
                    hdr_rect.center().y - title_galley.size().y * 0.5,
                ),
                title_galley,
                INK,
            );

            let can_clear = !self.logs.is_empty();
            let clear_rect = Rect::from_min_size(
                pos2(hdr_rect.right() - 36.0, hdr_rect.top()),
                vec2(36.0, hdr_rect.height()),
            );
            let clear_resp = ui.interact(
                clear_rect,
                Id::new("clear_logs_btn"),
                if can_clear {
                    Sense::click()
                } else {
                    Sense::hover()
                },
            );
            if can_clear && clear_resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            let clear_color = if !can_clear {
                DISABLED_TEXT
            } else if clear_resp.hovered() {
                BLUE
            } else {
                MUTED
            };
            let clear_galley = ui.painter().layout_no_wrap(
                "清空".to_owned(),
                FontId::proportional(12.5),
                clear_color,
            );
            ui.painter().galley(
                pos2(
                    clear_rect.right() - clear_galley.size().x,
                    clear_rect.center().y - clear_galley.size().y * 0.5,
                ),
                clear_galley,
                clear_color,
            );
            if can_clear && clear_resp.clicked() {
                self.logs.clear();
            }

            paint_divider(ui, inner_w);

            let scroll_h = ui.available_height().max(24.0);
            ScrollArea::vertical()
                .id_salt("log_scroll")
                .max_height(scroll_h)
                .auto_shrink([false, false])
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    ui.set_max_width(inner_w - 10.0);
                    ui.spacing_mut().item_spacing.y = 4.0;
                    for entry in &self.logs {
                        let msg_color = log_message_color(&entry.message);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&entry.timestamp)
                                        .size(12.5)
                                        .color(TIMESTAMP_COLOR),
                                )
                                .selectable(true),
                            );
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&entry.message).size(13.0).color(msg_color),
                                )
                                .wrap()
                                .selectable(true),
                            );
                        });
                    }
                });
        });
    }

    fn render_about_dialog(&mut self, ctx: &egui::Context) {
        if !self.show_about {
            return;
        }
        if ctx.input(|input| input.key_pressed(Key::Escape)) {
            self.show_about = false;
            return;
        }

        let mut open = true;
        let mut close_clicked = false;

        egui::Window::new(format!("关于 - {TITLE}"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .fixed_size(Vec2::new(430.0, 280.0))
            .frame(
                Frame::window(&ctx.style())
                    .fill(BACKGROUND)
                    .stroke(Stroke::new(1.0_f32, CARD_BORDER))
                    .inner_margin(Margin::same(14))
                    .corner_radius(CornerRadius::same(10)),
            )
            .show(ctx, |ui| {
                Frame::new()
                    .fill(CARD)
                    .stroke(Stroke::new(1.0_f32, CARD_BORDER))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(14))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.label(bold_text(TITLE, 15.5, INK));
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new("江西理工大学校园网连接工具")
                                .size(12.5)
                                .color(MUTED),
                        );
                        ui.add_space(10.0);

                        Grid::new("about_info_grid")
                            .num_columns(2)
                            .spacing([16.0, 6.0])
                            .show(ui, |ui| {
                                ui.label(RichText::new("版本号").size(13.0).color(MUTED));
                                ui.label(RichText::new(format!("v{VERSION}")).size(13.0).color(INK));
                                ui.end_row();

                                ui.label(RichText::new("作者").size(13.0).color(MUTED));
                                ui.label(RichText::new(AUTHOR).size(13.0).color(INK));
                                ui.end_row();

                                ui.label(RichText::new("许可协议").size(13.0).color(MUTED));
                                ui.label(RichText::new(LICENSE_NAME).size(13.0).color(INK));
                                ui.end_row();

                                ui.label(RichText::new("项目链接").size(13.0).color(MUTED));
                                let link = ui.add(
                                    egui::Label::new(
                                        RichText::new(REPO_URL).size(13.0).color(BLUE).underline(),
                                    )
                                    .sense(Sense::click()),
                                );
                                if link.hovered() {
                                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                                }
                                if link.clicked() {
                                    open_url(REPO_URL);
                                }
                                ui.end_row();
                            });

                        ui.add_space(10.0);
                        Frame::new()
                            .fill(TIP_BG)
                            .stroke(Stroke::new(1.0_f32, DIVIDER))
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::symmetric(10, 8))
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                ui.label(
                                    RichText::new(
                                        "如果连接失败，请尝试：\n- 关闭代理软件\n- 检查手动认证是否可行",
                                    )
                                    .size(12.5)
                                    .color(MUTED),
                                );
                            });
                    });

                ui.add_space(10.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(secondary_button("关闭").min_size(Vec2::new(78.0, CONTROL_HEIGHT)))
                        .clicked()
                    {
                        close_clicked = true;
                    }
                });
            });

        if !open || close_clicked {
            self.show_about = false;
        }
    }
}

impl Drop for CampusApp {
    fn drop(&mut self) {
        if let Some(job) = &self.active_job {
            job.cancel.cancel();
        }
    }
}

impl eframe::App for CampusApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_events();

        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(BACKGROUND)
                    .inner_margin(Margin::symmetric(20, 14)),
            )
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 10.0);
                let content_width = ui.available_width().max(320.0);
                self.render_header(ui, content_width);
                self.render_form(ui, content_width);
                self.render_actions(ui, content_width);
                self.render_logs(ui, content_width);
            });

        self.render_about_dialog(ctx);
    }
}

fn configure_style(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::light();
    visuals.override_text_color = Some(INK);
    visuals.panel_fill = BACKGROUND;
    visuals.window_fill = CARD;
    visuals.window_stroke = Stroke::new(1.0_f32, CARD_BORDER);
    visuals.extreme_bg_color = CARD;
    visuals.faint_bg_color = TIP_BG;

    visuals.selection.bg_fill = BLUE_TINT;
    visuals.selection.stroke = Stroke::new(1.5_f32, BLUE);

    visuals.widgets.noninteractive.bg_fill = CARD;
    visuals.widgets.noninteractive.weak_bg_fill = CARD;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, CARD_BORDER);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(6);

    visuals.widgets.inactive.bg_fill = CARD;
    visuals.widgets.inactive.weak_bg_fill = CARD;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, INPUT_BORDER);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.2_f32, BODY_TEXT);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(6);

    visuals.widgets.hovered.bg_fill = BLUE_TINT;
    visuals.widgets.hovered.weak_bg_fill = BLUE_TINT;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, INPUT_HOVER_BORDER);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.3_f32, INK);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(6);
    visuals.widgets.hovered.expansion = 0.0;

    visuals.widgets.active.bg_fill = BLUE_ACTIVE;
    visuals.widgets.active.weak_bg_fill = BLUE_ACTIVE;
    visuals.widgets.active.bg_stroke = Stroke::new(1.5_f32, BLUE);
    visuals.widgets.active.fg_stroke = Stroke::new(1.5_f32, BLUE);
    visuals.widgets.active.corner_radius = CornerRadius::same(6);
    visuals.widgets.active.expansion = 0.0;

    visuals.widgets.open.bg_fill = CARD;
    visuals.widgets.open.weak_bg_fill = BLUE_TINT;
    visuals.widgets.open.bg_stroke = Stroke::new(1.5_f32, BLUE);
    visuals.widgets.open.fg_stroke = Stroke::new(1.3_f32, BLUE);
    visuals.widgets.open.corner_radius = CornerRadius::same(6);

    visuals.popup_shadow = Shadow {
        offset: [0, 4],
        blur: 14,
        spread: 0,
        color: Color32::from_black_alpha(26),
    };
    visuals.window_shadow = Shadow {
        offset: [0, 8],
        blur: 24,
        spread: 0,
        color: Color32::from_black_alpha(38),
    };

    ctx.set_theme(egui::Theme::Light);
    ctx.set_visuals_of(egui::Theme::Light, visuals.clone());
    ctx.set_visuals_of(egui::Theme::Dark, visuals);

    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = Vec2::new(8.0, 6.0);
        style.spacing.button_padding = Vec2::new(9.0, 5.5);
        style.spacing.interact_size.y = CONTROL_HEIGHT;
        style.spacing.icon_width = 15.0;
        style.spacing.icon_width_inner = 9.0;
        for text_style in [TextStyle::Body, TextStyle::Button] {
            style
                .text_styles
                .insert(text_style, FontId::proportional(13.5));
        }
    });

    if let Some(system_root) = std::env::var_os("WINDIR") {
        let fonts_dir = PathBuf::from(system_root).join("Fonts");
        let regular_bytes = ["msyh.ttc", "simsun.ttc", "msjh.ttc"]
            .into_iter()
            .find_map(|name| std::fs::read(fonts_dir.join(name)).ok());
        let bold_bytes = std::fs::read(fonts_dir.join("msyhbd.ttc")).ok();

        if let Some(bytes) = regular_bytes {
            let mut fonts = FontDefinitions::default();
            let reg_name = "windows-cjk".to_owned();
            fonts
                .font_data
                .insert(reg_name.clone(), Arc::new(FontData::from_owned(bytes)));
            for family in [FontFamily::Proportional, FontFamily::Monospace] {
                fonts
                    .families
                    .entry(family)
                    .or_default()
                    .insert(0, reg_name.clone());
            }

            let bold_family = FontFamily::Name(BOLD_FAMILY.into());
            let mut bold_chain = Vec::new();
            if let Some(bold) = bold_bytes {
                let bold_name = "windows-cjk-bold".to_owned();
                fonts
                    .font_data
                    .insert(bold_name.clone(), Arc::new(FontData::from_owned(bold)));
                bold_chain.push(bold_name);
            }
            bold_chain.push(reg_name);
            fonts.families.insert(bold_family, bold_chain);

            ctx.set_fonts(fonts);
        }
    }
}

fn bold_text(text: &str, size: f32, color: Color32) -> RichText {
    RichText::new(text)
        .font(FontId::new(size, FontFamily::Name(BOLD_FAMILY.into())))
        .color(color)
}

/// Strictly fixed-width left-aligned label so all input columns align to the exact pixel.
fn form_label(ui: &mut Ui, text: &str) {
    let (rect, _) = ui.allocate_exact_size(vec2(LABEL_WIDTH, CONTROL_HEIGHT), Sense::hover());
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), FontId::proportional(13.5), MUTED);
    let pos = pos2(rect.left(), rect.center().y - galley.size().y * 0.5);
    ui.painter().galley(pos, galley, MUTED);
}

/// Renders a single-line framed input of exact outer dimensions `width x CONTROL_HEIGHT`.
fn paint_single_input(ui: &mut Ui, text: &mut String, hint: &str, width: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(width, CONTROL_HEIGHT), Sense::hover());
    let bg_slot = ui.painter().add(Shape::Noop);

    let edit_rect = rect.shrink2(vec2(1.0, 1.0));
    let resp = ui
        .scope_builder(UiBuilder::new().max_rect(edit_rect), |ui| {
            ui.add(
                TextEdit::singleline(text)
                    .frame(false)
                    .hint_text(RichText::new(hint).color(TIMESTAMP_COLOR))
                    .margin(Margin::symmetric(9, 5))
                    .desired_width((edit_rect.width() - 18.0).max(20.0))
                    .min_size(edit_rect.size())
                    .vertical_align(Align::Center),
            )
        })
        .inner;

    let stroke = if resp.has_focus() {
        Stroke::new(1.5_f32, BLUE)
    } else if resp.hovered() {
        Stroke::new(1.0_f32, INPUT_HOVER_BORDER)
    } else {
        Stroke::new(1.0_f32, INPUT_BORDER)
    };
    ui.painter().set(
        bg_slot,
        epaint::RectShape::new(
            rect,
            CornerRadius::same(6),
            CARD,
            stroke,
            StrokeKind::Inside,
        ),
    );
}

/// Renders an integrated editable combobox (text input + built-in right chevron cap).
fn paint_unified_account_field(
    ui: &mut Ui,
    account: &mut String,
    total_width: f32,
    has_saved: bool,
    is_open: bool,
) -> (Rect, bool, egui::Response) {
    let (rect, _) = ui.allocate_exact_size(vec2(total_width, CONTROL_HEIGHT), Sense::hover());
    let bg_slot = ui.painter().add(Shape::Noop);

    let cap_w = 30.0;
    let edit_rect = Rect::from_min_max(
        pos2(rect.left() + 1.0, rect.top() + 1.0),
        pos2(rect.right() - cap_w, rect.bottom() - 1.0),
    );
    let cap_rect = Rect::from_min_max(
        pos2(rect.right() - cap_w, rect.top() + 1.0),
        pos2(rect.right() - 1.0, rect.bottom() - 1.0),
    );

    let edit_resp = ui
        .scope_builder(UiBuilder::new().max_rect(edit_rect), |ui| {
            ui.add(
                TextEdit::singleline(account)
                    .frame(false)
                    .hint_text(RichText::new("请输入校园网账号").color(TIMESTAMP_COLOR))
                    .margin(Margin::symmetric(9, 5))
                    .desired_width((edit_rect.width() - 18.0).max(20.0))
                    .min_size(edit_rect.size())
                    .vertical_align(Align::Center),
            )
        })
        .inner;

    let trigger_sense = if has_saved {
        Sense::click()
    } else {
        Sense::hover()
    };
    let trigger_resp = ui.interact(cap_rect, Id::new("account_dropdown_trigger"), trigger_sense);
    if has_saved && trigger_resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let focused_or_open = edit_resp.has_focus() || is_open;
    let hovered = edit_resp.hovered() || (has_saved && trigger_resp.hovered());
    let border = if focused_or_open {
        Stroke::new(1.5_f32, BLUE)
    } else if hovered {
        Stroke::new(1.0_f32, INPUT_HOVER_BORDER)
    } else {
        Stroke::new(1.0_f32, INPUT_BORDER)
    };
    ui.painter().set(
        bg_slot,
        epaint::RectShape::new(
            rect,
            CornerRadius::same(6),
            CARD,
            border,
            StrokeKind::Inside,
        ),
    );

    // Subtle right cap hover fill & vertical separator.
    if has_saved && (is_open || trigger_resp.hovered()) {
        ui.painter().rect_filled(
            cap_rect,
            CornerRadius {
                nw: 0,
                sw: 0,
                ne: 5,
                se: 5,
            },
            BLUE_TINT,
        );
    }
    ui.painter().line_segment(
        [
            pos2(cap_rect.left(), rect.top() + 5.0),
            pos2(cap_rect.left(), rect.bottom() - 5.0),
        ],
        Stroke::new(1.0_f32, DIVIDER),
    );

    // Crisp vector chevron.
    let arrow_color = if !has_saved {
        DISABLED_TEXT
    } else if is_open || trigger_resp.hovered() {
        BLUE
    } else {
        MUTED
    };
    let c = cap_rect.center();
    let dx = 4.2;
    let dy = 2.3;
    let points = if is_open {
        vec![
            pos2(c.x - dx, c.y + dy),
            pos2(c.x + dx, c.y + dy),
            pos2(c.x, c.y - dy),
        ]
    } else {
        vec![
            pos2(c.x - dx, c.y - dy),
            pos2(c.x + dx, c.y - dy),
            pos2(c.x, c.y + dy),
        ]
    };
    ui.painter()
        .add(Shape::convex_polygon(points, arrow_color, Stroke::NONE));

    let trigger_resp = if has_saved {
        trigger_resp.on_hover_text("选择或管理已保存账号")
    } else {
        trigger_resp.on_hover_text("暂无已保存账号")
    };

    (rect, edit_resp.changed(), trigger_resp)
}

/// Renders an integrated password input with an inline `显示/隐藏` toggle on the right.
fn paint_unified_password_field(
    ui: &mut Ui,
    password: &mut String,
    show_password: &mut bool,
    total_width: f32,
) {
    let (rect, _) = ui.allocate_exact_size(vec2(total_width, CONTROL_HEIGHT), Sense::hover());
    let bg_slot = ui.painter().add(Shape::Noop);

    let toggle_w = 46.0;
    let edit_rect = Rect::from_min_max(
        pos2(rect.left() + 1.0, rect.top() + 1.0),
        pos2(rect.right() - toggle_w, rect.bottom() - 1.0),
    );
    let toggle_rect = Rect::from_min_max(
        pos2(rect.right() - toggle_w, rect.top() + 1.0),
        pos2(rect.right() - 1.0, rect.bottom() - 1.0),
    );

    let edit_resp = ui
        .scope_builder(UiBuilder::new().max_rect(edit_rect), |ui| {
            ui.add(
                TextEdit::singleline(password)
                    .frame(false)
                    .password(!*show_password)
                    .hint_text(RichText::new("请输入密码").color(TIMESTAMP_COLOR))
                    .margin(Margin::symmetric(9, 5))
                    .desired_width((edit_rect.width() - 18.0).max(20.0))
                    .min_size(edit_rect.size())
                    .vertical_align(Align::Center),
            )
        })
        .inner;

    let toggle_resp = ui.interact(toggle_rect, Id::new("password_visibility_btn"), Sense::click());
    if toggle_resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if toggle_resp.clicked() {
        *show_password = !*show_password;
    }

    let border = if edit_resp.has_focus() {
        Stroke::new(1.5_f32, BLUE)
    } else if edit_resp.hovered() || toggle_resp.hovered() {
        Stroke::new(1.0_f32, INPUT_HOVER_BORDER)
    } else {
        Stroke::new(1.0_f32, INPUT_BORDER)
    };
    ui.painter().set(
        bg_slot,
        epaint::RectShape::new(
            rect,
            CornerRadius::same(6),
            CARD,
            border,
            StrokeKind::Inside,
        ),
    );

    if toggle_resp.hovered() {
        ui.painter().rect_filled(
            toggle_rect,
            CornerRadius {
                nw: 0,
                sw: 0,
                ne: 5,
                se: 5,
            },
            BLUE_TINT,
        );
    }
    ui.painter().line_segment(
        [
            pos2(toggle_rect.left(), rect.top() + 5.0),
            pos2(toggle_rect.left(), rect.bottom() - 5.0),
        ],
        Stroke::new(1.0_f32, DIVIDER),
    );

    let label = if *show_password { "隐藏" } else { "显示" };
    let color = if toggle_resp.hovered() { BLUE } else { MUTED };
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), FontId::proportional(12.5), color);
    ui.painter().galley(
        pos2(
            toggle_rect.center().x - galley.size().x * 0.5,
            toggle_rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        color,
    );
}

/// Renders one row inside the saved-account dropdown, with a vector `×` delete button on the far right.
/// Returns `(clicked_select, clicked_delete)`.
fn paint_account_dropdown_row(
    ui: &mut Ui,
    account: &str,
    carrier: &str,
    selected: bool,
) -> (bool, bool) {
    let row_height = 32.0;
    let width = ui.available_width();
    let (row_rect, _) = ui.allocate_exact_size(vec2(width, row_height), Sense::hover());

    let delete_size = 22.0;
    let delete_rect = Rect::from_center_size(
        pos2(row_rect.right() - 15.0, row_rect.center().y),
        vec2(delete_size, delete_size),
    );
    let select_rect = Rect::from_min_max(
        row_rect.min,
        pos2(delete_rect.left() - 6.0, row_rect.bottom()),
    );

    let select_resp = ui.interact(
        select_rect,
        ui.id().with(("acc_sel", account)),
        Sense::click(),
    );
    let delete_resp = ui
        .interact(
            delete_rect,
            ui.id().with(("acc_del", account)),
            Sense::click(),
        )
        .on_hover_text("删除此账号");

    if select_resp.hovered() || delete_resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let row_bg = if selected {
        BLUE_TINT
    } else if select_resp.hovered() || delete_resp.hovered() {
        TIP_BG
    } else {
        Color32::TRANSPARENT
    };
    if row_bg != Color32::TRANSPARENT {
        ui.painter()
            .rect_filled(row_rect, CornerRadius::same(5), row_bg);
    }

    let acc_font = if selected {
        FontId::new(13.5, FontFamily::Name(BOLD_FAMILY.into()))
    } else {
        FontId::proportional(13.5)
    };
    let acc_color = if selected { BLUE } else { INK };
    let acc_galley = ui
        .painter()
        .layout_no_wrap(account.to_owned(), acc_font, acc_color);
    let acc_pos = pos2(
        row_rect.left() + 9.0,
        row_rect.center().y - acc_galley.size().y * 0.5,
    );
    let acc_right = acc_pos.x + acc_galley.size().x;
    ui.painter().galley(acc_pos, acc_galley, acc_color);

    let tag_galley = ui.painter().layout_no_wrap(
        carrier.to_owned(),
        FontId::proportional(11.0),
        if selected { BLUE } else { MUTED },
    );
    let tag_pad = vec2(5.0, 1.5);
    let tag_size = tag_galley.size() + tag_pad * 2.0;
    let tag_left = acc_right + 8.0;
    if tag_left + tag_size.x < delete_rect.left() - 6.0 {
        let tag_rect = Rect::from_min_size(
            pos2(tag_left, row_rect.center().y - tag_size.y * 0.5),
            tag_size,
        );
        ui.painter().rect_filled(
            tag_rect,
            CornerRadius::same(4),
            if selected { BLUE_ACTIVE } else { IDLE_BG },
        );
        ui.painter().galley(
            tag_rect.min + tag_pad,
            tag_galley,
            if selected { BLUE } else { MUTED },
        );
    }

    let del_hovered = delete_resp.hovered();
    if del_hovered {
        ui.painter()
            .rect_filled(delete_rect, CornerRadius::same(4), DANGER_BG);
    }
    let cross_color = if del_hovered { DANGER } else { TIMESTAMP_COLOR };
    let cross_stroke = Stroke::new(1.5_f32, cross_color);
    let c = delete_rect.center();
    let r = 4.0;
    ui.painter()
        .line_segment([pos2(c.x - r, c.y - r), pos2(c.x + r, c.y + r)], cross_stroke);
    ui.painter()
        .line_segment([pos2(c.x + r, c.y - r), pos2(c.x - r, c.y + r)], cross_stroke);

    (select_resp.clicked(), delete_resp.clicked())
}

fn log_message_color(message: &str) -> Color32 {
    if message.contains("失败")
        || message.contains("无法")
        || message.contains("错误")
        || message.contains("未通过")
        || message.contains("不存在")
        || message.contains("上限")
        || message.contains("请输入")
    {
        DANGER
    } else if message.contains("成功") || message.contains("已连通") || message.contains("已加密保存")
    {
        GREEN
    } else {
        BODY_TEXT
    }
}

fn paint_divider(ui: &mut Ui, width: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(width, 1.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, DIVIDER);
}

fn primary_button(text: &str, enabled: bool) -> Button<'_> {
    if enabled {
        Button::new(bold_text(text, 13.5, CARD))
            .fill(BLUE)
            .stroke(Stroke::new(1.0_f32, BLUE_HOVER))
            .corner_radius(CornerRadius::same(6))
    } else {
        Button::new(bold_text(text, 13.5, DISABLED_TEXT))
            .fill(DISABLED_BG)
            .stroke(Stroke::new(1.0_f32, CARD_BORDER))
            .corner_radius(CornerRadius::same(6))
    }
}

fn secondary_button(text: &str) -> Button<'_> {
    Button::new(RichText::new(text).size(13.5).color(INK))
        .fill(CARD)
        .stroke(Stroke::new(1.0_f32, INPUT_BORDER))
        .corner_radius(CornerRadius::same(6))
}
