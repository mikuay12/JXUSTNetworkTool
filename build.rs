//! Embeds a multi-resolution Windows PE application icon (RT_GROUP_ICON + RT_ICON)
//! into `CampusWLAN.exe` with zero external tools or crates.

use std::env;
use std::fs;
use std::path::PathBuf;

const ICON_SIZES: &[u32] = &[16, 24, 32, 48, 64, 256];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os != "windows" || target_env != "msvc" {
        return;
    }

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR missing"));
    let res_path = out_dir.join("campus_wlan_icon.res");

    let res_bytes = build_icon_res(ICON_SIZES);
    fs::write(&res_path, res_bytes).expect("failed to write Windows icon resource");

    println!("cargo:rustc-link-arg-bin=CampusWLAN={}", res_path.display());
}

/// Evaluates the campus Wi-Fi icon color at normalized coordinates `u, v in [0, 1]`.
fn sample_icon(u: f32, v: f32) -> [f32; 4] {
    // Operate in a 64x64 virtual design space so proportions match the window icon identically.
    let fx = u * 64.0;
    let fy = v * 64.0;
    let center = 32.0_f32;
    let half = 29.5_f32;
    let corner = 13.5_f32;

    let qx = (fx - center).abs() - (half - corner);
    let qy = (fy - center).abs() - (half - corner);
    let outside = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - corner;
    let bg_alpha = (0.6 - outside).clamp(0.0, 1.0);
    if bg_alpha <= 0.0 {
        return [0.0, 0.0, 0.0, 0.0];
    }

    // Smooth vertical blue gradient (#256ee8 -> #144bb8).
    let t = v.clamp(0.0, 1.0);
    let mut r = 37.0 * (1.0 - t) + 20.0 * t;
    let mut g = 110.0 * (1.0 - t) + 75.0 * t;
    let mut b = 232.0 * (1.0 - t) + 184.0 * t;

    // Anti-aliased white Wi-Fi emblem (dot + 3 concentric upward arcs).
    let dx = fx - 32.0;
    let dy = fy - 45.0;
    let dist = dx.hypot(dy);
    let mut fg = (4.3 - dist).clamp(0.0, 1.0);

    if dy < 0.0 {
        let angle = dx.abs().atan2(-dy);
        let max_angle = 0.78_f32;
        if angle <= max_angle + 0.08 {
            let angle_fade = ((max_angle + 0.04 - angle) / 0.08).clamp(0.0, 1.0);
            for radius in [11.5_f32, 19.5, 27.5] {
                let ring = (2.2 - (dist - radius).abs()).clamp(0.0, 1.0);
                fg = fg.max(ring * angle_fade);
            }
        }
    }

    r = r * (1.0 - fg) + 255.0 * fg;
    g = g * (1.0 - fg) + 255.0 * fg;
    b = b * (1.0 - fg) + 255.0 * fg;

    [r, g, b, bg_alpha]
}

/// Renders a 4x4 supersampled 32-bit BGRA DIB (BITMAPINFOHEADER + XOR pixels + AND mask).
fn render_icon_dib(size: u32) -> Vec<u8> {
    let s = size as usize;
    let mut rgba = vec![[0u8; 4]; s * s];

    let samples = if size <= 64 { 4 } else { 2 };
    let inv_total = 1.0 / ((samples * samples) as f32);

    for y in 0..s {
        for x in 0..s {
            let mut sum_r = 0.0_f32;
            let mut sum_g = 0.0_f32;
            let mut sum_b = 0.0_f32;
            let mut sum_a = 0.0_f32;

            for sy in 0..samples {
                for sx in 0..samples {
                    let u = (x as f32 + (sx as f32 + 0.5) / samples as f32) / s as f32;
                    let v = (y as f32 + (sy as f32 + 0.5) / samples as f32) / s as f32;
                    let [r, g, b, a] = sample_icon(u, v);
                    sum_r += r * a;
                    sum_g += g * a;
                    sum_b += b * a;
                    sum_a += a;
                }
            }

            let alpha = (sum_a * inv_total).clamp(0.0, 1.0);
            let pixel = if sum_a > 1e-4 {
                [
                    (sum_r / sum_a).clamp(0.0, 255.0).round() as u8,
                    (sum_g / sum_a).clamp(0.0, 255.0).round() as u8,
                    (sum_b / sum_a).clamp(0.0, 255.0).round() as u8,
                    (alpha * 255.0).round() as u8,
                ]
            } else {
                [0, 0, 0, 0]
            };
            rgba[y * s + x] = pixel;
        }
    }

    let and_row_bytes = ((size + 31) / 32 * 4) as usize;
    let and_size = and_row_bytes * s;
    let xor_size = s * s * 4;
    let mut dib = Vec::with_capacity(40 + xor_size + and_size);

    // BITMAPINFOHEADER (40 bytes)
    dib.extend_from_slice(&40u32.to_le_bytes()); // biSize
    dib.extend_from_slice(&(size as i32).to_le_bytes()); // biWidth
    dib.extend_from_slice(&((size * 2) as i32).to_le_bytes()); // biHeight (XOR + AND)
    dib.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    dib.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
    dib.extend_from_slice(&0u32.to_le_bytes()); // biCompression = BI_RGB
    dib.extend_from_slice(&((xor_size + and_size) as u32).to_le_bytes()); // biSizeImage
    dib.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
    dib.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
    dib.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    dib.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

    // Bottom-up BGRA XOR bitmap
    for y in (0..s).rev() {
        for x in 0..s {
            let [r, g, b, a] = rgba[y * s + x];
            dib.extend_from_slice(&[b, g, r, a]);
        }
    }

    // Bottom-up 1-bpp AND mask (bit=1 means transparent)
    for y in (0..s).rev() {
        let mut row = vec![0u8; and_row_bytes];
        for x in 0..s {
            if rgba[y * s + x][3] == 0 {
                row[x / 8] |= 0x80 >> (x % 8);
            }
        }
        dib.extend_from_slice(&row);
    }

    dib
}

