//! Launch at login through a per-user LaunchAgent. An app bundle would use
//! SMAppService instead, but that requires a signed bundle; a plist pointing at the
//! current binary works for development builds too.

use std::path::PathBuf;

use anyhow::{Context, Result};

const LABEL: &str = "io.github.0xpr03.phenidate";

fn plist_path() -> Result<PathBuf> {
    let home = std::env::var_os("HOME").context("HOME not set")?;
    Ok(PathBuf::from(home)
        .join("Library/LaunchAgents")
        .join(format!("{LABEL}.plist")))
}

pub fn enabled() -> bool {
    plist_path().is_ok_and(|p| p.exists())
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

pub fn set(enable: bool) -> Result<()> {
    let path = plist_path()?;
    if !enable {
        if path.exists() {
            std::fs::remove_file(&path).with_context(|| format!("remove {}", path.display()))?;
        }
        return Ok(());
    }
    let exe = std::env::current_exe()?.canonicalize()?;
    let home = std::env::var("HOME").context("HOME not set")?;
    let log = format!("{home}/Library/Logs/phenidate.log");
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{exe}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>ProcessType</key>
    <string>Interactive</string>
    <key>StandardOutPath</key>
    <string>{log}</string>
    <key>StandardErrorPath</key>
    <string>{log}</string>
</dict>
</plist>
"#,
        exe = xml_escape(&exe.to_string_lossy()),
        log = xml_escape(&log),
    );
    std::fs::create_dir_all(path.parent().expect("plist path has a parent"))?;
    std::fs::write(&path, plist).with_context(|| format!("write {}", path.display()))?;
    Ok(())
}
