//! Folder selection and proposal routing over mock provider trees.
use chrono::Local;
use incuse_local_mcp::{
    backend::{FilesystemBackend, SyncBackend, config::config_path},
    mcp::Server,
};
use serde_json::{Value, json};
use std::{
    env::consts::OS,
    fs::{self, File},
    io::{Cursor, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Output},
    time::{Duration, SystemTime},
};
use tempfile::TempDir;
use uuid::Uuid;
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

const ZIP: &[u8] = include_bytes!("fixtures/PFM-sample-backup.zip");
const ICLOUD: &str = "Library/Mobile Documents/iCloud~com~alekseystrelkov~pfm/Documents";
const GOOGLE: &str = "Library/CloudStorage/GoogleDrive-robin@example/My Drive/Incuse";
const POLISH: &str = "Library/CloudStorage/GoogleDrive-work@example/Mój dysk/Incuse";
const SYNCTHING: &str = "Sync/Incuse";

struct Home(TempDir);
impl Home {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }
    fn at(&self, path: &str) -> PathBuf {
        self.0.path().join(path)
    }
    /// A valid backup of the sample book. `age` sets the file time in hours before now.
    fn backup(&self, path: &str, created: &str, age: u64) -> PathBuf {
        let path = self.at(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut from = ZipArchive::new(Cursor::new(ZIP)).unwrap();
        let mut to = ZipWriter::new(File::create(&path).unwrap());
        for i in 0..from.len() {
            let mut file = from.by_index(i).unwrap();
            let name = file.name().unwrap().into_owned();
            let mut data = vec![];
            file.read_to_end(&mut data).unwrap();
            if name == "manifest.json" {
                let mut manifest: Value = serde_json::from_slice(&data).unwrap();
                manifest["createdAt"] = json!(created);
                data = serde_json::to_vec(&manifest).unwrap();
            }
            to.start_file(name, SimpleFileOptions::default()).unwrap();
            to.write_all(&data).unwrap();
        }
        to.finish().unwrap();
        set_age(&path, age);
        path
    }
    fn backend(&self) -> FilesystemBackend {
        FilesystemBackend::new(self.0.path().into(), None, None, None).unwrap()
    }
    fn cli(&self, args: &[&str], env: &[(&str, &Path)]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_incuse-local-mcp"));
        for key in ["INCUSE_BACKUP_DIR", "INCUSE_SYNC_DIR", "XDG_DATA_HOME"] {
            command.env_remove(key);
        }
        command
            .args(args)
            .env("HOME", self.0.path())
            .env("USERPROFILE", self.0.path())
            .envs(env.iter().copied())
            .output()
            .unwrap()
    }
}
fn set_age(path: &Path, hours: u64) {
    let time = SystemTime::now() - Duration::from_secs(hours * 3600);
    let file = File::options().write(true).open(path).unwrap();
    file.set_modified(time).unwrap();
}
fn text(output: &Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout.clone()).unwrap()
}
fn propose(backend: &FilesystemBackend) -> String {
    let server = Server {
        backend,
        space: None,
    };
    let args = json!({"entryId":7,"patch":{"note":"test"}});
    let reply = server.call("propose_edit", &args, Local::now()).unwrap();
    format!("mcp-{}.json", reply["envelopeId"].as_str().unwrap())
}
fn names(folder: &Path) -> Vec<String> {
    fs::read_dir(folder)
        .into_iter()
        .flatten()
        .map(|f| f.unwrap().file_name().into_string().unwrap())
        .collect()
}

