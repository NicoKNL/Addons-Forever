//! System tray (menu + click-to-restore). Windows-first; on Linux the tray is
//! not linked (keeps the dependency tree slim, no gtk needed for dev builds).

#[allow(dead_code)] // variants used on Windows/macOS
pub enum TrayAction {
    Show,
    Check,
    Quit,
    /// AF-UI2-C3 (AFUI-20): the ready app swap (menu item enabled while a
    /// restart is pending)
    Restart,
    None,
}

#[cfg(any(windows, target_os = "macos"))]
mod imp {
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, TrayIcon, TrayIconBuilder, TrayIconEvent};

    use super::TrayAction;

    pub struct TrayCtl {
        _tray: TrayIcon,
        id_show: tray_icon::menu::MenuId,
        id_check: tray_icon::menu::MenuId,
        id_quit: tray_icon::menu::MenuId,
        id_restart: tray_icon::menu::MenuId,
        item_restart: MenuItem,
    }

    impl TrayCtl {
        pub fn setup(app_version: &str) -> Result<Self, String> {
            let (w, h, rgba) = crate::icon::tray_icon_rgba();
            let icon = Icon::from_rgba(rgba, w, h).map_err(|e| e.to_string())?;

            let menu = Menu::new();
            let item_show =
                MenuItem::new(format!("Open Addons Forever ({app_version})"), true, None);
            let item_check = MenuItem::new("Check updates", true, None);
            // AF-UI2-C3 (AFUI-20): the quiet restart path (enabled while a
            // swap is ready, see `set_restart_enabled`)
            let item_restart = MenuItem::new(crate::app::RESTART_READY_TEXT, false, None);
            let sep = PredefinedMenuItem::separator();
            let item_quit = MenuItem::new("Quit", true, None);
            menu.append(&item_show).map_err(|e| e.to_string())?;
            menu.append(&item_check).map_err(|e| e.to_string())?;
            menu.append(&item_restart).map_err(|e| e.to_string())?;
            menu.append(&sep).map_err(|e| e.to_string())?;
            menu.append(&item_quit).map_err(|e| e.to_string())?;

            let builder = TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_tooltip("Addons Forever - WoW: Forever addon manager")
                .with_icon(icon);
            // left click restores the window on Windows; menu stays on right click
            #[cfg(windows)]
            let builder = builder.with_menu_on_left_click(false);
            let tray = builder.build().map_err(|e| e.to_string())?;

            Ok(TrayCtl {
                _tray: tray,
                id_show: item_show.id().clone(),
                id_check: item_check.id().clone(),
                id_quit: item_quit.id().clone(),
                id_restart: item_restart.id().clone(),
                item_restart: item_restart.clone(),
            })
        }

        /// AF-P3-b spec 6: tray mode announces itself - the tooltip changes
        /// when the app is running in the tray and restores on show.
        pub fn set_tooltip(&self, text: &str) {
            let _ = self._tray.set_tooltip(Some(text));
        }

        /// AF-UI2-C3 (AFUI-20): enable the "Restart to finish update" item
        /// while a completed swap waits (the menu keeps the item live; the
        /// clone shares it)
        pub fn set_restart_enabled(&self, on: bool) {
            let _ = self.item_restart.set_enabled(on);
        }

        pub fn pump(&self) -> TrayAction {
            let mut action = TrayAction::None;
            while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
                if matches!(
                    ev,
                    TrayIconEvent::Click {
                        button: tray_icon::MouseButton::Left,
                        button_state: tray_icon::MouseButtonState::Up,
                        ..
                    }
                ) {
                    action = TrayAction::Show;
                }
            }
            while let Ok(ev) = MenuEvent::receiver().try_recv() {
                if ev.id() == &self.id_show {
                    action = TrayAction::Show;
                } else if ev.id() == &self.id_restart {
                    action = TrayAction::Restart;
                } else if ev.id() == &self.id_check {
                    action = TrayAction::Check;
                } else if ev.id() == &self.id_quit {
                    action = TrayAction::Quit;
                }
            }
            action
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod imp {
    pub struct TrayCtl;
    impl TrayCtl {
        pub fn setup(_app_version: &str) -> Result<Self, String> {
            Err("system tray is supported on Windows/macOS builds".into())
        }
        pub fn set_tooltip(&self, _text: &str) {}
        pub fn set_restart_enabled(&self, _on: bool) {}
        pub fn pump(&self) -> super::TrayAction {
            super::TrayAction::None
        }
    }
}

pub use imp::TrayCtl;
