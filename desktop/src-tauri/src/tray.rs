//! System tray icon, context menu, and window/log actions for Vergil Desktop.

use std::path::Path;

use tauri::image::Image;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{App, AppHandle, Manager, Runtime};

use crate::{autostart, logging};

pub const TRAY_ID: &str = "vergil-tray";
pub const ICON_SIZE: u32 = 32;

const MENU_ID_STATUS: &str = "status";
const MENU_ID_SHOW: &str = "show_window";
const MENU_ID_AUTOSTART: &str = "toggle_autostart";
const MENU_ID_OPEN_LOG: &str = "open_log";
const MENU_ID_QUIT: &str = "quit";

/// Format the non-clickable tray status header line for pure P2P mode.
pub fn format_status_label(running: bool) -> String {
    if running {
        "Vergil — P2P Hazır".to_string()
    } else {
        "Vergil — P2P Kapalı".to_string()
    }
}

/// Format the tray status header line, reflecting a P2P startup/runtime error when present.
pub fn format_status_label_with_error(running: bool, server_error: Option<&str>) -> String {
    if running {
        return "Vergil — P2P Hazır".to_string();
    }
    if let Some(err) = server_error.map(str::trim).filter(|s| !s.is_empty()) {
        let single_line = err.split_whitespace().collect::<Vec<_>>().join(" ");
        let truncated: String = if single_line.chars().count() > 72 {
            let mut s: String = single_line.chars().take(71).collect();
            s.push('…');
            s
        } else {
            single_line
        };
        return format!("Vergil — P2P Hatası: {truncated}");
    }
    format_status_label(false)
}

/// Live handles to the tray icon and dynamic menu items for runtime status/autostart updates.
pub struct TrayHandles<R: Runtime = tauri::Wry> {
    status_item: MenuItem<R>,
    autostart_item: CheckMenuItem<R>,
    tray_icon: TrayIcon<R>,
}

impl<R: Runtime> Clone for TrayHandles<R> {
    fn clone(&self) -> Self {
        Self {
            status_item: self.status_item.clone(),
            autostart_item: self.autostart_item.clone(),
            tray_icon: self.tray_icon.clone(),
        }
    }
}

impl<R: Runtime> TrayHandles<R> {
    /// Update tray status label, tooltip, and green/crimson status icon.
    pub fn update_p2p_status(&self, running: bool, server_error: Option<&str>) {
        let label = format_status_label_with_error(running, server_error);
        let _ = self.status_item.set_text(&label);
        let _ = self.tray_icon.set_tooltip(Some(&label));
        let _ = self.tray_icon.set_icon(Some(build_tray_icon(running)));
    }

    /// Update the checked state of the "Başlangıçta Çalıştır" menu item.
    pub fn update_autostart(&self, enabled: bool) {
        let _ = self.autostart_item.set_checked(enabled);
    }

    /// Access the underlying Tauri [`TrayIcon`] handle.
    pub fn tray_icon(&self) -> &TrayIcon<R> {
        &self.tray_icon
    }
}

/// Refresh the tray status text, tooltip, and icon from Tauri managed state.
pub fn update_tray_p2p_status<R: Runtime>(
    app: &AppHandle<R>,
    running: bool,
    server_error: Option<&str>,
) {
    if let Some(handles) = app.try_state::<TrayHandles<R>>() {
        handles.update_p2p_status(running, server_error);
    }
}

/// Refresh the tray autostart checkbox from Tauri managed state.
pub fn update_tray_autostart<R: Runtime>(app: &AppHandle<R>, enabled: bool) {
    if let Some(handles) = app.try_state::<TrayHandles<R>>() {
        handles.update_autostart(enabled);
    }
}

/// Show, unminimize, and focus the `main` application window if present.
pub fn show_main_window<R: Runtime>(app: &AppHandle<R>) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

/// Ensure `~/.vergil/server.log` exists and open it with the OS default application.
pub fn open_log_file() -> std::io::Result<()> {
    let log_path = logging::ensure_log_file()?;
    open_path_in_default_app(&log_path)
}

fn open_path_in_default_app(path: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        let normalized = path.to_string_lossy().replace('/', "\\");
        std::process::Command::new("explorer.exe")
            .arg(normalized)
            .spawn()?;
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg(path).spawn()?;
        Ok(())
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open").arg(path).spawn()?;
        Ok(())
    }
}

/// Build the Tauri system tray icon and menu for the running app and register [`TrayHandles`].
pub fn setup_tray(app: &App, running: bool) -> tauri::Result<TrayHandles> {
    setup_tray_with_error(app, running, None)
}

