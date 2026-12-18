//! Carrick's icon next to the clock, while the window is open: clicking it,
//! or "Show Carrick" in its menu, brings the window back; "Quit Carrick"
//! pauses what runs and closes. With it, the window can hide while
//! transfers carry on instead of sitting in the taskbar.
//!
//! On Windows the icon is `tray-icon`'s, made on the thread of the window's
//! event loop. On Linux it is a StatusNotifierItem over D-Bus (`ksni`), with
//! no GTK: KDE shows it, and GNOME with the AppIndicator extension Ubuntu
//! brings. Where nobody shows it, `start` gives none and the window keeps
//! minimizing to the taskbar.

use std::sync::mpsc::{Receiver, Sender, channel};

use eframe::egui;

/// What was asked through the icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asked {
    Show,
    Quit,
}

pub struct Tray {
    asked: Receiver<Asked>,
    shown_tip: String,
    #[cfg(windows)]
    icon: tray_icon::TrayIcon,
    #[cfg(all(unix, not(target_os = "macos")))]
    handle: ksni::blocking::Handle<Linux>,
}

/// The icon's text when the pointer rests on it.
pub fn tip(running: usize) -> String {
    match running {
        0 => "Carrick".to_string(),
        n => carrick_gui::i18n::tn(n as u64, "Carrick: 1 transfer running", "Carrick: {0} transfers running", &[]),
    }
}

impl Tray {
    /// What was asked through the icon since the last frame.
    pub fn asked(&self) -> Vec<Asked> {
        self.asked.try_iter().collect()
    }

    /// Says on the icon how many transfers run.
    pub fn set_running(&mut self, running: usize) {
        let tip = tip(running);
        if tip == self.shown_tip {
            return;
        }
        #[cfg(windows)]
        let _ = self.icon.set_tooltip(Some(&tip));
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let shown = tip.clone();
            self.handle.update(move |t: &mut Linux| t.tip = shown);
        }
        self.shown_tip = tip;
    }
}

/// Wakes the window and passes on what was asked.
fn ask(tx: &Sender<Asked>, ctx: &egui::Context, what: Asked) {
    let _ = tx.send(what);
    ctx.request_repaint();
}

/// Puts the icon next to the clock; None, and why, if the system takes none.
#[cfg(windows)]
pub fn start(ctx: &egui::Context, rgba: Vec<u8>, size: u32) -> Result<Tray, String> {
    use tray_icon::{
        MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent,
        menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem},
    };
    let icon = tray_icon::Icon::from_rgba(rgba, size, size).map_err(|e| e.to_string())?;
    let show = MenuItem::new(carrick_gui::i18n::t("Show Carrick"), true, None);
    let quit = MenuItem::new(carrick_gui::i18n::t("Quit Carrick"), true, None);
    let menu = Menu::new();
    menu.append_items(&[&show, &PredefinedMenuItem::separator(), &quit]).map_err(|e| e.to_string())?;
    let (tx, asked) = channel();
    {
        let (tx, ctx) = (tx.clone(), ctx.clone());
        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                ask(&tx, &ctx, Asked::Show);
            }
        }));
    }
    {
        let (show, quit, ctx) = (show.id().clone(), quit.id().clone(), ctx.clone());
        MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |event: MenuEvent| {
            if event.id == show {
                ask(&tx, &ctx, Asked::Show);
            } else if event.id == quit {
                ask(&tx, &ctx, Asked::Quit);
            }
        })));
    }
    let shown_tip = tip(0);
    let icon = TrayIconBuilder::new()
        .with_icon(icon)
        .with_tooltip(&shown_tip)
        .with_menu(Box::new(menu))
        // A left click brings the window back; the menu is on the right one.
        .with_menu_on_left_click(false)
        .build()
        .map_err(|e| e.to_string())?;
    Ok(Tray { asked, shown_tip, icon })
}

/// The icon as a StatusNotifierItem, for the panel of a Linux desktop.
#[cfg(all(unix, not(target_os = "macos")))]
pub struct Linux {
    tx: Sender<Asked>,
    ctx: egui::Context,
    /// ARGB, as the specification wants it.
    argb: Vec<u8>,
    size: i32,
    tip: String,
}

#[cfg(all(unix, not(target_os = "macos")))]
impl ksni::Tray for Linux {
    fn id(&self) -> String {
        "carrick".into()
    }
    fn title(&self) -> String {
        "Carrick".into()
    }
    fn icon_name(&self) -> String {
        // The .deb installs it; the pixmap is there for when it is missing.
        "carrick".into()
    }
    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        vec![ksni::Icon { width: self.size, height: self.size, data: self.argb.clone() }]
    }
    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip { title: self.tip.clone(), ..Default::default() }
    }
    fn activate(&mut self, _x: i32, _y: i32) {
        ask(&self.tx, &self.ctx, Asked::Show);
    }
    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::StandardItem;
        vec![
            StandardItem {
                label: carrick_gui::i18n::t("Show Carrick").into(),
                activate: Box::new(|t: &mut Self| ask(&t.tx, &t.ctx, Asked::Show)),
                ..Default::default()
            }
            .into(),
            ksni::MenuItem::Separator,
            StandardItem {
                label: carrick_gui::i18n::t("Quit Carrick").into(),
                activate: Box::new(|t: &mut Self| ask(&t.tx, &t.ctx, Asked::Quit)),
                ..Default::default()
            }
            .into(),
        ]
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
pub fn start(ctx: &egui::Context, rgba: Vec<u8>, size: u32) -> Result<Tray, String> {
    use ksni::blocking::TrayMethods;
    let argb = rgba.chunks_exact(4).flat_map(|p| [p[3], p[0], p[1], p[2]]).collect();
    let (tx, asked) = channel();
    let shown_tip = tip(0);
    let tray = Linux { tx, ctx: ctx.clone(), argb, size: size as i32, tip: shown_tip.clone() };
    // Fails when no panel shows such icons: then the window minimizes instead.
    let handle = tray.spawn().map_err(|e| e.to_string())?;
    Ok(Tray { asked, shown_tip, handle })
}

#[cfg(target_os = "macos")]
pub fn start(_ctx: &egui::Context, _rgba: Vec<u8>, _size: u32) -> Result<Tray, String> {
    Err("no icon next to the clock on macOS yet".into())
}

#[cfg(test)]
mod tests {
    use super::tip;

    #[test]
    fn the_icon_says_how_many_transfers_run() {
        assert_eq!(tip(0), "Carrick");
        assert_eq!(tip(1), "Carrick: 1 transfer running");
        assert_eq!(tip(3), "Carrick: 3 transfers running");
    }
}