#[test]
fn proposals_follow_the_most_recently_created_backup() {
    let home = Home::new();
    // File times disagree with createdAt, as they do after a provider downloads files again.
    let files = [
        home.backup(
            &format!("{ICLOUD}/Backups/a.zip"),
            "2026-12-01T08:00:00Z",
            1,
        ),
        home.backup(&format!("{GOOGLE}/b.zip"), "2026-12-03T08:00:00Z", 9),
        home.backup(
            &format!("{POLISH}/Backups/c.zip"),
            "2026-12-02T08:00:00Z",
            2,
        ),
    ];
    let before: Vec<_> = files.iter().map(|f| fs::read(f).unwrap()).collect();
    let backend = home.backend();
    assert_eq!(backend.latest_source().unwrap().path, files[1]);
    let file = propose(&backend);
    assert_eq!(names(&home.at(GOOGLE).join("Proposals")), [file.as_str()]);

    // Both phone apps ignore any other name, so a timestamp must never be added to it.
    let id = file.strip_prefix("mcp-").unwrap().strip_suffix(".json");
    assert!(file.len() == 45 && Uuid::parse_str(id.unwrap()).is_ok());

    // The running server follows the phone that backs up next.
    let newest = home.backup(&format!("{POLISH}/d.zip"), "2026-12-04T08:00:00Z", 0);
    assert_eq!(backend.latest_source().unwrap().path, newest);
    let file = propose(&backend);
    assert_eq!(names(&home.at(POLISH).join("Proposals")), [file]);
    assert_eq!(names(&home.at(GOOGLE).join("Proposals")).len(), 1);
    assert!(!home.at(ICLOUD).join("Proposals").exists());

    let after: Vec<_> = files.iter().map(|f| fs::read(f).unwrap()).collect();
    assert!(before == after, "a backup was changed");
}

#[test]
fn a_tie_goes_to_the_first_provider_and_a_partial_sync_is_skipped() {
    let home = Home::new();
    let same = "2026-12-01T08:00:00Z";
    home.backup(&format!("{SYNCTHING}/copy.zip"), same, 1);
    let first = home.backup(&format!("{ICLOUD}/Backups/a.zip"), same, 5);
    let partial = home.at(GOOGLE).join("partial.zip");
    fs::create_dir_all(partial.parent().unwrap()).unwrap();
    fs::write(partial, &ZIP[..ZIP.len() / 2]).unwrap();
    let backend = home.backend();
    assert_eq!(backend.latest_source().unwrap().path, first);

    let report = backend.sources();
    let seen: Vec<_> = report
        .sources
        .iter()
        .map(|s| (s.provider, s.active, s.latest.is_some(), s.skipped))
        .collect();
    assert_eq!(
        seen,
        [
            ("iCloud Drive", true, true, 0),
            ("Google Drive", false, false, 1),
            ("Synced folder", false, true, 0),
        ]
    );
}

#[test]
fn explicit_folders_outrank_discovery_in_order() {
    let home = Home::new();
    home.backup(
        &format!("{ICLOUD}/Backups/auto.zip"),
        "2026-12-09T08:00:00Z",
        0,
    );
    let dir = |name: &str| {
        home.backup(&format!("{name}/{name}.zip"), "2026-12-01T08:00:00Z", 1);
        home.at(name)
    };
    let (flag, new, old, config) = (dir("flag"), dir("new"), dir("old"), dir("config"));
    let used = |args: &[&str], env: &[(&str, &Path)], expected: &str| {
        let out = text(&home.cli(&[&["doctor"], args].concat(), env));
        assert!(
            out.contains(&format!("Latest backup: {expected}.zip")),
            "{out}"
        );
        assert_eq!(out.matches("Folder: ").count(), 1);
    };
    used(&[], &[], "auto");
    text(&home.cli(
        &["configure", "--backup-dir", config.to_str().unwrap()],
        &[],
    ));
    used(&[], &[], "config");
    let legacy = ("INCUSE_SYNC_DIR", old.as_path());
    used(&[], &[legacy], "old");
    let env = [legacy, ("INCUSE_BACKUP_DIR", new.as_path())];
    used(&[], &env, "new");
    for name in ["--backup-dir", "--dir"] {
        used(&[name, flag.to_str().unwrap()], &env, "flag");
    }

    // An unplugged or renamed folder is an error. Another phone's folder is no substitute.
    fs::rename(&config, home.at("renamed")).unwrap();
    let out = home.cli(&["doctor"], &[]);
    assert!(!out.status.success());
    let error = String::from_utf8(out.stderr).unwrap();
    assert!(
        error.contains("unavailable") && error.contains("mcp.json"),
        "{error}"
    );
}

