use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};
use toml_edit::DocumentMut;
const NAME: &str = "incuse-local-mcp";
const CLI: &str = env!("CARGO_BIN_EXE_incuse-local-mcp");

fn run(home: &Path, command: &str, args: &[&str]) -> String {
    let output = Command::new(CLI)
        .arg(command)
        .arg("--home")
        .arg(home)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn installer_matrix() {
    for (os, app) in [
        ("macos", "Library/Application Support"),
        ("windows", "AppData/Roaming"),
        ("linux", ".config"),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let paths = [
            (
                "claude-desktop",
                format!("{app}/Claude/claude_desktop_config.json"),
            ),
            ("claude-code", ".claude.json".into()),
            ("codex", ".codex/config.toml".into()),
            ("antigravity", ".gemini/antigravity/mcp_config.json".into()),
            ("cursor", ".cursor/mcp.json".into()),
            ("vscode", format!("{app}/Code/User/mcp.json")),
        ];
        let command = home.join("path with space").join("binary");
        for (client, rel) in &paths {
            let path = home.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let key = if *client == "vscode" {
                "servers"
            } else {
                "mcpServers"
            };
            let old = if *client == "codex" {
                "# keep this\n[other]\nkey = 42 # inline\n[mcp_servers.neighbor]\ncommand = 'tool'\n".into()
            } else {
                json!({key:{"neighbor":{"command":"tool"}},"other":42}).to_string()
            };
            fs::write(&path, &old).unwrap();
            let call = |action: &str, mode: Option<&str>| {
                let mut args = vec![
                    "--agent",
                    client,
                    "--os",
                    os,
                    "--binary",
                    command.to_str().unwrap(),
                ];
                args.extend(mode);
                run(home, action, &args)
            };
            let diff = call("install", None);
            assert!(diff.contains("+++ ") && diff.contains(NAME));
            assert_eq!(diff, call("install", Some("--dry-run")));
            assert_eq!(fs::read_to_string(&path).unwrap(), old);
            call("install", Some("--yes"));
            let installed = fs::read_to_string(&path).unwrap();
            assert_eq!(call("install", Some("--yes")), "");
            assert_eq!(
                call("uninstall", None),
                call("uninstall", Some("--dry-run"))
            );
            assert_eq!(fs::read_to_string(&path).unwrap(), installed);
            call("uninstall", Some("--yes"));
            let removed = fs::read_to_string(&path).unwrap();
            assert!(!removed.contains(NAME));
            assert!(removed.contains("neighbor"));
            assert_eq!(call("uninstall", Some("--yes")), "");
            if *client == "codex" {
                let doc = installed.parse::<DocumentMut>().unwrap();
                let server = &doc["mcp_servers"][NAME];
                assert_eq!(server["command"].as_str(), command.to_str());
                assert_eq!(server["args"][0].as_str(), Some("mcp"));
                assert!(removed.contains(old.trim_end()));
            } else {
                let doc: Value = serde_json::from_str(&installed).unwrap();
                assert_eq!(doc[key][NAME]["command"], json!(command));
                assert_eq!(doc[key][NAME]["args"], json!(["mcp"]));
                if *client == "vscode" {
                    assert_eq!(doc[key][NAME]["type"], "stdio");
                }
                assert_eq!(
                    serde_json::from_str::<Value>(&removed).unwrap(),
                    serde_json::from_str::<Value>(&old).unwrap()
                );
            }
        }
    }
}

#[test]
fn isolated_copy_and_runtime_home() {
    for custom in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let root = home.join(if custom {
            "custom home"
        } else {
            ".incuse-local-mcp"
        });
        let mut args = vec!["--agent", "all", "--yes"];
        if custom {
            args.extend(["--dir", root.to_str().unwrap()]);
        }
        run(home, "install", &args);
        let bin = root
            .join("bin")
            .join(format!("{NAME}{}", std::env::consts::EXE_SUFFIX));
        assert!(root.join(".incuse-local-mcp-install").is_file());
        let launch = |flag: &str| {
            Command::new(&bin)
                .current_dir(home)
                .arg(flag)
                .output()
                .unwrap()
                .stdout
        };
        assert_eq!(launch("-V"), launch("--version"));
        assert!(
            String::from_utf8(launch("-V"))
                .unwrap()
                .contains(env!("CARGO_PKG_VERSION"))
        );
        for override_home in [false, true] {
            let mut c = Command::new(&bin);
            let mut expected = root.clone();
            c.current_dir(home).env_remove("INCUSE_LOCAL_MCP_HOME");
            if override_home {
                expected = home.join("override");
                c.env("INCUSE_LOCAL_MCP_HOME", &expected);
            }
            let out = c.args(["-v", "print-config", "cursor"]).output().unwrap();
            if custom || override_home {
                assert!(String::from_utf8_lossy(&out.stderr).contains(expected.to_str().unwrap()));
            }
        }
        run(home, "uninstall", &["--yes"]);
        assert!(bin.exists());
    }
}
