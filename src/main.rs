#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod ui;

use campus_wlan_tool::settings::{DEFAULT_MODE, SingleInstance, show_info_dialog};
use eframe::egui;

fn main() -> eframe::Result<()> {
    let default_mode = if std::env::args().any(|arg| arg == "--ethernet") {
        "ethernet"
    } else {
        DEFAULT_MODE
    };

    let _guard = match SingleInstance::acquire() {
        Ok(guard) if guard.is_acquired() => Some(guard),
        Ok(_) => {
            show_info_dialog(ui::TITLE, "校园网连接工具已在运行。");
            return Ok(());
        }
        Err(_) => None,
    };

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(ui::TITLE)
            .with_inner_size([600.0, 560.0])
            .with_min_inner_size([520.0, 500.0]),
        ..Default::default()
    };

    let mode = default_mode.to_owned();
    eframe::run_native(
        ui::TITLE,
        options,
        Box::new(move |cc| Ok(Box::new(ui::CampusApp::new(&cc.egui_ctx, &mode)))),
    )
}
