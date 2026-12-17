use objc2::MainThreadMarker;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSScreen, NSWorkspace};
use objc2_core_foundation::{CFArray, CGPoint};
use objc2_core_graphics::{
    CGDirectDisplayID, CGDisplayBounds, CGDisplayIsBuiltin, CGDisplayModelNumber,
    CGDisplaySerialNumber, CGDisplayVendorNumber, CGGetActiveDisplayList, CGGetDisplaysWithPoint,
    CGMainDisplayID, CGWindowListCopyWindowInfo, CGWindowListOption,
};
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString};

#[derive(Debug, Clone)]
pub struct Display {
    pub id: CGDirectDisplayID,
    /// Survives reboots and replugging, unlike `id`, and tells identical monitor
    /// models apart through the EDID serial.
    pub stable_id: String,
    pub name: String,
    pub builtin: bool,
}

pub fn list(mtm: MainThreadMarker) -> Vec<Display> {
    let key = NSString::from_str("NSScreenNumber");
    NSScreen::screens(mtm)
        .iter()
        .filter_map(|screen| {
            let number = screen.deviceDescription().objectForKey(&key)?;
            let id = number.downcast::<NSNumber>().ok()?.unsignedIntValue();
            Some(Display {
                id,
                stable_id: format!(
                    "{:04x}:{:04x}:{:08x}",
                    CGDisplayVendorNumber(id),
                    CGDisplayModelNumber(id),
                    CGDisplaySerialNumber(id)
                ),
                name: screen.localizedName().to_string(),
                builtin: CGDisplayIsBuiltin(id),
            })
        })
        .collect()
}

fn number(dict: &NSDictionary<NSString, AnyObject>, key: &str) -> Option<f64> {
    let value = dict.objectForKey(&NSString::from_str(key))?;
    Some(value.downcast::<NSNumber>().ok()?.doubleValue())
}

/// The display of the frontmost app's top window (skipping our own). Uses bounds only;
/// titles would need Screen Recording permission.
pub fn focused() -> Option<CGDirectDisplayID> {
    let own_pid = std::process::id() as f64;
    let front_pid = NSWorkspace::sharedWorkspace()
        .frontmostApplication()
        .map(|app| app.processIdentifier() as f64)
        .filter(|&pid| pid != own_pid);
    let windows = CGWindowListCopyWindowInfo(
        CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements,
        0,
    )?;
    // SAFETY: CFArray of CFDictionary is toll-free bridged to NSArray of NSDictionary.
    let windows: &NSArray<NSDictionary<NSString, AnyObject>> =
        unsafe { &*(&*windows as *const CFArray).cast() };
    let normal = |w: &NSDictionary<NSString, AnyObject>| {
        number(w, "kCGWindowLayer") == Some(0.0) && number(w, "kCGWindowOwnerPID") != Some(own_pid)
    };
    let top = match front_pid {
        Some(pid) => windows
            .iter()
            .find(|w| normal(w) && number(w, "kCGWindowOwnerPID") == Some(pid)),
        None => None,
    }
    .or_else(|| windows.iter().find(|w| normal(w)))?;
    let bounds = top
        .objectForKey(&NSString::from_str("kCGWindowBounds"))?
        .downcast::<NSDictionary>()
        .ok()?;
    // SAFETY: kCGWindowBounds is a dictionary of NSString -> NSNumber.
    let bounds: &NSDictionary<NSString, AnyObject> = unsafe { bounds.cast_unchecked() };
    let center = CGPoint::new(
        number(bounds, "X")? + number(bounds, "Width")? / 2.0,
        number(bounds, "Y")? + number(bounds, "Height")? / 2.0,
    );
    let mut id: CGDirectDisplayID = 0;
    let mut count = 0u32;
    // SAFETY: out-pointers are valid for one display.
    let err = unsafe { CGGetDisplaysWithPoint(center, 1, &mut id, &mut count) };
    (err.0 == 0 && count == 1).then_some(id)
}

/// Resolves a `display` setting to the displays to render on.
pub fn select(setting: &str, displays: &[Display]) -> Vec<CGDirectDisplayID> {
    let setting = setting.trim();
    match setting.to_ascii_lowercase().as_str() {
        "all" | "" => displays.iter().map(|d| d.id).collect(),
        "builtin" => displays
            .iter()
            .filter(|d| d.builtin)
            .map(|d| d.id)
            .collect(),
        "focused" => focused().into_iter().collect(),
        lower => {
            if let Some(d) = displays.iter().find(|d| d.stable_id == lower) {
                return vec![d.id];
            }
            displays
                .iter()
                .filter(|d| d.name.to_ascii_lowercase().contains(lower))
                .map(|d| d.id)
                .take(1)
                .collect()
        }
    }
}

/// Main display, else any. The saved setting stays, so we move back when it returns.
pub fn fallback(displays: &[Display], main: CGDirectDisplayID) -> Vec<CGDirectDisplayID> {
    displays
        .iter()
        .find(|d| d.id == main)
        .or(displays.first())
        .map(|d| vec![d.id])
        .unwrap_or_default()
}

pub fn main_display() -> CGDirectDisplayID {
    CGMainDisplayID()
}

/// Active displays and their bounds; changes on plug, lid close or rearrangement.
pub fn layout() -> Vec<(CGDirectDisplayID, [i64; 4])> {
    let mut ids = [0 as CGDirectDisplayID; 32];
    let mut count = 0u32;
    // SAFETY: the buffer holds 32 ids and count is a valid out-pointer.
    let err = unsafe { CGGetActiveDisplayList(32, ids.as_mut_ptr(), &mut count) };
    if err.0 != 0 {
        return Vec::new();
    }
    ids[..count as usize]
        .iter()
        .map(|&id| {
            let b = CGDisplayBounds(id);
            let r = [b.origin.x, b.origin.y, b.size.width, b.size.height].map(|v| v as i64);
            (id, r)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn display(id: u32, stable: &str, name: &str, builtin: bool) -> Display {
        Display {
            id,
            stable_id: stable.into(),
            name: name.into(),
            builtin,
        }
    }

    fn setup() -> Vec<Display> {
        vec![
            display(1, "0610:a05e:fd626d62", "Built-in Retina Display", true),
            display(3, "10ac:437f:3637334c", "DELL P3225QE (2)", false),
            display(5, "10ac:437f:3638394c", "DELL P3225QE (1)", false),
        ]
    }

    #[test]
    fn selects_by_keyword_id_and_name() {
        let d = setup();
        assert_eq!(select("all", &d), vec![1, 3, 5]);
        assert_eq!(select("builtin", &d), vec![1]);
        assert_eq!(select("10ac:437f:3638394c", &d), vec![5]);
        assert_eq!(select("dell", &d), vec![3]);
    }

    #[test]
    fn unplugged_display_falls_back_to_main() {
        let d = setup();
        assert!(select("10ac:437f:00000000", &d).is_empty());
        assert_eq!(fallback(&d, 3), vec![3]);
        assert_eq!(fallback(&d, 99), vec![1]);
        assert!(fallback(&[], 1).is_empty());
    }

    #[test]
    fn lid_closed_keeps_external_selection() {
        let d: Vec<Display> = setup().into_iter().filter(|d| !d.builtin).collect();
        assert_eq!(select("10ac:437f:3637334c", &d), vec![3]);
        assert!(select("builtin", &d).is_empty());
        assert_eq!(fallback(&d, 3), vec![3]);
    }
}