/// Build the Tauri system tray icon and menu with optional startup error context.
pub fn setup_tray_with_error(
    app: &App,
    running: bool,
    server_error: Option<&str>,
) -> tauri::Result<TrayHandles> {
    let status_label = format_status_label_with_error(running, server_error);
    let initial_autostart = match autostart::is_enabled() {
        Ok(enabled) => enabled,
        Err(err) => {
            logging::warn(format!("Could not read Windows autostart state: {err}"));
            false
        }
    };

    let status_item = MenuItem::with_id(app, MENU_ID_STATUS, &status_label, false, None::<&str>)?;
    let sep_top = PredefinedMenuItem::separator(app)?;
    let show_item = MenuItem::with_id(app, MENU_ID_SHOW, "Pencereyi Göster", true, None::<&str>)?;
    let autostart_item = CheckMenuItem::with_id(
        app,
        MENU_ID_AUTOSTART,
        "Başlangıçta Çalıştır",
        true,
        initial_autostart,
        None::<&str>,
    )?;
    let open_log_item = MenuItem::with_id(
        app,
        MENU_ID_OPEN_LOG,
        "Log Dosyasını Aç",
        true,
        None::<&str>,
    )?;
    let sep_bottom = PredefinedMenuItem::separator(app)?;
    let quit_item = MenuItem::with_id(app, MENU_ID_QUIT, "Çıkış", true, None::<&str>)?;

    let menu = Menu::with_items(
        app,
        &[
            &status_item,
            &sep_top,
            &show_item,
            &autostart_item,
            &open_log_item,
            &sep_bottom,
            &quit_item,
        ],
    )?;

    let autostart_handle = autostart_item.clone();
    let icon = build_tray_icon(running);

    let tray_icon = TrayIconBuilder::with_id(TRAY_ID)
        .icon(icon)
        .tooltip(&status_label)
        .menu(&menu)
        .on_menu_event(move |app_handle, event| match event.id().as_ref() {
            MENU_ID_SHOW => {
                show_main_window(app_handle);
            }
            MENU_ID_AUTOSTART => {
                let current = autostart::is_enabled().unwrap_or(false);
                let target = !current;
                match autostart::set_enabled(target) {
                    Ok(updated) => {
                        let _ = autostart_handle.set_checked(updated);
                        if updated {
                            logging::info("Windows autostart enabled");
                        } else {
                            logging::info("Windows autostart disabled");
                        }
                    }
                    Err(err) => {
                        let _ = autostart_handle.set_checked(current);
                        logging::error(format!("Failed to update Windows autostart: {err}"));
                    }
                }
            }
            MENU_ID_OPEN_LOG => {
                if let Err(err) = open_log_file() {
                    logging::error(format!("Failed to open log file: {err}"));
                }
            }
            MENU_ID_QUIT => {
                logging::info("Exit requested from system tray");
                app_handle.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::DoubleClick {
                button: MouseButton::Left,
                ..
            } = event
            {
                show_main_window(tray.app_handle());
            }
        })
        .build(app)?;

    let handles = TrayHandles {
        status_item,
        autostart_item,
        tray_icon,
    };
    app.manage(handles.clone());
    Ok(handles)
}

/// Generate an in-memory 32x32 RGBA Tauri [`Image`] featuring the transparent-background
/// 03 Tutulma (Eclipse) centered 360° warm cream ring, inner top-left Spice Amber crescent, and micro status dot.
pub fn build_tray_icon(running: bool) -> Image<'static> {
    Image::new_owned(build_tray_icon_rgba(running), ICON_SIZE, ICON_SIZE)
}

