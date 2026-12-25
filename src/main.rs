#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod ui;

use std::sync::Arc;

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
            .with_icon(Arc::new(build_app_icon()))
            .with_inner_size([560.0, 500.0])
            .with_min_inner_size([480.0, 440.0]),
        ..Default::default()
    };

    let mode = default_mode.to_owned();
    eframe::run_native(
        ui::TITLE,
        options,
        Box::new(move |cc| Ok(Box::new(ui::CampusApp::new(&cc.egui_ctx, &mode)))),
    )
}

/// Generates a crisp 64x64 anti-aliased campus Wi-Fi icon for the titlebar and taskbar.
fn build_app_icon() -> egui::IconData {
    const SIZE: usize = 64;
    let mut rgba = vec![0u8; SIZE * SIZE * 4];
    let center = (SIZE as f32 - 1.0) * 0.5;
    let half = 29.0_f32;
    let corner = 13.0_f32;

    let wifi_cx = 31.5_f32;
    let wifi_cy = 44.5_f32;

    for y in 0..SIZE {
        for x in 0..SIZE {
            let fx = x as f32;
            let fy = y as f32;

            // Signed distance to rounded square.
            let qx = (fx - center).abs() - (half - corner);
            let qy = (fy - center).abs() - (half - corner);
            let outside = (qx.max(0.0).hypot(qy.max(0.0))) + qx.max(qy).min(0.0) - corner;
            let bg_alpha = (0.75 - outside).clamp(0.0, 1.0);
            if bg_alpha <= 0.0 {
                continue;
            }

            // Smooth vertical blue gradient (#256ee8 -> #144bb8).
            let t = (fy / (SIZE as f32 - 1.0)).clamp(0.0, 1.0);
            let mut r = 37.0 * (1.0 - t) + 20.0 * t;
            let mut g = 110.0 * (1.0 - t) + 75.0 * t;
            let mut b = 232.0 * (1.0 - t) + 184.0 * t;

            // Anti-aliased white Wi-Fi symbol (dot + 3 upward arcs).
            let dx = fx - wifi_cx;
            let dy = fy - wifi_cy;
            let dist = dx.hypot(dy);
            let mut fg = (4.2 - dist).clamp(0.0, 1.0);

            if dy < 0.0 {
                let angle = dx.abs().atan2(-dy);
                let max_angle = 0.78_f32; // ~45 deg half-angle
                if angle <= max_angle + 0.08 {
                    let angle_fade = ((max_angle + 0.04 - angle) / 0.08).clamp(0.0, 1.0);
                    for radius in [11.5_f32, 19.5, 27.5] {
                        let ring = (2.1 - (dist - radius).abs()).clamp(0.0, 1.0);
                        fg = fg.max(ring * angle_fade);
                    }
                }
            }

            r = r * (1.0 - fg) + 255.0 * fg;
            g = g * (1.0 - fg) + 255.0 * fg;
            b = b * (1.0 - fg) + 255.0 * fg;

            let idx = (y * SIZE + x) * 4;
            rgba[idx] = r.round() as u8;
            rgba[idx + 1] = g.round() as u8;
            rgba[idx + 2] = b.round() as u8;
            rgba[idx + 3] = (bg_alpha * 255.0).round() as u8;
        }
    }

    egui::IconData {
        rgba,
        width: SIZE as u32,
        height: SIZE as u32,
    }
}