#[test]
fn doctor_reports_folders_pending_files_and_network_check() {
    let home = Home::new();
    home.backup(&format!("{GOOGLE}/new.zip"), "2026-12-03T08:00:00Z", 1);
    home.backup(
        &format!("{ICLOUD}/Backups/old.zip"),
        "2026-12-01T08:00:00Z",
        1,
    );
    propose(&home.backend());
    let out = text(&home.cli(&["doctor"], &[]));
    for expected in [
        "Backup folder setting: automatic",
        "Google Drive (active)",
        "iCloud Drive (not used)",
        "Latest backup: new.zip",
        "Spaces: Sample book",
        "(1 pending)",
        " 0 network crates",
    ] {
        assert!(out.contains(expected), "missing {expected} in {out}");
    }
    let empty = Home::new();
    let out = empty.cli(&["doctor"], &[]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("no backups found"));
}

#[test]
fn assistants_see_sources_without_the_account_address() {
    let home = Home::new();
    let backend = home.backend();
    let server = Server {
        backend: &backend,
        space: None,
    };
    let call = || {
        server
            .call("list_sync_sources", &json!({}), Local::now())
            .unwrap()
    };
    let empty = call();
    assert_eq!(empty["sources"], json!([]));
    assert!(empty["problem"].as_str().unwrap().contains("no backups"));

    home.backup(&format!("{GOOGLE}/new.zip"), "2026-12-03T08:00:00Z", 1);
    let found = call();
    assert_eq!(
        found["sources"][0]["latestBackup"],
        json!({"file":"new.zip","createdAt":"2026-12-03T08:00:00Z","spaces":["Sample book"]})
    );
    let folder = found["sources"][0]["folder"].as_str().unwrap();
    assert!(
        folder.starts_with('~') && folder.contains("GoogleDrive-ro…"),
        "{folder}"
    );
    assert!(!found.to_string().contains("robin"));
}

#[test]
fn a_chosen_folder_may_mount_after_the_client_starts() {
    let home = Home::new();
    let late = home.at("late");
    let backend =
        FilesystemBackend::new(home.0.path().into(), None, Some(late.clone()), None).unwrap();
    assert!(backend.proposals_enabled() && backend.latest_source().is_err());
    home.backup("late/a.zip", "2026-12-01T08:00:00Z", 1);
    let file = propose(&backend);
    assert_eq!(names(&late.join("Proposals")), [file]);
}

#[test]
fn installer_saves_one_shared_folder_setting() {
    let home = Home::new();
    let folder = home.at("Synced money");
    fs::create_dir(&folder).unwrap();
    let config = config_path(home.0.path(), OS);
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    fs::write(&config, r#"{"other":1}"#).unwrap();
    let root = home.0.path().to_str().unwrap();
    let install = |extra: &[&str]| {
        let base = ["install", "--home", root, "--binary", "/opt/incuse"];
        home.cli(&[&base, extra].concat(), &[])
    };
    let choice = ["--backup-dir", folder.to_str().unwrap()];
    let read = || -> Value { serde_json::from_slice(&fs::read(&config).unwrap()).unwrap() };

    assert!(text(&install(&choice)).contains("backupDir"));
    assert_eq!(read(), json!({"other":1}));
    text(&install(&[&choice[..], &["--yes"]].concat()));
    assert_eq!(read(), json!({"other":1,"backupDir":folder}));
    // An upgrade without the flag keeps the choice.
    assert_eq!(text(&install(&["--yes"])), "");
    assert_eq!(read()["backupDir"], json!(folder));
    assert!(
        !install(&["--backup-dir", "/no/such/folder"])
            .status
            .success()
    );

    fs::write(&config, "{broken").unwrap();
    assert!(
        !home
            .cli(&["configure", choice[0], choice[1]], &[])
            .status
            .success()
    );
    assert_eq!(fs::read_to_string(&config).unwrap(), "{broken");
}
