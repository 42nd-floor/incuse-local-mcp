mod install;
use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, Local};
use incuse_local_mcp::{
    NAME, VERSION,
    backend::{FilesystemBackend, SyncBackend},
    mcp::Server,
};
use std::{
    collections::HashMap,
    env,
    io::{self, IsTerminal},
    path::PathBuf,
};

const HELP: &str = "Incuse • local financial Spaces over stdio
  incuse-local-mcp mcp [--dir ROOT | --file ZIP_OR_SQLITE] [--proposals-dir DIR] [--space NAME_OR_UUID]
  incuse-local-mcp status [--dir ROOT | --file ZIP_OR_SQLITE] [--proposals-dir DIR]
  incuse-local-mcp print-config CLIENT [--binary PATH]
  incuse-local-mcp install [--agent CLIENT|all] [--os macos|windows|linux] [--home DIR]
                           [--binary PATH | --dir INSTALL_ROOT] [--dry-run | --yes]
  incuse-local-mcp uninstall [--agent CLIENT|all] [--os macos|windows|linux] [--home DIR]
                             [--binary PATH] [--dry-run | --yes]
Clients: claude-desktop, claude-code, codex, antigravity, cursor, vscode.
Preview by default. Only --yes changes registration. Uninstall retains the executable.
Use --help, -V/--version or -v/--verbose. With piped stdin the default is mcp.";
fn main() -> Result<()> {
    let mut args: Vec<_> = env::args().skip(1).collect();
    if args
        .iter()
        .any(|a| matches!(a.as_str(), "-V" | "--version"))
        || args == ["version"]
    {
        println!("{NAME} {VERSION}");
        return Ok(());
    }
    let verbose = args
        .iter()
        .any(|a| matches!(a.as_str(), "-v" | "--verbose"));
    args.retain(|a| !matches!(a.as_str(), "-v" | "--verbose"));
    if args.iter().any(|a| a == "--help") || (args.is_empty() && io::stdin().is_terminal()) {
        println!("{HELP}");
        return Ok(());
    }
    let mut args = args.into_iter().peekable();
    let cmd = if args.peek().is_some_and(|s| !s.starts_with('-')) {
        args.next().unwrap()
    } else {
        "mcp".into()
    };
    let client = if cmd == "print-config" {
        Some(args.next().context("expected client")?)
    } else {
        None
    };
    let allowed: &[&str] = match cmd.as_str() {
        "mcp" => &["--file", "--dir", "--proposals-dir", "--space"],
        "status" => &["--file", "--dir", "--proposals-dir"],
        "print-config" => &["--binary"],
        "install" | "uninstall" => &[
            "--os",
            "--home",
            "--agent",
            "--binary",
            "--dir",
            "--yes",
            "--dry-run",
        ],
        _ => bail!("unknown command, use --help"),
    };
    let mut flags = HashMap::new();
    while let Some(key) = args.next() {
        ensure!(
            allowed.contains(&key.as_str()),
            "unexpected argument {key}, use --help"
        );
        let val = if matches!(key.as_str(), "--yes" | "--dry-run") {
            String::new()
        } else {
            args.next()
                .filter(|v| !v.is_empty() && !v.starts_with("--"))
                .with_context(|| format!("missing value for {key}"))?
        };
        ensure!(flags.insert(key, val).is_none(), "duplicate flag");
    }
    let path = |k: &str| flags.get(k).map(PathBuf::from);
    let home = path("--home")
        .or_else(env::home_dir)
        .context("cannot determine home")?;
    let dir = path("--dir");
    let root = install::runtime(&home, flags.contains_key("--home"))?;
    if verbose {
        eprintln!("{NAME} {VERSION} {cmd}, runtime home {}", root.display());
    }
    match cmd.as_str() {
        "status" | "mcp" => {
            let backend =
                FilesystemBackend::new(home, path("--file"), dir, path("--proposals-dir"))?;
            if cmd == "status" {
                let s = backend.latest_source()?;
                println!(
                    "Filesystem: {}\nModified: {}\nSpaces: {}\nProposals: {}\nPending: {}",
                    s.path.display(),
                    DateTime::<Local>::from(s.modified).to_rfc3339(),
                    s.spaces
                        .iter()
                        .map(|b| b.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                    backend
                        .output_dir()
                        .map_or_else(|| "disabled".into(), |p| p.display().to_string()),
                    backend.pending_proposals_count()?
                );
            } else {
                if flags.contains_key("--file") {
                    backend.latest_source()?;
                }
                Server {
                    backend: &backend,
                    space: flags.remove("--space"),
                }
                .run()?;
            }
        }
        "print-config" => print!(
            "{}",
            install::snippet(
                client.as_deref().unwrap(),
                &path("--binary").unwrap_or_else(|| root
                    .join("bin")
                    .join(format!("{NAME}{}", env::consts::EXE_SUFFIX)))
            )?
        ),
        _ => {
            ensure!(
                !flags.contains_key("--dry-run") || !flags.contains_key("--yes"),
                "choose --dry-run or --yes"
            );
            ensure!(
                dir.is_none() || path("--binary").is_none(),
                "choose --dir or --binary"
            );
            let os = flags.get("--os").map_or(env::consts::OS, String::as_str);
            let agent = flags.get("--agent").map_or("all", String::as_str);
            let root = dir
                .or_else(|| {
                    (!flags.contains_key("--home"))
                        .then(|| {
                            env::var_os("INCUSE_LOCAL_MCP_INSTALL_DIR").filter(|p| !p.is_empty())
                        })
                        .flatten()
                        .map(PathBuf::from)
                })
                .unwrap_or(root);
            install::Plan {
                home,
                root,
                os,
                agent,
                binary: path("--binary"),
                remove: cmd == "uninstall",
                apply: flags.contains_key("--yes"),
            }
            .execute()?;
        }
    }
    Ok(())
}
