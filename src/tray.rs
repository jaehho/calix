//! The tray icon: a StatusNotifierItem, which waybar, Quickshell, KDE, XFCE
//! and GNOME's AppIndicator extension show. Left click brings up the window,
//! middle click starts a new event, and the menu has the rest. It is up while
//! Calix keeps running without its window, and closing the window leaves
//! Calix here only while a tray shows the icon.
//!
//! The item runs on ksni's own thread, so what it does goes back to the GTK
//! thread as an `app.*` action.

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use gtk::{gio, glib, prelude::*};
use ksni::blocking::TrayMethods;

/// The actions the tray's clicks and menu run, registered on the app.
pub(crate) const APP_ACTIONS: [&str; 3] = ["open", "new-event", "sync-now"];

/// What left and middle click run.
const CLICK: &str = "open";
const MIDDLE_CLICK: &str = "new-event";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Row {
    Item {
        label: &'static str,
        action: &'static str,
    },
    Separator,
}

fn menu_rows() -> Vec<Row> {
    let item = |label, action| Row::Item { label, action };
    vec![
        item("Open Calix", "open"),
        item("New Event…", "new-event"),
        item("Sync Now", "sync-now"),
        Row::Separator,
        item("Quit", "quit"),
    ]
}

/// Where the icon goes under the folder the item names as its theme.
const ICON_DIR: &str = "scalable/apps";

/// A host searches the folder as an icon theme, which needs an index.
const INDEX: &str = "[Icon Theme]
Name=Hicolor
Comment=Calix's tray icon
Directories=scalable/apps

[scalable/apps]
Size=128
MinSize=8
MaxSize=512
Type=Scalable
Context=Applications
";

struct Item {
    online: Arc<AtomicBool>,
    theme: String,
}

impl ksni::Tray for Item {
    fn id(&self) -> String {
        "calix".into()
    }

    fn title(&self) -> String {
        "Calix".into()
    }

    fn category(&self) -> ksni::Category {
        ksni::Category::ApplicationStatus
    }

    fn icon_name(&self) -> String {
        crate::APP_ID.into()
    }

    fn icon_theme_path(&self) -> String {
        self.theme.clone()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: "Calix".into(),
            ..ksni::ToolTip::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        run(CLICK);
    }

    fn secondary_activate(&mut self, _x: i32, _y: i32) {
        run(MIDDLE_CLICK);
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        menu_rows()
            .into_iter()
            .map(|row| match row {
                Row::Item { label, action } => ksni::menu::StandardItem {
                    label: label.into(),
                    activate: Box::new(move |_: &mut Item| run(action)),
                    ..ksni::menu::StandardItem::default()
                }
                .into(),
                Row::Separator => ksni::MenuItem::Separator,
            })
            .collect()
    }

    fn watcher_online(&self) {
        self.online.store(true, Ordering::Relaxed);
    }

    fn watcher_offline(&self, _reason: ksni::OfflineReason) -> bool {
        // The bar restarting, or not up yet at login: keep waiting for it.
        self.online.store(false, Ordering::Relaxed);
        true
    }
}

/// Runs one of the app's actions on the GTK thread.
fn run(action: &'static str) {
    glib::MainContext::default().invoke(move || {
        if let Some(app) = gio::Application::default() {
            app.activate_action(action, None);
        }
    });
}

struct Tray {
    handle: Arc<Mutex<Option<ksni::blocking::Handle<Item>>>>,
    online: Arc<AtomicBool>,
}

thread_local! {
    static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) };
}

/// Puts the icon up, once per process. Registering talks to the session bus,
/// so it happens off the GTK thread.
pub(crate) fn show() {
    TRAY.with(|tray| {
        if tray.borrow().is_some() {
            return;
        }
        // Registering either works or tells the item the watcher is away.
        let online = Arc::new(AtomicBool::new(true));
        let handle = Arc::new(Mutex::new(None));
        let theme = write_icons().map_or_else(
            |error| {
                eprintln!("calix: tray icon: {error}");
                String::new()
            },
            |dir| dir.display().to_string(),
        );
        let item = Item {
            online: online.clone(),
            theme,
        };
        let slot = handle.clone();
        let failed = online.clone();
        std::thread::spawn(move || {
            // A sandbox may not own the item's well-known name.
            match item
                .disable_dbus_name(crate::autostart::sandboxed())
                .assume_sni_available(true)
                .spawn()
            {
                Ok(spawned) => *slot.lock().expect("the tray handle") = Some(spawned),
                Err(error) => {
                    failed.store(false, Ordering::Relaxed);
                    eprintln!("calix: no tray icon: {error}");
                }
            }
        });
        *tray.borrow_mut() = Some(Tray { handle, online });
    });
}

/// Whether a tray is showing the icon, so closing the window leaves
/// something to click.
pub(crate) fn shown() -> bool {
    TRAY.with(|tray| {
        tray.borrow().as_ref().is_some_and(|tray| {
            tray.online.load(Ordering::Relaxed)
                && tray.handle.lock().is_ok_and(|handle| handle.is_some())
        })
    })
}

/// The icon as a file, where a tray host can read it.
fn write_icons() -> std::io::Result<PathBuf> {
    let base = glib::user_runtime_dir().join("calix").join("icons");
    let dir = base.join("hicolor").join(ICON_DIR);
    std::fs::create_dir_all(&dir)?;
    std::fs::write(base.join("hicolor/index.theme"), INDEX)?;
    std::fs::write(
        dir.join(format!("{}.svg", crate::APP_ID)),
        include_str!("../dist/com.smallswope.Calix.svg"),
    )?;
    Ok(base)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn actions() -> Vec<&'static str> {
        menu_rows()
            .into_iter()
            .filter_map(|row| match row {
                Row::Item { action, .. } => Some(action),
                Row::Separator => None,
            })
            .collect()
    }

    #[test]
    fn click_brings_up_the_window_and_middle_click_starts_an_event() {
        assert_eq!(CLICK, "open");
        assert_eq!(MIDDLE_CLICK, "new-event");
    }

    #[test]
    fn the_tray_menu_ends_with_quit() {
        assert_eq!(
            menu_rows().last(),
            Some(&Row::Item {
                label: "Quit",
                action: "quit"
            })
        );
    }

    #[test]
    fn every_tray_action_is_one_the_app_registers() {
        for action in actions().into_iter().chain([CLICK, MIDDLE_CLICK]) {
            assert!(
                action == "quit" || APP_ACTIONS.contains(&action),
                "{action} is not an app action"
            );
        }
    }

    #[test]
    fn the_icon_theme_index_lists_the_folder_the_icon_is_in() {
        let directories = INDEX
            .lines()
            .find_map(|line| line.strip_prefix("Directories="))
            .expect("an index names its directories");
        assert!(!ICON_DIR.is_empty());
        assert!(directories.split(',').any(|dir| dir == ICON_DIR));
        assert!(INDEX.contains(&format!("[{ICON_DIR}]")));
    }
}
