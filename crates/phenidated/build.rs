//! Embeds an Info.plist into the `phenidated` binary. macOS only asks for system
//! audio access on behalf of executables that carry `NSAudioCaptureUsageDescription`;
//! without it a launchd-started daemon gets silent buffers and never shows a prompt.

use std::path::PathBuf;

fn main() {
    let version = std::env::var("CARGO_PKG_VERSION").expect("set by cargo");
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key>
    <string>phenidate</string>
    <key>CFBundleExecutable</key>
    <string>phenidated</string>
    <key>CFBundleShortVersionString</key>
    <string>{version}</string>
    <key>CFBundleVersion</key>
    <string>{version}</string>
    <key>NSAudioCaptureUsageDescription</key>
    <string>phenidate analyses the audio your Mac plays to drive the visualizer. Nothing is recorded or sent anywhere.</string>
</dict>
</plist>
"#
    );
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("set by cargo")).join("Info.plist");
    std::fs::write(&out, plist).expect("write Info.plist");
    println!(
        "cargo:rustc-link-arg-bin=phenidated=-Wl,-sectcreate,__TEXT,__info_plist,{}",
        out.display()
    );
    println!("cargo:rerun-if-changed=build.rs");
}
