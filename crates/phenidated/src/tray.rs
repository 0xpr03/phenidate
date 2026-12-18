use std::collections::HashMap;

use anyhow::Result;
use phenidate_protocol::{AudioAccess, DisplayInfo, Settings};
use tray_icon::menu::{
    CheckMenuItem, IsMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu,
};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};
use winit::event_loop::EventLoopProxy;

use crate::server::UserEvent;

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    ToggleEnabled,
    Here,
    Display(String),
    Brightness(f32),
    Source(String),
    Panel(PanelKind),
    LockScreen,
    PreviewLockScreen,
    Windowed,
    AudioAccess,
    OpenSettings,
    LaunchAtLogin(bool),
    Quit,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PanelKind {
    Spectrum,
    Instruments,
    Timeline,
    Trends,
}

pub struct Tray {
    icon: TrayIcon,
    actions: HashMap<MenuId, Action>,
    title: String,
}

/// Equaliser glyph drawn at 2x for a 22 pt menu bar; used as a template image so macOS
/// tints it for light and dark menu bars.
fn icon() -> Result<Icon> {
    const SIZE: usize = 44;
    let mut rgba = vec![0u8; SIZE * SIZE * 4];
    let bars = [0.45f32, 0.8, 0.6, 1.0, 0.35];
    let bar_w = 5.0;
    let gap = 3.0;
    let total = bars.len() as f32 * bar_w + (bars.len() - 1) as f32 * gap;
    let x0 = (SIZE as f32 - total) / 2.0;
    let (bottom, max_h) = (38.0f32, 32.0f32);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let mut alpha = 0.0f32;
            for (i, h) in bars.iter().enumerate() {
                let left = x0 + i as f32 * (bar_w + gap);
                let top = bottom - h * max_h;
                // Rounded bar as a capsule distance field, antialiased over one pixel.
                let cx = left + bar_w / 2.0;
                let r = bar_w / 2.0;
                let cy = py.clamp(top + r, bottom - r);
                let d = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() - r;
                alpha = alpha.max((0.5 - d).clamp(0.0, 1.0));
            }
            rgba[(y * SIZE + x) * 4 + 3] = (alpha * 255.0) as u8;
        }
    }
    Ok(Icon::from_rgba(rgba, SIZE as u32, SIZE as u32)?)
}

struct Builder {
    actions: HashMap<MenuId, Action>,
}

impl Builder {
    fn item(&mut self, text: &str, action: Action) -> MenuItem {
        let item = MenuItem::new(text, true, None);
        self.actions.insert(item.id().clone(), action);
        item
    }

    fn check(&mut self, text: &str, checked: bool, action: Action) -> CheckMenuItem {
        let item = CheckMenuItem::new(text, true, checked, None);
        self.actions.insert(item.id().clone(), action);
        item
    }

    fn submenu(&mut self, text: &str, items: &[&dyn IsMenuItem]) -> Result<Submenu> {
        Ok(Submenu::with_items(text, true, items)?)
    }
}

