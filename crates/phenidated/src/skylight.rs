//! Windows above the lock screen via a private SkyLight space, as in
//! SkyLightWindow (github.com/Lakr233/SkyLightWindow). Public window levels can't
//! draw over the lock screen. Symbols are resolved at runtime so a macOS update that
//! drops one disables the feature instead of breaking the binary.

use std::ffi::c_void;
use std::ptr::null;

use anyhow::{Context, Result, bail};
use libloading::Library;
use objc2::rc::Retained;
use objc2_foundation::{NSArray, NSNumber};

const SKYLIGHT: &str = "/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight";
/// "Notification center at screen lock": above the lock screen wallpaper (300) and
/// below boot progress (500).
const LOCK_SCREEN_LEVEL: i32 = 400;
/// Mode argument used by every known caller; meaning undocumented.
const ADD_WINDOWS_MODE: i32 = 7;

type MainConnectionId = unsafe extern "C" fn() -> i32;
type SpaceCreate = unsafe extern "C" fn(i32, i32, *const c_void) -> u64;
type SpaceSetAbsoluteLevel = unsafe extern "C" fn(i32, u64, i32) -> i32;
type ShowSpaces = unsafe extern "C" fn(i32, *const c_void) -> i32;
type SpaceAddWindows = unsafe extern "C" fn(i32, u64, *const c_void, i32) -> i32;
type RemoveWindowsFromSpaces = unsafe extern "C" fn(i32, *const c_void, *const c_void) -> i32;
type SpaceDestroy = unsafe extern "C" fn(i32, u64) -> i32;

pub struct LockSpace {
    cid: i32,
    sid: u64,
    add: SpaceAddWindows,
    remove: RemoveWindowsFromSpaces,
    destroy: SpaceDestroy,
    _lib: Library,
}

fn cf<T: objc2::Message>(array: &Retained<NSArray<T>>) -> *const c_void {
    // NSArray is toll-free bridged to CFArray.
    Retained::as_ptr(array).cast()
}

impl LockSpace {
    pub fn new() -> Result<Self> {
        // SAFETY: SkyLight is an Apple system framework; the symbol types follow the
        // signatures used by existing callers (pcbu-desktop's SkyLightSpace.h).
        unsafe {
            let lib = Library::new(SKYLIGHT).context("load SkyLight")?;
            let main: MainConnectionId = *lib.get(b"SLSMainConnectionID\0")?;
            let create: SpaceCreate = *lib.get(b"SLSSpaceCreate\0")?;
            let set_level: SpaceSetAbsoluteLevel = *lib.get(b"SLSSpaceSetAbsoluteLevel\0")?;
            let show: ShowSpaces = *lib.get(b"SLSShowSpaces\0")?;
            let add: SpaceAddWindows = *lib.get(b"SLSSpaceAddWindowsAndRemoveFromSpaces\0")?;
            let remove: RemoveWindowsFromSpaces = *lib.get(b"SLSRemoveWindowsFromSpaces\0")?;
            let destroy: SpaceDestroy = *lib.get(b"SLSSpaceDestroy\0")?;

            let cid = main();
            let sid = create(cid, 1, null());
            if sid == 0 {
                bail!("SLSSpaceCreate failed");
            }
            // These return non-zero garbage on macOS 27 even on success; log only.
            let level = set_level(cid, sid, LOCK_SCREEN_LEVEL);
            let spaces = NSArray::from_retained_slice(&[NSNumber::new_u64(sid)]);
            let shown = show(cid, cf(&spaces));
            log::debug!("lock space {sid}: set level -> {level}, show -> {shown}");
            Ok(Self {
                cid,
                sid,
                add,
                remove,
                destroy,
                _lib: lib,
            })
        }
    }

    pub fn add_window(&self, window_number: isize) {
        let windows = NSArray::from_retained_slice(&[NSNumber::new_isize(window_number)]);
        // SAFETY: valid connection, space and CFArray of window numbers.
        let r = unsafe { (self.add)(self.cid, self.sid, cf(&windows), ADD_WINDOWS_MODE) };
        log::debug!("add window {window_number} to lock space -> {r}");
    }

    pub fn remove_window(&self, window_number: isize) {
        let windows = NSArray::from_retained_slice(&[NSNumber::new_isize(window_number)]);
        let spaces = NSArray::from_retained_slice(&[NSNumber::new_u64(self.sid)]);
        // SAFETY: valid connection and CFArrays of window numbers and space ids.
        let r = unsafe { (self.remove)(self.cid, cf(&windows), cf(&spaces)) };
        log::debug!("remove window {window_number} from lock space -> {r}");
    }
}

impl Drop for LockSpace {
    fn drop(&mut self) {
        // SAFETY: the space was created on this connection and is not used afterwards.
        unsafe {
            (self.destroy)(self.cid, self.sid);
        }
    }
}

/// Polls: there is no public lock notification API.
pub fn spawn_lock_watcher(on_change: impl Fn(bool) + Send + 'static) -> Result<()> {
    use objc2_core_foundation::CFDictionary;
    use objc2_core_graphics::CGSessionCopyCurrentDictionary;
    use objc2_foundation::{NSDictionary, NSString};

    std::thread::Builder::new()
        .name("lock-watch".into())
        .spawn(move || {
            let key = NSString::from_str("CGSSessionScreenIsLocked");
            let mut last = false;
            loop {
                let locked = CGSessionCopyCurrentDictionary().is_some_and(|dict| {
                    // SAFETY: CFDictionary is toll-free bridged to NSDictionary.
                    let dict: &NSDictionary<NSString, objc2::runtime::AnyObject> =
                        unsafe { &*(&*dict as *const CFDictionary).cast() };
                    dict.objectForKey(&key)
                        .and_then(|v| v.downcast::<NSNumber>().ok())
                        .is_some_and(|n| n.boolValue())
                });
                if locked != last {
                    last = locked;
                    on_change(locked);
                }
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
        })?;
    Ok(())
}
