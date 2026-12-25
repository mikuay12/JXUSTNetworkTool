//! Native high-DPI desktop UI powered by eframe / egui.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use eframe::egui::{
    self, Align, Align2, Button, Color32, ComboBox, CornerRadius, FontData, FontDefinitions,
    FontFamily, FontId, Frame, Grid, Key, Layout, Margin, RichText, ScrollArea, Stroke, TextEdit,
    TextStyle, Ui, Vec2,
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

const BACKGROUND: Color32 = Color32::from_rgb(238, 243, 248);
const CARD: Color32 = Color32::WHITE;
const BORDER: Color32 = Color32::from_rgb(212, 222, 234);
const INPUT_BORDER: Color32 = Color32::from_rgb(172, 190, 212);
const INK: Color32 = Color32::from_rgb(20, 38, 64);
const MUTED: Color32 = Color32::from_rgb(83, 104, 130);
const BLUE: Color32 = Color32::from_rgb(23, 89, 207);
const BLUE_HOVER: Color32 = Color32::from_rgb(28, 102, 229);
const BLUE_TINT: Color32 = Color32::from_rgb(230, 239, 252);
const DISABLED_BG: Color32 = Color32::from_rgb(216, 227, 242);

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

    logs: VecDeque<String>,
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

        if let Some(profile) = app.settings.profiles.get(&app.settings.last_account).cloned() {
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

    fn status_text(&self) -> String {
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
            "正在注销".into()
        } else if self.pending_job.is_some() {
            "正在应用设置".into()
        } else if stopping {
            "正在停止".into()
        } else if let Some(ActiveJob {
            kind: ActiveJobKind::Monitor { mode },
            ..
        }) = &self.active_job
        {
            format!("{}检测中", mode_label(mode))
        } else {
            "待运行".into()
        }
    }

    fn log(&mut self, message: impl AsRef<str>) {
        let line = format!("{}{}", local_timestamp(), message.as_ref());
        self.logs.push_back(line);
        while self.logs.len() > MAX_LOG_LINES {
            self.logs.pop_front();
        }
    }

    fn render_form(&mut self, ui: &mut Ui) {
        card_frame(ui, Margin::symmetric(18, 14), |ui| {
            let label_width = 66.0;

            // Row 1: 账号
            ui.horizontal(|ui| {
                ui.add_sized(
                    [label_width, 30.0],
                    egui::Label::new(RichText::new("账号").color(MUTED)),
                );
                let saved_accounts: Vec<String> = self.settings.profiles.keys().cloned().collect();
                let dropdown_w = if saved_accounts.is_empty() { 0.0 } else { 30.0 };
                let gap = if saved_accounts.is_empty() { 0.0 } else { 6.0 };
                let input_w = (ui.available_width() - dropdown_w - gap).max(120.0);

                let resp = ui.add_sized(
                    [input_w, 30.0],
                    TextEdit::singleline(&mut self.account).hint_text("请输入校园网账号"),
                );
                if resp.changed() {
                    self.sync_account_fields();
                }

                if !saved_accounts.is_empty() {
                    let mut chosen: Option<String> = None;
                    ui.menu_button(RichText::new("▾").size(14.0), |ui| {
                        ui.set_min_width(180.0);
                        for acc in &saved_accounts {
                            let selected = self.form_account == *acc;
                            if ui.selectable_label(selected, acc).clicked() {
                                chosen = Some(acc.clone());
                                ui.close();
                            }
                        }
                    });
                    if let Some(acc) = chosen {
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
                }
            });

            ui.add_space(6.0);

            // Row 2: 密码
            ui.horizontal(|ui| {
                ui.add_sized(
                    [label_width, 30.0],
                    egui::Label::new(RichText::new("密码").color(MUTED)),
                );
                let toggle_w = 54.0;
                let input_w = (ui.available_width() - toggle_w - 6.0).max(120.0);
                ui.add_sized(
                    [input_w, 30.0],
                    TextEdit::singleline(&mut self.password)
                        .password(!self.show_password)
                        .hint_text("请输入密码"),
                );
                let toggle_text = if self.show_password { "隐藏" } else { "显示" };
                if ui
                    .add_sized([toggle_w, 30.0], secondary_button(toggle_text))
                    .clicked()
                {
                    self.show_password = !self.show_password;
                }
            });

            ui.add_space(6.0);

            // Row 3: 运营商 + 连接方式
            ui.horizontal(|ui| {
                let half_gap = 16.0;
                let right_label_width = 66.0;
                let combo_w = ((ui.available_width() - label_width - right_label_width - half_gap - 24.0)
                    / 2.0)
                    .max(96.0);

                ui.add_sized(
                    [label_width, 30.0],
                    egui::Label::new(RichText::new("运营商").color(MUTED)),
                );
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
                    && let Some(mut profile) = self.settings.profiles.get(&self.form_account).cloned()
                    && profile.carrier != self.carrier
                {
                    profile.carrier = self.carrier.clone();
                    self.remember(&profile, None, None);
                }

                ui.add_space(half_gap);

                ui.add_sized(
                    [right_label_width, 30.0],
                    egui::Label::new(RichText::new("连接方式").color(MUTED)),
                );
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

            ui.add_space(6.0);

            // Row 4: 检测间隔
            ui.horizontal(|ui| {
                ui.add_sized(
                    [label_width, 30.0],
                    egui::Label::new(RichText::new("检测间隔").color(MUTED)),
                );
                ui.add_sized([92.0, 30.0], TextEdit::singleline(&mut self.interval_text));
                ui.label(RichText::new("秒").color(MUTED));
            });

            ui.add_space(8.0);

            // Row 5: 开机启动 + 保存账号
            ui.horizontal(|ui| {
                if ui.checkbox(&mut self.startup, "开机启动").changed() {
                    self.toggle_startup();
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add_sized([96.0, 32.0], secondary_button("保存账号"))
                        .clicked()
                    {
                        self.save_account();
                    }
                });
            });
        });
    }

    fn render_actions(&mut self, ui: &mut Ui) {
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

        let start_label = if monitoring { "应用并运行" } else { "开始运行" };
        let start_enabled = !logging_out;
        let stop_enabled = monitoring && !logging_out && (!stopping || self.pending_job.is_some());
        let logout_enabled = !logging_out;

        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    start_enabled,
                    primary_button(start_label, start_enabled).min_size(Vec2::new(118.0, 34.0)),
                )
                .clicked()
            {
                self.start();
            }
            if ui
                .add_enabled(
                    stop_enabled,
                    secondary_button("停止运行").min_size(Vec2::new(96.0, 34.0)),
                )
                .clicked()
            {
                self.stop();
            }
            if ui
                .add_enabled(
                    logout_enabled,
                    secondary_button("立即注销").min_size(Vec2::new(96.0, 34.0)),
                )
                .clicked()
            {
                self.logout();
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add(secondary_button("关于").min_size(Vec2::new(76.0, 34.0)))
                    .clicked()
                {
                    self.show_about = true;
                }
            });
        });
    }

    fn render_logs(&self, ui: &mut Ui) {
        let remaining_height = ui.available_height().max(120.0);
        Frame::new()
            .fill(CARD)
            .stroke(Stroke::new(1.0_f32, BORDER))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::symmetric(16, 12))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.set_min_height((remaining_height - 26.0).max(96.0));
                ui.label(RichText::new("运行日志").size(15.5).strong().color(INK));
                ui.add_space(6.0);

                ScrollArea::vertical()
                    .id_salt("log_scroll")
                    .auto_shrink([false, false])
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        for line in &self.logs {
                            ui.add(
                                egui::Label::new(RichText::new(line).size(13.5).color(MUTED))
                                    .wrap()
                                    .selectable(true),
                            );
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
            .fixed_size(Vec2::new(430.0, 270.0))
            .frame(
                Frame::window(&ctx.style())
                    .fill(BACKGROUND)
                    .inner_margin(Margin::same(16))
                    .corner_radius(CornerRadius::same(10)),
            )
            .show(ctx, |ui| {
                card_frame(ui, Margin::same(16), |ui| {
                    ui.label(RichText::new(TITLE).size(16.0).strong().color(INK));
                    ui.label(
                        RichText::new("江西理工大学校园网连接工具")
                            .size(13.5)
                            .color(MUTED),
                    );
                    ui.add_space(10.0);

                    Grid::new("about_info_grid")
                        .num_columns(2)
                        .spacing([18.0, 6.0])
                        .show(ui, |ui| {
                            ui.label(RichText::new("版本号").color(MUTED));
                            ui.label(RichText::new(format!("v{VERSION}")).color(INK));
                            ui.end_row();

                            ui.label(RichText::new("作者").color(MUTED));
                            ui.label(RichText::new(AUTHOR).color(INK));
                            ui.end_row();

                            ui.label(RichText::new("许可协议").color(MUTED));
                            ui.label(RichText::new(LICENSE_NAME).color(INK));
                            ui.end_row();

                            ui.label(RichText::new("项目链接").color(MUTED));
                            let link = ui.add(
                                egui::Label::new(
                                    RichText::new(REPO_URL).color(BLUE).underline(),
                                )
                                .sense(egui::Sense::click()),
                            );
                            if link.hovered() {
                                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                            }
                            if link.clicked() {
                                open_url(REPO_URL);
                            }
                            ui.end_row();
                        });

                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("如果连接失败，请尝试：\n- 关闭代理软件\n- 检查手动认证是否可行")
                            .size(13.5)
                            .color(MUTED),
                    );
                });

                ui.add_space(10.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(secondary_button("关闭").min_size(Vec2::new(82.0, 30.0)))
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
                    .inner_margin(Margin::symmetric(22, 16)),
            )
            .show(ctx, |ui| {
                // Header
                ui.horizontal(|ui| {
                    ui.label(RichText::new(TITLE).size(24.0).strong().color(INK));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(self.status_text())
                                .size(14.5)
                                .strong()
                                .color(BLUE),
                        );
                    });
                });

                ui.add_space(12.0);
                self.render_form(ui);
                ui.add_space(12.0);
                self.render_actions(ui);
                ui.add_space(12.0);
                self.render_logs(ui);
            });

        self.render_about_dialog(ctx);
    }
}

