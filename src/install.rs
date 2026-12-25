use anyhow::{Context, Result, bail, ensure};
use incuse_local_mcp::{
    NAME,
    backend::config::{backup_dir, config_path, with_backup_dir},
};
use serde_json::{Value, json};
use similar::TextDiff;
use std::{
    env, fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};
use toml_edit::{Array, DocumentMut, Item, Table, value};

const CLIENTS: [&str; 6] = [
    "claude-desktop",
    "claude-code",
    "codex",
    "antigravity",
    "cursor",
    "vscode",
];
const MARKER: &str = ".incuse-local-mcp-install";
pub fn runtime(home: &Path, isolated: bool) -> Result<PathBuf> {
    if !isolated {
        if let Some(p) = env::var_os("INCUSE_LOCAL_MCP_HOME").filter(|p| !p.is_empty()) {
            return Ok(p.into());
        }
        let exe = env::current_exe()?;
        if let Some(bin) = exe.parent()
            && bin.ends_with("bin")
            && let Some(root) = bin.parent()
            && root
                .join(MARKER)
                .symlink_metadata()
                .is_ok_and(|m| m.is_file())
        {
            return Ok(root.into());
        }
    }
    Ok(home.join(".incuse-local-mcp"))
}

fn location(os: &str, agent: &str) -> Result<PathBuf> {
    let app = match os {
        "windows" => "AppData/Roaming",
        "linux" => ".config",
        "macos" => "Library/Application Support",
        _ => bail!("unknown OS"),
    };
    Ok(match agent {
        "claude-desktop" => Path::new(app).join("Claude/claude_desktop_config.json"),
        "claude-code" => ".claude.json".into(),
        "codex" => ".codex/config.toml".into(),
        "antigravity" => ".gemini/antigravity/mcp_config.json".into(),
        "cursor" => ".cursor/mcp.json".into(),
        "vscode" => Path::new(app).join("Code/User/mcp.json"),
        _ => bail!("unknown client"),
    })
}
fn change(agent: &str, old: &str, bin: &Path, remove: bool) -> Result<String> {
    let cmd = bin.to_str().context("binary path must be UTF-8")?;
    if agent == "codex" {
        let mut doc = old.parse::<DocumentMut>()?;
        if !doc.contains_key("mcp_servers") {
            if remove {
                return Ok(old.into());
            }
            let mut table = Table::new();
            table.set_implicit(true);
            doc["mcp_servers"] = Item::Table(table);
        }
        let servers = doc["mcp_servers"]
            .as_table_like_mut()
            .context("expected mcp_servers table")?;
        if remove {
            servers.remove(NAME);
        } else {
            let mut args = Array::new();
            args.push("mcp");
            let mut table = Table::new();
            table["command"] = value(cmd);
            table["args"] = value(args);
            servers.insert(NAME, Item::Table(table));
        }
        return Ok(doc.to_string());
    }
    let mut v = if old.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str::<Value>(old)?
    };
    let key = if agent == "vscode" {
        "servers"
    } else {
        "mcpServers"
    };
    let root = v.as_object_mut().context("expected JSON object")?;
    if remove && !root.contains_key(key) {
        return Ok(old.into());
    }
    let servers = root
        .entry(key)
        .or_insert(json!({}))
        .as_object_mut()
        .context("invalid servers object")?;
    if remove {
        if servers.remove(NAME).is_none() {
            return Ok(old.into());
        }
    } else {
        let mut entry = json!({"command":cmd,"args":["mcp"]});
        if agent == "vscode" {
            entry["type"] = json!("stdio");
        }
        if servers.get(NAME) == Some(&entry) {
            return Ok(old.into());
        }
        servers.insert(NAME.into(), entry);
    }
    Ok(serde_json::to_string_pretty(&v)? + "\n")
}
pub fn snippet(agent: &str, bin: &Path) -> Result<String> {
    ensure!(CLIENTS.contains(&agent), "unknown client");
    change(agent, "", bin, false)
}
fn read(path: &Path) -> Result<String> {
    match path.symlink_metadata() {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(String::new()),
        Ok(m) if m.is_file() => Ok(fs::read_to_string(path)?),
        Ok(_) => bail!("expected regular file {}", path.display()),
        Err(e) => Err(e.into()),
    }
}
fn replace(path: &Path, old: &str, new: &str) -> Result<()> {
    let parent = path.parent().unwrap();
    fs::create_dir_all(parent)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    if let Ok(meta) = path.metadata() {
        temp.as_file().set_permissions(meta.permissions())?;
    }
    temp.write_all(new.as_bytes())?;
    temp.as_file().sync_all()?;
    ensure!(old == read(path)?, "config changed, retry");
    temp.persist(path)?;
    println!("Updated {}", path.display());
    Ok(())
}
/// Remembers an existing folder for every client, or shows the current choice.
pub fn configure(home: &Path, dir: Option<PathBuf>) -> Result<()> {
    let path = config_path(home, env::consts::OS);
    if let Some(dir) = dir {
        let old = read(&path)?;
        let new = with_backup_dir(&old, &existing(dir)?)
            .with_context(|| format!("could not parse {}", path.display()))?;
        if old != new {
            replace(&path, &old, &new)?;
        }
    }
    match backup_dir(&path)? {
        Some(dir) => println!("Backup folder: {}", dir.display()),
        None => println!("Backup folder: automatic"),
    }
    println!("Run {NAME} doctor to check it.");
    Ok(())
}
fn existing(dir: PathBuf) -> Result<PathBuf> {
    ensure!(dir.is_dir(), "no such folder {}", dir.display());
    Ok(std::path::absolute(dir)?)
}
pub struct Plan<'a> {
    pub home: PathBuf,
    pub root: PathBuf,
    pub agent: &'a str,
    pub os: &'a str,
    pub binary: Option<PathBuf>,
    pub backup_dir: Option<PathBuf>,
    pub apply: bool,
    pub remove: bool,
}
impl Plan<'_> {
    pub fn execute(self) -> Result<()> {
        ensure!(
            CLIENTS.contains(&self.agent) || self.agent == "all",
            "unknown client"
        );
        let copy = self.binary.is_none() && !self.remove;
        let bin = self.binary.unwrap_or_else(|| {
            self.root.join("bin").join(if self.os == "windows" {
                "incuse-local-mcp.exe"
            } else {
                NAME
            })
        });
        let bin = if self.os == env::consts::OS {
            std::path::absolute(bin)?
        } else {
            bin
        };
        let mut targets = vec![];
        for agent in CLIENTS {
            if self.agent != "all" && agent != self.agent {
                continue;
            }
            let path = self.home.join(location(self.os, agent)?);
            let old = read(&path)?;
            let new = change(agent, &old, &bin, self.remove)
                .with_context(|| format!("could not parse {}", path.display()))?;
            targets.push((path, old, new));
        }
        // One shared setting instead of a flag per client: `configure` can change it later,
        // a reinstall keeps it and the desktop extension reads it too.
        if let Some(dir) = self.backup_dir {
            let dir = if self.os == env::consts::OS {
                existing(dir)?
            } else {
                dir
            };
            let path = config_path(&self.home, self.os);
            let old = read(&path)?;
            let new = with_backup_dir(&old, &dir)
                .with_context(|| format!("could not parse {}", path.display()))?;
            targets.push((path, old, new));
        }
        let mut changes = vec![];
        for (path, old, new) in targets {
            if old != new {
                if !self.apply {
                    let label = path.display().to_string();
                    print!(
                        "{}",
                        TextDiff::from_lines(&old, &new)
                            .unified_diff()
                            .context_radius(0)
                            .header(&label, &label)
                    );
                }
                changes.push((path, old, new));
            }
        }
        if copy {
            if !self.apply {
                println!("Would install executable at {}", bin.display());
            } else {
                ensure!(
                    self.os == env::consts::OS,
                    "provide --binary for a different OS"
                );
                let exe = env::current_exe()?;
                let parent = bin.parent().unwrap();
                fs::create_dir_all(parent)?;
                if bin.canonicalize().ok().as_ref() != Some(&exe) {
                    let temp = tempfile::NamedTempFile::new_in(parent)?;
                    fs::copy(&exe, temp.path())?;
                    temp.as_file().sync_all()?;
                    temp.persist(&bin)?;
                }
                let marker = self.root.join(MARKER);
                if !marker.try_exists()? {
                    fs::File::create_new(marker)?;
                }
            }
        }
        if self.apply {
            for (path, old, new) in changes {
                replace(&path, &old, &new)?;
            }
        }
        Ok(())
    }
}
