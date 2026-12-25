//! The optional user setting shared by every client, including the desktop extension.
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

const KEY: &str = "backupDir";

pub fn config_path(home: &Path, os: &str) -> PathBuf {
    home.join(if os == "windows" {
        "AppData/Roaming/Incuse/mcp.json"
    } else {
        ".config/incuse/mcp.json"
    })
}
/// The new contents of the setting file. Other keys stay as they are.
pub fn with_backup_dir(old: &str, dir: &Path) -> Result<String> {
    let mut config = if old.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str::<Value>(old)?
    };
    let root = config.as_object_mut().context("expected JSON object")?;
    let dir = dir.to_str().context("backup folder path must be UTF-8")?;
    if root.get(KEY).and_then(Value::as_str) == Some(dir) {
        return Ok(old.into());
    }
    root.insert(KEY.into(), json!(dir));
    Ok(serde_json::to_string_pretty(&config)? + "\n")
}
pub fn backup_dir(config: &Path) -> Result<Option<PathBuf>> {
    let text = match fs::read_to_string(config) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        text => text.context("cannot read incuse/mcp.json")?,
    };
    let config: Value = serde_json::from_str(&text).context("invalid incuse/mcp.json")?;
    match &config[KEY] {
        Value::Null => Ok(None),
        value => {
            let dir = PathBuf::from(value.as_str().context("backupDir must be a string")?);
            ensure!(dir.is_absolute(), "backupDir must be an absolute path");
            Ok(Some(dir))
        }
    }
}
