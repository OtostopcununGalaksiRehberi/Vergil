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
    /// Update tray status label, tooltip, and green/crimson status icon.
    pub fn update_server_status(&self, bind_addr: Option<&str>) {
        self.update_server_status_with_error(bind_addr, None);
    }

    /// Update tray status label, tooltip, and green/crimson status icon with optional error context.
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

/// Generate an in-memory 32x32 RGBA Tauri [`Image`] featuring the 03 Tutulma (Eclipse)
/// sentinel ring, vertical amber light slit, and micro status dot on a dark rounded square.
pub fn build_tray_icon(running: bool) -> Image<'static> {
    Image::new_owned(build_tray_icon_rgba(running), ICON_SIZE, ICON_SIZE)
}

/// Generate raw 32x32 RGBA pixel bytes for the Vergil 03 Tutulma tray icon.
pub fn build_tray_icon_rgba(running: bool) -> Vec<u8> {
    let size = ICON_SIZE as usize;
    let mut pixels = vec![0u8; size * size * 4];

    let bg_color = [11u8, 18, 36]; // #0B1224
    let border_color = [36u8, 52, 82]; // #243452
    let ring_color = [245u8, 230, 181]; // #F5E6B5
    let slit_color = [217u8, 119, 6]; // #D97706
    let status_color = if running {
        [16u8, 185, 129] // #10B981 emerald green
    } else {
        [208u8, 47, 47] // #D02F2F crimson
    };

    for y in 0..size {
        for x in 0..size {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let dx = px - 16.0;
            let dy = py - 16.0;

            // Signed distance to a rounded square centered at (16, 16), half-extent 15, radius 6.5.
            let sdf_box = rounded_box_sdf(dx, dy, 15.0, 15.0, 6.5);
            if sdf_box > 0.75 {
                continue;
            }

            let box_alpha = smooth_coverage(sdf_box);
            let border_cov = smooth_coverage(-(sdf_box + 1.15));
            let mut color = blend_rgb(bg_color, border_color, border_cov);

            // 03 Tutulma: split circular sentinel ring (R_in = 6.25, R_out = 9.5) with vertical channel.
            let radius = (dx * dx + dy * dy).sqrt();
            let dist_ring = (radius - 7.875).abs() - 1.625;
            let dist_channel = 2.4 - dx.abs();
            let sdf_arcs = dist_ring.max(dist_channel);
            if sdf_arcs < 0.75 {
                let cov = smooth_coverage(sdf_arcs);
                color = blend_rgb(color, ring_color, cov);
            }

            // Vertical Arrakis Spice Amber light slit bisecting the sentinel ring.
            let sdf_slit = rounded_box_sdf(dx, dy, 1.0, 11.5, 0.95);
            if sdf_slit < 0.75 {
                let cov = smooth_coverage(sdf_slit);
                color = blend_rgb(color, slit_color, cov);
            }

            // Micro status indicator dot in the bottom-right corner with a subtle dark halo.
            let dist_dot = ((px - 25.5).powi(2) + (py - 25.5).powi(2)).sqrt();
            if dist_dot < 4.2 {
                let halo_cov = smooth_coverage(dist_dot - 3.6);
                color = blend_rgb(color, bg_color, halo_cov);
                let dot_cov = smooth_coverage(dist_dot - 2.5);
                color = blend_rgb(color, status_color, dot_cov);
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
        let stopped_rgba = build_tray_icon_rgba(false);

        assert_eq!(running_rgba.len(), (ICON_SIZE * ICON_SIZE * 4) as usize);
        assert_eq!(stopped_rgba.len(), (ICON_SIZE * ICON_SIZE * 4) as usize);

        let pixel = |buf: &[u8], x: usize, y: usize| -> [u8; 4] {
            let offset = (y * ICON_SIZE as usize + x) * 4;
            [buf[offset], buf[offset + 1], buf[offset + 2], buf[offset + 3]]
        };

        // Outer corners must be transparent due to the rounded squircle mask.
        assert_eq!(pixel(&running_rgba, 0, 0)[3], 0);
        assert_eq!(pixel(&running_rgba, 31, 0)[3], 0);
        assert_eq!(pixel(&running_rgba, 0, 31)[3], 0);

        // Cream sentinel arcs (#F5E6B5) on the left (8, 16) and right (23, 16) halves.
        assert_eq!(pixel(&running_rgba, 8, 16), [245, 230, 181, 255]);
        assert_eq!(pixel(&running_rgba, 23, 16), [245, 230, 181, 255]);

        // Dark background separator channel (#0B1224) cleanly dividing the ring and slit.
        assert_eq!(pixel(&running_rgba, 14, 16), [11, 18, 36, 255]);
        assert_eq!(pixel(&running_rgba, 17, 16), [11, 18, 36, 255]);

        // Vertical Arrakis Spice Amber slit (#D97706) through the center and upper span.
        assert_eq!(pixel(&running_rgba, 16, 16), [217, 119, 6, 255]);
        assert_eq!(pixel(&running_rgba, 16, 6), [217, 119, 6, 255]);

        // Bottom-right micro status dot: emerald green (#10B981) when running, crimson (#D02F2F) when stopped.
        assert_eq!(pixel(&running_rgba, 25, 25), [16, 185, 129, 255]);
        assert_eq!(pixel(&stopped_rgba, 25, 25), [208, 47, 47, 255]);

        let img = build_tray_icon(true);
        assert_eq!(img.width(), ICON_SIZE);
        assert_eq!(img.height(), ICON_SIZE);
    }
}
