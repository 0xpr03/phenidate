use anyhow::{Context, Result, bail};
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSView, NSWindow, NSWindowCollectionBehavior,
};
use objc2_core_graphics::{CGWindowLevelForKey, CGWindowLevelKey};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

fn ns_window(window: &Window) -> Result<Retained<NSWindow>> {
    let RawWindowHandle::AppKit(handle) = window.window_handle()?.as_raw() else {
        bail!("not an AppKit window");
    };
    // SAFETY: winit guarantees ns_view is a valid NSView for the window's lifetime,
    // and we are on the main thread inside the event loop.
    let view: &NSView = unsafe { handle.ns_view.cast().as_ref() };
    view.window().context("view has no window")
}

/// Shows or hides a desktop-level window without activating the app; winit's
/// `set_visible` makes the window key and would steal focus from the user's app.
pub fn set_shown(window: &Window, shown: bool) -> Result<()> {
    let ns_window = ns_window(window)?;
    if shown {
        ns_window.orderBack(None);
    } else {
        ns_window.orderOut(None);
    }
    Ok(())
}

/// Turns a winit window into a wallpaper: below desktop icons, on every Space,
/// click-through, and covering the whole screen including the menu bar area.
pub fn window_number(window: &Window) -> Result<isize> {
    Ok(ns_window(window)?.windowNumber())
}

/// Brings a window forward without activating the app.
pub fn order_front(window: &Window) -> Result<()> {
    ns_window(window)?.orderFrontRegardless();
    Ok(())
}

/// Configures a window for the lock-screen space: allowed to show without a logged-in
/// session, click-through, never key, on every Space.
pub fn prepare_lock_window(window: &Window) -> Result<()> {
    let ns_window = ns_window(window)?;
    ns_window.setCanBecomeVisibleWithoutLogin(true);
    ns_window.setIgnoresMouseEvents(true);
    ns_window.setHasShadow(false);
    ns_window.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::IgnoresCycle,
    );
    ns_window.setLevel(i32::MAX as isize - 2);
    if let Some(screen) = ns_window.screen() {
        ns_window.setFrame_display(screen.frame(), false);
    }
    ns_window.orderOut(None);
    Ok(())
}

/// A window should be reachable with Cmd-Tab and the Dock; a desktop background not.
pub fn set_dock_icon(shown: bool) -> Result<()> {
    let mtm = MainThreadMarker::new().context("main thread")?;
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(if shown {
        NSApplicationActivationPolicy::Regular
    } else {
        NSApplicationActivationPolicy::Accessory
    });
    if shown {
        app.activate();
    }
    Ok(())
}

pub fn pin_to_desktop(window: &Window) -> Result<()> {
    let ns_window = ns_window(window)?;
    let level = CGWindowLevelForKey(CGWindowLevelKey::DesktopWindowLevelKey);
    ns_window.setLevel(level as isize);
    ns_window.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::IgnoresCycle,
    );
    ns_window.setIgnoresMouseEvents(true);
    ns_window.setHasShadow(false);
    if let Some(screen) = ns_window.screen() {
        ns_window.setFrame_display(screen.frame(), true);
    }
    Ok(())
}