/// Generate raw 32x32 RGBA pixel bytes for the Vergil 03 Tutulma tray icon on a transparent canvas.
pub fn build_tray_icon_rgba(running: bool) -> Vec<u8> {
    let size = ICON_SIZE as usize;
    let mut pixels = vec![0u8; size * size * 4];

    let cream_color = [245u8, 230, 181]; // #F5E6B5
    let amber_color = [217u8, 119, 6]; // #D97706
    let status_color = if running {
        [16u8, 185, 129] // #10B981 emerald green
    } else {
        [208u8, 47, 47] // #D02F2F crimson
    };

    // 03 Tutulma exact geometry scaled 0.25 from the 128x128 reference coordinate system:
    // - Centered 360° warm cream ring: center (16.0, 16.0), r = 11.375, half_stroke = 1.625 (outer 13.0, inner 9.75)
    // - Inner top-left (~10:30) Spice Amber crescent: outer (16.0, 16.0) r = 8.25 minus inner cut (18.25, 18.25) r = 8.25
    // - Bottom-right micro status dot: center (27.0, 27.0), r = 2.75
    const RING_CX: f32 = 16.0;
    const RING_CY: f32 = 16.0;
    const RING_R: f32 = 11.375;
    const RING_HALF_STROKE: f32 = 1.625;

    const CRES_INNER_CX: f32 = 18.25;
    const CRES_INNER_CY: f32 = 18.25;
    const CRES_R: f32 = 8.25;

    const DOT_CX: f32 = 27.0;
    const DOT_CY: f32 = 27.0;
    const DOT_KNOCKOUT_R: f32 = 3.0;
    const DOT_R: f32 = 2.75;

    for y in 0..size {
        for x in 0..size {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;

            // 1. Fully closed 360° warm cream circular ring (unbroken, centered at (16, 16)).
            let dist_ring_center = (px - RING_CX).hypot(py - RING_CY);
            let sdf_ring = (dist_ring_center - RING_R).abs() - RING_HALF_STROKE;
            let ring_alpha = smooth_coverage(sdf_ring);

            // 2. Inner top-left (~10:30) curved Spice Amber crescent inside the cream ring void.
            let d_outer = dist_ring_center - CRES_R;
            let d_inner = (px - CRES_INNER_CX).hypot(py - CRES_INNER_CY) - CRES_R;
            let sdf_cres = d_outer.max(-d_inner);
            let cres_alpha = smooth_coverage(sdf_cres);

            // Composite cream ring + inner amber crescent over transparent canvas.
            let mut out_rgb = [0.0_f32; 3];
            let mut out_a = 0.0_f32;

            if ring_alpha > 0.0 {
                out_rgb = [
                    cream_color[0] as f32 * ring_alpha,
                    cream_color[1] as f32 * ring_alpha,
                    cream_color[2] as f32 * ring_alpha,
                ];
                out_a = ring_alpha;
            }
            if cres_alpha > 0.0 {
                let inv = 1.0 - cres_alpha;
                out_rgb[0] = amber_color[0] as f32 * cres_alpha + out_rgb[0] * inv;
                out_rgb[1] = amber_color[1] as f32 * cres_alpha + out_rgb[1] * inv;
                out_rgb[2] = amber_color[2] as f32 * cres_alpha + out_rgb[2] * inv;
                out_a = cres_alpha + out_a * inv;
            }

            // 3. Bottom-right micro status dot (#10B981 / #D02F2F) with clean transparent knockout ring.
            let dist_dot = (px - DOT_CX).hypot(py - DOT_CY);
            if dist_dot < DOT_KNOCKOUT_R + 0.8 {
                let knockout = smooth_coverage(dist_dot - DOT_KNOCKOUT_R);
                let keep = 1.0 - knockout;
                out_rgb[0] *= keep;
                out_rgb[1] *= keep;
                out_rgb[2] *= keep;
                out_a *= keep;

                let dot_alpha = smooth_coverage(dist_dot - DOT_R);
                if dot_alpha > 0.0 {
                    let inv = 1.0 - dot_alpha;
                    out_rgb[0] = status_color[0] as f32 * dot_alpha + out_rgb[0] * inv;
                    out_rgb[1] = status_color[1] as f32 * dot_alpha + out_rgb[1] * inv;
                    out_rgb[2] = status_color[2] as f32 * dot_alpha + out_rgb[2] * inv;
                    out_a = dot_alpha + out_a * inv;
                }
            }

            let offset = (y * size + x) * 4;
            if out_a > 0.001 {
                pixels[offset] = (out_rgb[0] / out_a).round().clamp(0.0, 255.0) as u8;
                pixels[offset + 1] = (out_rgb[1] / out_a).round().clamp(0.0, 255.0) as u8;
                pixels[offset + 2] = (out_rgb[2] / out_a).round().clamp(0.0, 255.0) as u8;
                pixels[offset + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }

    pixels
}

fn smooth_coverage(sdf: f32) -> f32 {
    (0.5 - sdf).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_status_label_handles_p2p_ready_stopped_and_error() {
        assert_eq!(format_status_label(true), "Vergil — P2P Hazır");
        assert_eq!(format_status_label(false), "Vergil — P2P Kapalı");
        assert_eq!(
            format_status_label_with_error(true, Some("ignored when running")),
            "Vergil — P2P Hazır"
        );
        assert_eq!(
            format_status_label_with_error(false, Some("QUIC bind failed")),
            "Vergil — P2P Hatası: QUIC bind failed"
        );
        assert_eq!(
            format_status_label_with_error(false, Some("   ")),
            "Vergil — P2P Kapalı"
        );
    }

    #[test]
    fn tray_icon_generates_valid_32x32_rgba_buffer() {
        let running_rgba = build_tray_icon_rgba(true);
        let stopped_rgba = build_tray_icon_rgba(false);

        assert_eq!(running_rgba.len(), (ICON_SIZE * ICON_SIZE * 4) as usize);
        assert_eq!(stopped_rgba.len(), (ICON_SIZE * ICON_SIZE * 4) as usize);

        let pixel = |buf: &[u8], x: usize, y: usize| -> [u8; 4] {
            let offset = (y * ICON_SIZE as usize + x) * 4;
            [buf[offset], buf[offset + 1], buf[offset + 2], buf[offset + 3]]
        };

        // Transparent canvas: outer corners and ring center (16, 16) void must be fully transparent.
        assert_eq!(pixel(&running_rgba, 0, 0)[3], 0);
        assert_eq!(pixel(&running_rgba, 31, 0)[3], 0);
        assert_eq!(pixel(&running_rgba, 0, 31)[3], 0);
        assert_eq!(pixel(&running_rgba, 31, 31)[3], 0);
        assert_eq!(pixel(&running_rgba, 16, 16)[3], 0);
        assert_eq!(pixel(&running_rgba, 15, 15)[3], 0);

        // Zero exterior overflow outside the cream ring at top-left.
        assert_eq!(pixel(&running_rgba, 5, 5)[3], 0);
        assert_eq!(pixel(&running_rgba, 3, 8)[3], 0);
        assert_eq!(pixel(&running_rgba, 8, 3)[3], 0);

        // Fully closed 360° warm cream (#F5E6B5) ring verified across all 8 compass directions
        // and a full 36-step sweep along r = 11.375 around (16.0, 16.0).
        let ring_samples = [
            (16, 4),  // N
            (24, 7),  // NE
            (27, 16), // E
            (24, 24), // SE
            (16, 27), // S
            (7, 24),  // SW
            (4, 16),  // W
            (7, 7),   // NW
        ];
        for (rx, ry) in ring_samples {
            assert_eq!(
                pixel(&running_rgba, rx, ry),
                [245, 230, 181, 255],
                "expected solid warm cream ring at ({rx}, {ry})"
            );
        }
        for step in 0..36 {
            let angle = (step as f32) * std::f32::consts::TAU / 36.0;
            let sx = (16.0 + 11.375 * angle.cos()).floor() as usize;
            let sy = (16.0 + 11.375 * angle.sin()).floor() as usize;
            assert_eq!(
                pixel(&running_rgba, sx, sy),
                [245, 230, 181, 255],
                "expected uninterrupted 360° cream ring at step {step} ({sx}, {sy})"
            );
        }

        // Inner top-left (~10:30) curved Spice Amber (#D97706) crescent inside the cream ring void.
        assert_eq!(pixel(&running_rgba, 11, 11), [217, 119, 6, 255]);
        assert_eq!(pixel(&running_rgba, 10, 13), [217, 119, 6, 255]);
        assert_eq!(pixel(&running_rgba, 13, 10), [217, 119, 6, 255]);

        // Opposite inner void (bottom-right inside the ring) has no amber crescent.
        assert_eq!(pixel(&running_rgba, 20, 20)[3], 0);
        assert_eq!(pixel(&running_rgba, 21, 16)[3], 0);
        assert_eq!(pixel(&running_rgba, 16, 21)[3], 0);

        // Bottom-right micro status dot at (27.0, 27.0), r = 2.75: emerald (#10B981) running, crimson (#D02F2F) stopped.
        assert_eq!(pixel(&running_rgba, 27, 27), [16, 185, 129, 255]);
        assert_eq!(pixel(&running_rgba, 26, 26), [16, 185, 129, 255]);
        assert_eq!(pixel(&stopped_rgba, 27, 27), [208, 47, 47, 255]);
        assert_eq!(pixel(&stopped_rgba, 26, 26), [208, 47, 47, 255]);

        let img = build_tray_icon(true);
        assert_eq!(img.width(), ICON_SIZE);
        assert_eq!(img.height(), ICON_SIZE);
    }
}