fn push_res_entry(out: &mut Vec<u8>, type_id: u16, name_id: u16, data: &[u8]) {
    const HEADER_SIZE: u32 = 32;
    out.extend_from_slice(&(data.len() as u32).to_le_bytes()); // DataSize
    out.extend_from_slice(&HEADER_SIZE.to_le_bytes()); // HeaderSize
    out.extend_from_slice(&0xFFFFu16.to_le_bytes()); // TYPE ordinal marker
    out.extend_from_slice(&type_id.to_le_bytes()); // TYPE id
    out.extend_from_slice(&0xFFFFu16.to_le_bytes()); // NAME ordinal marker
    out.extend_from_slice(&name_id.to_le_bytes()); // NAME id
    out.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
    out.extend_from_slice(&0x1030u16.to_le_bytes()); // MemoryFlags (MOVEABLE | PURE | DISCARDABLE)
    out.extend_from_slice(&0x0000u16.to_le_bytes()); // LanguageId (neutral)
    out.extend_from_slice(&0u32.to_le_bytes()); // Version
    out.extend_from_slice(&0u32.to_le_bytes()); // Characteristics
    out.extend_from_slice(data);

    let pad = (4 - (data.len() % 4)) % 4;
    out.resize(out.len() + pad, 0);
}

fn build_icon_res(sizes: &[u32]) -> Vec<u8> {
    const RT_ICON: u16 = 3;
    const RT_GROUP_ICON: u16 = 14;

    let mut res = Vec::new();

    // Mandatory 32-byte empty RES header for 32-bit Windows .res files.
    res.extend_from_slice(&0u32.to_le_bytes()); // DataSize = 0
    res.extend_from_slice(&32u32.to_le_bytes()); // HeaderSize = 32
    res.extend_from_slice(&[0xFF, 0xFF, 0x00, 0x00]); // TYPE = 0
    res.extend_from_slice(&[0xFF, 0xFF, 0x00, 0x00]); // NAME = 0
    res.extend_from_slice(&[0u8; 16]);

    let mut group = Vec::with_capacity(6 + sizes.len() * 14);
    group.extend_from_slice(&0u16.to_le_bytes()); // idReserved
    group.extend_from_slice(&1u16.to_le_bytes()); // idType = 1 (Icon)
    group.extend_from_slice(&(sizes.len() as u16).to_le_bytes()); // idCount

    for (index, &size) in sizes.iter().enumerate() {
        let icon_id = (index + 1) as u16;
        let dib = render_icon_dib(size);
        push_res_entry(&mut res, RT_ICON, icon_id, &dib);

        let dim = if size >= 256 { 0u8 } else { size as u8 };
        group.push(dim); // bWidth
        group.push(dim); // bHeight
        group.push(0); // bColorCount
        group.push(0); // bReserved
        group.extend_from_slice(&1u16.to_le_bytes()); // wPlanes
        group.extend_from_slice(&32u16.to_le_bytes()); // wBitCount
        group.extend_from_slice(&(dib.len() as u32).to_le_bytes()); // dwBytesInRes
        group.extend_from_slice(&icon_id.to_le_bytes()); // nID
    }

    push_res_entry(&mut res, RT_GROUP_ICON, 1, &group);
    res
}
