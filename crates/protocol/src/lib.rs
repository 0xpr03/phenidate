//! Messages between `phenidated` and its clients (the settings app), sent as
//! newline-delimited JSON over a Unix socket.

use std::io::{self, BufRead, Write};
use std::path::PathBuf;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// "all", "focused", "builtin", a stable display id, or part of a display name.
    pub display: String,
    /// "system", "firefox", or an app bundle id prefix.
    pub source: String,
    /// Rendering on/off without quitting the daemon.
    pub enabled: bool,
    /// Overall brightness 0.05..=1.0 for dimming the background.
    pub brightness: f32,
    /// Delay applied to the visuals so they line up with delayed audio output
    /// (e.g. Bluetooth headphones).
    pub latency_ms: f32,
    pub panels: Panels,
    /// Also render while the Mac is locked (uses private SkyLight APIs; visible to
    /// anyone at the machine).
    pub lock_screen: bool,
    /// Frame rate cap; the dashboard does not need the 120 Hz some displays run at.
    pub max_fps: u32,
    /// A normal window instead of the desktop background.
    pub windowed: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            display: "all".into(),
            source: "system".into(),
            enabled: true,
            brightness: 1.0,
            latency_ms: 0.0,
            panels: Panels::default(),
            lock_screen: false,
            max_fps: 60,
            windowed: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Panels {
    pub spectrum: bool,
    pub instruments: bool,
    pub timeline: bool,
    pub trends: bool,
}

impl Default for Panels {
    fn default() -> Self {
        Self {
            spectrum: true,
            instruments: true,
            timeline: true,
            trends: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DisplayInfo {
    pub stable_id: String,
    pub name: String,
    pub builtin: bool,
    pub focused: bool,
}

/// Whether the daemon may capture system audio. Without access the tap delivers silence.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioAccess {
    Granted,
    Denied,
    /// Never asked, or the check itself failed.
    #[default]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InstrumentTelemetry {
    pub label: String,
    pub level: f32,
    pub peak: f32,
    pub onset: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Telemetry {
    pub time: f64,
    pub bpm: f32,
    pub confidence: f32,
    pub beat_phase: f32,
    pub bar_phase: f32,
    pub key: Option<String>,
    pub lufs_momentary: f32,
    pub lufs_short: f32,
    pub instruments: Vec<InstrumentTelemetry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    /// Ask for the current settings and display list.
    GetState,
    /// Replace the settings; the daemon applies and persists them.
    Update { settings: Settings },
    /// Start receiving telemetry at roughly 30 Hz.
    Subscribe,
    /// Show the lock-screen view for a few seconds without locking.
    PreviewLockScreen,
    /// Start the daemon at login (a per-user LaunchAgent) or stop doing so.
    SetLaunchAtLogin { enabled: bool },
    /// Ask for system audio access again, resetting an earlier denial.
    RequestAudioAccess,
    /// Open the Privacy & Security pane that lists system audio access.
    OpenAudioSettings,
    /// Shut the daemon down.
    Quit,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    State {
        settings: Settings,
        displays: Vec<DisplayInfo>,
        #[serde(default)]
        launch_at_login: bool,
        #[serde(default)]
        audio_access: AudioAccess,
    },
    Telemetry(Telemetry),
    Error {
        message: String,
    },
}

/// Lives under the user's Library rather than `$TMPDIR`, which `nix develop` and other
/// shells rewrite; daemon and clients started from different environments must agree.
pub fn socket_path() -> PathBuf {
    let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("/tmp"), PathBuf::from);
    home.join("Library/Caches/phenidate/phenidated.sock")
}

pub fn write_msg<T: Serialize>(w: &mut impl Write, msg: &T) -> io::Result<()> {
    let mut line = serde_json::to_vec(msg)?;
    line.push(b'\n');
    w.write_all(&line)?;
    w.flush()
}

/// Returns `Ok(None)` on a clean end of stream.
pub fn read_msg<T: DeserializeOwned>(r: &mut impl BufRead) -> io::Result<Option<T>> {
    let mut line = String::new();
    if r.read_line(&mut line)? == 0 {
        return Ok(None);
    }
    serde_json::from_str(&line)
        .map(Some)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let mut buf = Vec::new();
        let req = Request::Update {
            settings: Settings {
                brightness: 0.4,
                ..Settings::default()
            },
        };
        write_msg(&mut buf, &req).unwrap();
        write_msg(&mut buf, &Request::Subscribe).unwrap();
        let mut r = io::Cursor::new(buf);
        assert_eq!(read_msg::<Request>(&mut r).unwrap(), Some(req));
        assert_eq!(
            read_msg::<Request>(&mut r).unwrap(),
            Some(Request::Subscribe)
        );
        assert_eq!(read_msg::<Request>(&mut r).unwrap(), None);
    }

    #[test]
    fn partial_settings_use_defaults() {
        let s: Settings = serde_json::from_str(r#"{"display":"focused"}"#).unwrap();
        assert_eq!(s.display, "focused");
        assert!(s.enabled);
        assert_eq!(s.panels, Panels::default());
    }
}
