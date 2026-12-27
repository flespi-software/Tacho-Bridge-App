//! The system tray icon: the Show/Quit menu, and the station health at a
//! glance while the window is hidden — a badge on the icon, the tooltip and
//! two status lines on top of the menu (`show_health`, driven by `health`).
//!
//! The status lines repeat the tooltip on purpose: a Linux tray shows no
//! tooltip, and a menu is the one thing every tray has.

use std::sync::OnceLock;

use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

use crate::health::{Health, Severity};

const TRAY_ID: &str = "tba-tray";

/// The two status lines of the tray menu.
struct StatusItems {
    link: MenuItem<tauri::Wry>,
    cards: MenuItem<tauri::Wry>,
}

static STATUS_ITEMS: OnceLock<StatusItems> = OnceLock::new();

/// Creates the system tray icon with its status lines and the Show/Quit
/// menu. Failure is reported to the caller instead of aborting setup — the
/// app is fully usable without a tray, closing the window then simply quits.
pub fn setup(app: &tauri::App) -> tauri::Result<()> {
    // Disabled items: they are read, not clicked.
    let link_item = MenuItem::with_id(app, "status-link", "Starting…", false, None::<&str>)?;
    let cards_item = MenuItem::with_id(
        app,
        "status-cards",
        "No cards inserted",
        false,
        None::<&str>,
    )?;
    let separator = PredefinedMenuItem::separator(app)?;
    let show_item = MenuItem::with_id(app, "show", "Show Window", true, None::<&str>)?;
    let quit_item = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    let tray_menu = Menu::with_items(
        app,
        &[&link_item, &cards_item, &separator, &show_item, &quit_item],
    )?;

    let mut tray = TrayIconBuilder::with_id(TRAY_ID)
        .tooltip("Tacho Bridge Application")
        .menu(&tray_menu)
        // macOS convention is menu on left click; on Windows the left click
        // restores the window and the menu stays on right click.
        .show_menu_on_left_click(cfg!(target_os = "macos"))
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show" => crate::show_main_window(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                crate::show_main_window(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    // Kept before the icon exists: the health loop looks the icon up first,
    // and must find the lines once it does.
    let _ = STATUS_ITEMS.set(StatusItems {
        link: link_item,
        cards: cards_item,
    });
    tray.build(app)?;
    Ok(())
}

/// What the tray shows now, so that only a change touches it.
#[derive(Default)]
pub struct Shown {
    link: String,
    cards: String,
    severity: Option<Severity>,
}

/// Brings the tray in step with the station health: the status lines, the
/// tooltip and the badge of the icon. A no-op without a tray.
pub fn show_health(app: &tauri::AppHandle, health: &Health, shown: &mut Shown) {
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        return;
    };
    let link = health.link_line();
    let cards = health.cards_line();
    if shown.link != link || shown.cards != cards {
        if let Some(items) = STATUS_ITEMS.get() {
            log_failure("status line", items.link.set_text(link));
            log_failure("status line", items.cards.set_text(&cards));
        }
        log_failure(
            "tooltip",
            tray.set_tooltip(Some(format!("Tacho Bridge\n{link}\n{cards}"))),
        );
        shown.link = link.to_string();
        shown.cards = cards;
    }

    let severity = health.severity();
    if shown.severity != Some(severity) {
        if let Some(base) = app.default_window_icon() {
            let icon = match severity {
                Severity::Ok => base.clone(),
                Severity::Warning => badged(base, WARNING_BADGE),
                Severity::Error => badged(base, ERROR_BADGE),
            };
            log_failure("icon", tray.set_icon(Some(icon)));
        }
        shown.severity = Some(severity);
    }
}

fn log_failure(what: &str, result: tauri::Result<()>) {
    if let Err(e) = result {
        log::debug!("[TRAY] status=update_failed what={} err={}", what, e);
    }
}

/// Badge colours, RGB: something needs a look, and no server connection.
const WARNING_BADGE: [u8; 3] = [0xF5, 0x9E, 0x0B];
const ERROR_BADGE: [u8; 3] = [0xDC, 0x26, 0x26];

