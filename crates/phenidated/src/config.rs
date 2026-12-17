use std::path::PathBuf;

use anyhow::{Context, Result};
use phenidate_protocol::Settings;

pub fn path() -> Result<PathBuf> {
    let base = match std::env::var_os("XDG_CONFIG_HOME") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => PathBuf::from(std::env::var_os("HOME").context("HOME not set")?).join(".config"),
    };
    Ok(base.join("phenidate").join("config.toml"))
}

pub fn load() -> Result<Settings> {
    let path = path()?;
    match std::fs::read_to_string(&path) {
        Ok(text) => toml::from_str(&text).with_context(|| format!("parse {}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(e) => Err(e).with_context(|| format!("read {}", path.display())),
    }
}

pub fn save(settings: &Settings) -> Result<PathBuf> {
    let path = path()?;
    std::fs::create_dir_all(path.parent().expect("config path has a parent"))?;
    std::fs::write(&path, toml::to_string_pretty(settings)?)
        .with_context(|| format!("write {}", path.display()))?;
    Ok(path)
}
