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

/// Format the non-clickable tray status header line.
pub fn format_status_label(bind_addr: Option<&str>) -> String {
    match bind_addr.map(str::trim).filter(|s| !s.is_empty()) {
        Some(addr) => format!("Vergil — Çalışıyor ({addr})"),
        None => "Vergil — Yapılandırma eksik".to_string(),
    }
}

/// Format the tray status header line, reflecting a server startup error when present.
pub fn format_status_label_with_error(
    bind_addr: Option<&str>,
    server_error: Option<&str>,
) -> String {
    if let Some(addr) = bind_addr.map(str::trim).filter(|s| !s.is_empty()) {
        return format!("Vergil — Çalışıyor ({addr})");
    }
    if server_error.map(str::trim).is_some_and(|s| !s.is_empty()) {
        return "Vergil — Sunucu başlatılamadı".to_string();
    }
    format_status_label(None)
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
    /// Update tray status label, tooltip, and green/amber status icon.
    pub fn update_server_status(&self, bind_addr: Option<&str>) {
        self.update_server_status_with_error(bind_addr, None);
    }

    /// Update tray status label, tooltip, and green/amber status icon with optional error context.
    pub fn update_server_status_with_error(
        &self,
        bind_addr: Option<&str>,
        server_error: Option<&str>,
    ) {
        let label = format_status_label_with_error(bind_addr, server_error);
        let running = bind_addr.map(str::trim).is_some_and(|s| !s.is_empty());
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
pub fn update_tray_server_status<R: Runtime>(app: &AppHandle<R>, bind_addr: Option<&str>) {
    update_tray_server_status_with_error(app, bind_addr, None);
}

/// Refresh the tray status text, tooltip, and icon from Tauri managed state with optional error.
pub fn update_tray_server_status_with_error<R: Runtime>(
    app: &AppHandle<R>,
    bind_addr: Option<&str>,
    server_error: Option<&str>,
) {
    if let Some(handles) = app.try_state::<TrayHandles<R>>() {
        handles.update_server_status_with_error(bind_addr, server_error);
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
pub fn setup_tray(app: &App, bind_addr: Option<&str>) -> tauri::Result<TrayHandles> {
    setup_tray_with_error(app, bind_addr, None)
}

/// Build the Tauri system tray icon and menu with optional startup error context.
pub fn setup_tray_with_error(
    app: &App,
    bind_addr: Option<&str>,
    server_error: Option<&str>,
) -> tauri::Result<TrayHandles> {
    let status_label = format_status_label_with_error(bind_addr, server_error);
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
    let running = bind_addr.map(str::trim).is_some_and(|s| !s.is_empty());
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

/// Generate an in-memory 32x32 RGBA Tauri [`Image`] featuring a crisp "V" glyph
/// and status indicator dot on a dark rounded square background.
pub fn build_tray_icon(running: bool) -> Image<'static> {
    Image::new_owned(build_tray_icon_rgba(running), ICON_SIZE, ICON_SIZE)
}

/// Generate raw 32x32 RGBA pixel bytes for the Vergil tray icon.
pub fn build_tray_icon_rgba(running: bool) -> Vec<u8> {
    let size = ICON_SIZE as usize;
    let mut pixels = vec![0u8; size * size * 4];

    let bg_color = [18u8, 24, 38];
    let border_color = [56u8, 70, 96];
    let glyph_color = [241u8, 245, 249];
    let status_color = if running {
        [34u8, 197, 94] // emerald green
    } else {
        [245u8, 158, 11] // amber warning
    };

    for y in 0..size {
        for x in 0..size {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;

            // Signed distance to a rounded square centered at (16, 16), half-extent 15, radius 6.
            let sdf_box = rounded_box_sdf(px - 16.0, py - 16.0, 15.0, 15.0, 6.0);
            if sdf_box > 0.75 {
                continue;
            }

            let box_alpha = smooth_coverage(sdf_box);
            let mut color = if sdf_box > -1.2 {
                border_color
            } else {
                bg_color
            };

            // Bold "V" glyph composed of two angled strokes meeting at (16.0, 23.2).
            let dist_left = point_to_segment_dist(px, py, 8.2, 8.2, 16.0, 23.2);
            let dist_right = point_to_segment_dist(px, py, 23.8, 8.2, 16.0, 23.2);
            let dist_v = dist_left.min(dist_right) - 2.15;
            if dist_v < 0.75 {
                let cov = smooth_coverage(dist_v);
                color = blend_rgb(color, glyph_color, cov);
            }

            // Status indicator dot in the bottom-right corner with subtle dark halo.
            let dist_dot = ((px - 25.0).powi(2) + (py - 25.0).powi(2)).sqrt();
            if dist_dot < 4.4 {
                if dist_dot > 3.0 {
                    let halo_cov = smooth_coverage(dist_dot - 4.1);
                    color = blend_rgb(color, bg_color, halo_cov);
                } else {
                    let dot_cov = smooth_coverage(dist_dot - 2.75);
                    color = blend_rgb(color, status_color, dot_cov);
                }
            }

            let offset = (y * size + x) * 4;
            pixels[offset] = color[0];
            pixels[offset + 1] = color[1];
            pixels[offset + 2] = color[2];
            pixels[offset + 3] = (box_alpha * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }

    pixels
}

fn rounded_box_sdf(dx: f32, dy: f32, bx: f32, by: f32, radius: f32) -> f32 {
    let qx = dx.abs() - bx + radius;
    let qy = dy.abs() - by + radius;
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    let inside = qx.max(qy).min(0.0);
    outside + inside - radius
}

fn point_to_segment_dist(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let vx = bx - ax;
    let vy = by - ay;
    let wx = px - ax;
    let wy = py - ay;
    let len_sq = vx * vx + vy * vy;
    let t = if len_sq <= f32::EPSILON {
        0.0
    } else {
        ((wx * vx + wy * vy) / len_sq).clamp(0.0, 1.0)
    };
    let proj_x = ax + t * vx;
    let proj_y = ay + t * vy;
    ((px - proj_x).powi(2) + (py - proj_y).powi(2)).sqrt()
}

fn smooth_coverage(sdf: f32) -> f32 {
    (0.5 - sdf).clamp(0.0, 1.0)
}

fn blend_rgb(base: [u8; 3], overlay: [u8; 3], alpha: f32) -> [u8; 3] {
    let a = alpha.clamp(0.0, 1.0);
    let inv = 1.0 - a;
    [
        (base[0] as f32 * inv + overlay[0] as f32 * a).round() as u8,
        (base[1] as f32 * inv + overlay[1] as f32 * a).round() as u8,
        (base[2] as f32 * inv + overlay[2] as f32 * a).round() as u8,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_status_label_handles_running_and_missing_config() {
        assert_eq!(
            format_status_label(Some("127.0.0.1:8787")),
            "Vergil — Çalışıyor (127.0.0.1:8787)"
        );
        assert_eq!(
            format_status_label(None),
            "Vergil — Yapılandırma eksik"
        );
        assert_eq!(
            format_status_label(Some("   ")),
            "Vergil — Yapılandırma eksik"
        );
    }

    #[test]
    fn tray_icon_generates_valid_32x32_rgba_buffer() {
        let running_rgba = build_tray_icon_rgba(true);
        let warning_rgba = build_tray_icon_rgba(false);

        assert_eq!(running_rgba.len(), (ICON_SIZE * ICON_SIZE * 4) as usize);
        assert_eq!(warning_rgba.len(), (ICON_SIZE * ICON_SIZE * 4) as usize);

        // Top-left outer corner (0, 0) must be transparent due to rounded corners.
        assert_eq!(running_rgba[3], 0);

        // Bottom vertex of "V" at (16, 22) should be opaque and bright.
        let v_offset = (22 * ICON_SIZE as usize + 16) * 4;
        assert_eq!(running_rgba[v_offset + 3], 255);
        assert!(running_rgba[v_offset] > 200);

        // Status dot at (25, 25) should differ between running (green) and warning (amber).
        let dot_offset = (25 * ICON_SIZE as usize + 25) * 4;
        assert_eq!(running_rgba[dot_offset + 3], 255);
        assert!(running_rgba[dot_offset + 1] > running_rgba[dot_offset]); // green > red
        assert!(warning_rgba[dot_offset] > warning_rgba[dot_offset + 2]); // red > blue

        let img = build_tray_icon(true);
        assert_eq!(img.width(), ICON_SIZE);
        assert_eq!(img.height(), ICON_SIZE);
    }
}