fn configure_style(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::light();
    visuals.override_text_color = Some(INK);
    visuals.panel_fill = BACKGROUND;
    visuals.window_fill = CARD;
    visuals.extreme_bg_color = CARD;
    visuals.faint_bg_color = BACKGROUND;
    visuals.selection.bg_fill = BLUE_TINT;
    visuals.selection.stroke = Stroke::new(1.0_f32, BLUE);

    visuals.widgets.inactive.bg_fill = CARD;
    visuals.widgets.inactive.weak_bg_fill = CARD;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, INPUT_BORDER);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(4);

    visuals.widgets.hovered.bg_fill = BLUE_TINT;
    visuals.widgets.hovered.weak_bg_fill = BLUE_TINT;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, BLUE);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(4);

    visuals.widgets.active.bg_fill = Color32::from_rgb(218, 230, 246);
    visuals.widgets.active.weak_bg_fill = Color32::from_rgb(218, 230, 246);
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, BLUE);
    visuals.widgets.active.corner_radius = CornerRadius::same(4);

    ctx.set_visuals(visuals);

    ctx.style_mut(|style| {
        style.spacing.item_spacing = Vec2::new(8.0, 6.0);
        style.spacing.button_padding = Vec2::new(12.0, 6.0);
        style.spacing.interact_size.y = 30.0;
        for text_style in [TextStyle::Body, TextStyle::Button] {
            style
                .text_styles
                .insert(text_style, FontId::proportional(14.5));
        }
    });

    if let Some(system_root) = std::env::var_os("WINDIR") {
        let fonts_dir = PathBuf::from(system_root).join("Fonts");
        let font_bytes = ["msyh.ttc", "simsun.ttc", "msjh.ttc"]
            .into_iter()
            .find_map(|name| std::fs::read(fonts_dir.join(name)).ok());
        if let Some(bytes) = font_bytes {
            let mut fonts = FontDefinitions::default();
            let font_name = "windows-cjk".to_owned();
            fonts
                .font_data
                .insert(font_name.clone(), Arc::new(FontData::from_owned(bytes)));
            for family in [FontFamily::Proportional, FontFamily::Monospace] {
                let entry = fonts.families.entry(family).or_default();
                entry.insert(0, font_name.clone());
            }
            ctx.set_fonts(fonts);
        }
    }
}

fn card_frame(ui: &mut Ui, margin: Margin, content: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(margin)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            content(ui);
        });
}

fn primary_button(text: &str, enabled: bool) -> Button<'_> {
    if enabled {
        Button::new(RichText::new(text).color(CARD))
            .fill(BLUE)
            .stroke(Stroke::new(1.0_f32, BLUE_HOVER))
            .corner_radius(CornerRadius::same(4))
    } else {
        Button::new(RichText::new(text).color(MUTED))
            .fill(DISABLED_BG)
            .stroke(Stroke::new(1.0_f32, BORDER))
            .corner_radius(CornerRadius::same(4))
    }
}

fn secondary_button(text: &str) -> Button<'_> {
    Button::new(RichText::new(text).color(INK))
        .fill(CARD)
        .stroke(Stroke::new(1.0_f32, INPUT_BORDER))
        .corner_radius(CornerRadius::same(4))
}