/// The icon with a round badge in its bottom right corner, ringed in white
/// so it stands out on a light and on a dark panel alike.
fn badged(base: &Image<'_>, color: [u8; 3]) -> Image<'static> {
    let (width, height) = (base.width() as usize, base.height() as usize);
    let mut pixels = base.rgba().to_vec();
    if width == 0 || height == 0 || pixels.len() != width * height * 4 {
        return Image::new_owned(pixels, base.width(), base.height());
    }
    let size = width.min(height) as f32;
    let radius = size * 0.26;
    let ring = (size * 0.06).max(1.0);
    let center_x = width as f32 - radius - ring;
    let center_y = height as f32 - radius - ring;
    for y in 0..height {
        for x in 0..width {
            let dx = x as f32 + 0.5 - center_x;
            let dy = y as f32 + 0.5 - center_y;
            let distance = (dx * dx + dy * dy).sqrt();
            let rgb = if distance <= radius {
                color
            } else if distance <= radius + ring {
                [0xFF; 3]
            } else {
                continue;
            };
            let at = (y * width + x) * 4;
            pixels[at..at + 3].copy_from_slice(&rgb);
            pixels[at + 3] = 0xFF;
        }
    }
    Image::new_owned(pixels, base.width(), base.height())
}

/// Marker of the hint shown once, kept in the application folder.
const HINT_MARKER: &str = "tray-hint-shown";

/// Creates the marker; true when it was not there, so the hint is due.
fn claim_marker(path: &std::path::Path) -> bool {
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .is_ok()
}

/// Tells the user, the first time the window is closed to the tray, that the
/// application did not quit: the window is gone and nothing else says that
/// the cards are still served. Once per installation (a marker file), and
/// not at all with the system notifications switched off.
pub fn hint_window_hidden(app: &tauri::AppHandle) {
    static CHECKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if CHECKED.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    if !crate::config::os_notifications() {
        return;
    }
    let app = app.clone();
    // Off the event thread: a file is touched.
    tauri::async_runtime::spawn_blocking(move || {
        let Ok(dir) = crate::config::app_dir() else {
            return;
        };
        if !claim_marker(&dir.join(HINT_MARKER)) {
            return;
        }
        crate::health::notices::show(
            &app,
            &crate::health::notices::Notice {
                title: "Tacho Bridge is still running".to_string(),
                body: "The window is closed, the cards stay online. Open it again from the \
                       tray icon. To exit, use Quit in the tray menu or in Settings."
                    .to_string(),
            },
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hint_marker_is_claimed_once() {
        let dir = std::env::temp_dir().join(format!("tba-tray-hint-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch folder");
        let marker = dir.join(HINT_MARKER);
        assert!(claim_marker(&marker));
        assert!(!claim_marker(&marker));
        // a folder that is not there claims nothing, and shows nothing
        assert!(!claim_marker(&dir.join("missing").join(HINT_MARKER)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn pixel(image: &Image<'_>, x: usize, y: usize) -> [u8; 4] {
        let at = (y * image.width() as usize + x) * 4;
        image.rgba()[at..at + 4].try_into().unwrap()
    }

    #[test]
    fn the_badge_sits_in_the_bottom_right_corner() {
        let base = Image::new_owned(vec![0x10; 32 * 32 * 4], 32, 32);
        let icon = badged(&base, ERROR_BADGE);
        assert_eq!((icon.width(), icon.height()), (32, 32));
        // centre of the badge: radius 8.32, ring 1.92, so (21.76, 21.76)
        assert_eq!(pixel(&icon, 21, 21), [0xDC, 0x26, 0x26, 0xFF]);
        // the ring around it
        assert_eq!(pixel(&icon, 21, 12), [0xFF, 0xFF, 0xFF, 0xFF]);
        // the rest of the icon is untouched
        assert_eq!(pixel(&icon, 0, 0), [0x10; 4]);
        assert_eq!(pixel(&icon, 16, 5), [0x10; 4]);
        assert_eq!(pixel(&icon, 5, 16), [0x10; 4]);
    }

    #[test]
    fn an_icon_with_a_broken_buffer_is_left_as_it_is() {
        let base = Image::new_owned(vec![0x10; 7], 32, 32);
        assert_eq!(badged(&base, WARNING_BADGE).rgba(), &[0x10; 7]);
        let empty = Image::new_owned(Vec::new(), 0, 0);
        assert!(badged(&empty, WARNING_BADGE).rgba().is_empty());
    }
}