fn build_menu(
    settings: &Settings,
    displays: &[DisplayInfo],
    login: bool,
    audio: AudioAccess,
) -> Result<(Menu, HashMap<MenuId, Action>)> {
    let mut b = Builder {
        actions: HashMap::new(),
    };
    let menu = Menu::new();

    match audio {
        AudioAccess::Granted => {}
        AudioAccess::Denied => {
            menu.append(&b.item(
                "No audio access: open System Settings…",
                Action::AudioAccess,
            ))?;
            menu.append(&PredefinedMenuItem::separator())?;
        }
        AudioAccess::Unknown => {
            menu.append(&b.item("Allow audio access…", Action::AudioAccess))?;
            menu.append(&PredefinedMenuItem::separator())?;
        }
    }

    menu.append(&b.check("Show visualizer", settings.enabled, Action::ToggleEnabled))?;
    menu.append(&b.item("Move to the screen I'm using", Action::Here))?;
    menu.append(&b.check("Show in a window", settings.windowed, Action::Windowed))?;

    let mut display_items = vec![
        b.check(
            "All displays",
            settings.display == "all",
            Action::Display("all".into()),
        ),
        b.check(
            "Built-in display",
            settings.display == "builtin",
            Action::Display("builtin".into()),
        ),
    ];
    for d in displays {
        display_items.push(b.check(
            &d.name,
            settings.display == d.stable_id,
            Action::Display(d.stable_id.clone()),
        ));
    }
    let refs: Vec<&dyn IsMenuItem> = display_items.iter().map(|i| i as &dyn IsMenuItem).collect();
    menu.append(&b.submenu("Display", &refs)?)?;

    let brightness: Vec<CheckMenuItem> = [100, 75, 50, 25, 10]
        .into_iter()
        .map(|p| {
            let current = (settings.brightness * 100.0).round() as i32 == p;
            b.check(
                &format!("{p}%"),
                current,
                Action::Brightness(p as f32 / 100.0),
            )
        })
        .collect();
    let refs: Vec<&dyn IsMenuItem> = brightness.iter().map(|i| i as &dyn IsMenuItem).collect();
    menu.append(&b.submenu("Brightness", &refs)?)?;

    let sources = [
        b.check(
            "Everything the Mac plays",
            settings.source == "system",
            Action::Source("system".into()),
        ),
        b.check(
            "Firefox only",
            settings.source == "firefox",
            Action::Source("firefox".into()),
        ),
    ];
    let refs: Vec<&dyn IsMenuItem> = sources.iter().map(|i| i as &dyn IsMenuItem).collect();
    menu.append(&b.submenu("Audio source", &refs)?)?;

    let p = &settings.panels;
    let panels = [
        b.check("Spectrum", p.spectrum, Action::Panel(PanelKind::Spectrum)),
        b.check(
            "Instruments",
            p.instruments,
            Action::Panel(PanelKind::Instruments),
        ),
        b.check("Timeline", p.timeline, Action::Panel(PanelKind::Timeline)),
        b.check("Trends", p.trends, Action::Panel(PanelKind::Trends)),
    ];
    let refs: Vec<&dyn IsMenuItem> = panels.iter().map(|i| i as &dyn IsMenuItem).collect();
    menu.append(&b.submenu("Panels", &refs)?)?;

    menu.append(&b.check(
        "Show on lock screen",
        settings.lock_screen,
        Action::LockScreen,
    ))?;
    menu.append(&b.item("Preview lock screen (5 s)", Action::PreviewLockScreen))?;
    menu.append(&PredefinedMenuItem::separator())?;
    menu.append(&b.item("Settings…", Action::OpenSettings))?;
    menu.append(&b.check("Launch at login", login, Action::LaunchAtLogin(!login)))?;
    menu.append(&PredefinedMenuItem::separator())?;
    menu.append(&b.item("Quit phenidate", Action::Quit))?;
    Ok((menu, b.actions))
}

impl Tray {
    pub fn new(
        proxy: EventLoopProxy<UserEvent>,
        settings: &Settings,
        displays: &[DisplayInfo],
        login: bool,
        audio: AudioAccess,
    ) -> Result<Self> {
        MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |event: MenuEvent| {
            let _ = proxy.send_event(UserEvent::Menu(event.id));
        })));
        let (menu, actions) = build_menu(settings, displays, login, audio)?;
        let icon = TrayIconBuilder::new()
            .with_icon_templated(icon()?)
            .with_tooltip("phenidate")
            .with_menu(Box::new(menu))
            .build()?;
        Ok(Self {
            icon,
            actions,
            title: String::new(),
        })
    }

    pub fn action(&self, id: &MenuId) -> Option<Action> {
        self.actions.get(id).cloned()
    }

    pub fn sync(
        &mut self,
        settings: &Settings,
        displays: &[DisplayInfo],
        login: bool,
        audio: AudioAccess,
    ) {
        match build_menu(settings, displays, login, audio) {
            Ok((menu, actions)) => {
                self.icon.set_menu(Some(Box::new(menu)));
                self.actions = actions;
            }
            Err(e) => log::warn!("rebuilding tray menu failed: {e:#}"),
        }
    }

    /// Text next to the icon, e.g. the current BPM. Only touches AppKit when it changes.
    pub fn set_title(&mut self, title: &str) {
        if self.title != title {
            self.title = title.to_string();
            self.icon
                .set_title(if title.is_empty() { None } else { Some(title) });
        }
    }
}
