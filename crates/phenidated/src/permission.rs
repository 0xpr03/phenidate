//! System audio access ("System Audio Recording Only" in Privacy & Security). There
//! is no public API for it; the private TCC calls are the ones AudioCap
//! (github.com/insidegui/AudioCap) uses. A process tap without access delivers
//! silence instead of an error, so the daemon checks explicitly.

use std::ffi::c_void;
use std::sync::Mutex;

use anyhow::{Context, Result};
use block2::{Block, RcBlock};
use libloading::Library;
use objc2::runtime::Bool;
use objc2_core_foundation::CFString;
use phenidate_protocol::AudioAccess;

const TCC: &str = "/System/Library/PrivateFrameworks/TCC.framework/Versions/A/TCC";
const SERVICE: &str = "kTCCServiceAudioCapture";

type Preflight = unsafe extern "C" fn(*const CFString, *const c_void) -> i32;
type Request = unsafe extern "C" fn(*const CFString, *const c_void, *const Block<dyn Fn(Bool)>);

fn library() -> Result<Library> {
    // SAFETY: loading an Apple system framework has no initialisers with preconditions.
    unsafe { Library::new(TCC) }.context("load TCC.framework")
}

pub fn status() -> AudioAccess {
    let check = || -> Result<i32> {
        let lib = library()?;
        let service = CFString::from_str(SERVICE);
        // SAFETY: symbol type matches TCCAccessPreflight(CFStringRef, CFDictionaryRef).
        unsafe {
            let preflight: libloading::Symbol<Preflight> = lib.get(b"TCCAccessPreflight\0")?;
            Ok(preflight(&*service, std::ptr::null()))
        }
    };
    match check() {
        Ok(0) => AudioAccess::Granted,
        Ok(1) => AudioAccess::Denied,
        Ok(_) => AudioAccess::Unknown,
        Err(e) => {
            log::warn!("cannot check audio access: {e:#}");
            AudioAccess::Unknown
        }
    }
}

/// Shows the system prompt if access was never decided; calls `done` with the result.
pub fn request(done: impl FnOnce(bool) + Send + 'static) -> Result<()> {
    let lib = library()?;
    let service = CFString::from_str(SERVICE);
    let done = Mutex::new(Some(done));
    let block = RcBlock::new(move |granted: Bool| {
        if let Some(done) = done.lock().ok().and_then(|mut d| d.take()) {
            done(granted.as_bool());
        }
    });
    // SAFETY: symbol type matches TCCAccessRequest(CFStringRef, CFDictionaryRef,
    // void (^)(Boolean)); TCC copies the block before returning.
    unsafe {
        let request: libloading::Symbol<Request> = lib.get(b"TCCAccessRequest\0")?;
        request(&*service, std::ptr::null(), &*block);
    }
    Ok(())
}

/// Opens the "Screen & System Audio Recording" pane. After a denial macOS never
/// prompts again, and `tccutil reset` only accepts app bundle ids, so the switch
/// there is the only way back.
pub fn open_system_settings() -> Result<()> {
    std::process::Command::new("/usr/bin/open")
        .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_AudioCapture")
        .status()
        .context("open System Settings")?;
    Ok(())
}
