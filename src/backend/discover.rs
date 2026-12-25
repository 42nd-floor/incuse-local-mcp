//! Known places where a desktop sync client keeps the Incuse folder.
//! Everything here lists local directories. The provider's own client does the syncing.
use std::{
    collections::HashSet,
    env, fs,
    path::{Path, PathBuf},
};
use unicode_normalization::UnicodeNormalization;

const CONTAINER: &str = "iCloud~com~alekseystrelkov~pfm";
/// Google Drive names its root in the system language. Other names need an explicit folder:
/// guessing would also match a shared drive, where someone else could supply the newest backup.
const MY_DRIVE: [&str; 10] = [
    "My Drive",
    "Мой диск",
    "Mój dysk",
    "Мій диск",
    "Meine Ablage",
    "Mon Drive",
    "Mi unidad",
    "Il mio Drive",
    "Meu Drive",
    "Mijn Drive",
];
const OTHERS: [&str; 3] = ["Dropbox", "OneDrive", "Nextcloud"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Root {
    pub provider: &'static str,
    pub path: PathBuf,
}

pub(super) fn children(folder: &Path) -> impl Iterator<Item = PathBuf> {
    fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|f| f.path())
}
fn name(path: &Path) -> String {
    // macOS can return decomposed Unicode, for example in "Mój dysk".
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .nfc()
        .collect()
}
fn my_drives(base: &Path) -> impl Iterator<Item = PathBuf> {
    children(base).filter(|p| MY_DRIVE.contains(&name(p).as_str()))
}

/// Places outside the home directory, separate so tests can supply a mock tree.
#[derive(Default)]
pub(super) struct Machine {
    pub icloud: Vec<PathBuf>,
    pub drives: Vec<PathBuf>,
    pub data_home: Option<PathBuf>,
}
impl Machine {
    pub fn current(home: &Path) -> Self {
        let mut machine = Self::default();
        if cfg!(target_os = "linux") {
            let users = children(Path::new("/mnt/c/Users"));
            machine.icloud.extend(users.map(|p| p.join("iCloudDrive")));
            machine.data_home = env::var_os("XDG_DATA_HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .or_else(|| Some(home.join(".local/share")));
        }
        if cfg!(windows) {
            let local = env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join("AppData/Local"));
            for package in children(&local.join("Packages")) {
                if name(&package).starts_with("AppleInc.iCloud_") {
                    let folder = "LocalCache/Roaming/Apple Computer/Mobile Documents";
                    machine.icloud.push(package.join(folder));
                }
            }
            machine.drives = local_drives();
        }
        machine
    }
}

#[cfg(windows)]
fn local_drives() -> Vec<PathBuf> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDriveTypeW(root: *const u16) -> u32;
    }
    const REMOVABLE: u32 = 2;
    const FIXED: u32 = 3;
    ('D'..='Z')
        .map(|letter| format!("{letter}:\\"))
        .filter(|root| {
            let wide: Vec<u16> = root.encode_utf16().chain([0]).collect();
            // SAFETY: the pointer is a live NUL-terminated UTF-16 string.
            // The call reads the local mount table, so a dead network share cannot stall it.
            matches!(unsafe { GetDriveTypeW(wide.as_ptr()) }, REMOVABLE | FIXED)
        })
        .map(PathBuf::from)
        .collect()
}
#[cfg(not(windows))]
fn local_drives() -> Vec<PathBuf> {
    vec![]
}

/// Existing folders in priority order. The order settles a tie between equally recent backups.
pub(super) fn discover(home: &Path, machine: &Machine) -> Vec<Root> {
    let mut found = vec![];
    let mut add = |provider, path| found.push(Root { provider, path });

    let mobile = home.join("Library/Mobile Documents").join(CONTAINER);
    add("iCloud Drive", mobile.join("Documents"));
    for base in [home.join("iCloudDrive")].iter().chain(&machine.icloud) {
        for folder in [CONTAINER, "Incuse"] {
            add("iCloud Drive", base.join(folder));
            add("iCloud Drive", base.join(folder).join("Documents"));
        }
    }

    let mut mounts: Vec<_> = children(&home.join("Library/CloudStorage")).collect();
    mounts.sort_unstable();
    let mut google: Vec<_> = mounts
        .iter()
        .filter(|p| name(p).starts_with("GoogleDrive-"))
        .cloned()
        .collect();
    for folder in ["Google Drive", "GoogleDrive"] {
        add("Google Drive", home.join(folder).join("Incuse"));
        google.push(home.join(folder));
    }
    google.push(home.into());
    google.extend(machine.drives.iter().cloned());
    for base in google {
        for drive in my_drives(&base) {
            add("Google Drive", drive.join("Incuse"));
        }
    }

    // Vendors add an account or a company, as in "OneDrive - Contoso" or "Dropbox (Personal)".
    let mut local: Vec<_> = children(home).collect();
    local.sort_unstable();
    for provider in OTHERS {
        for folder in local.iter().chain(&mounts) {
            let name = name(folder);
            let rest = name.strip_prefix(provider);
            if rest.is_some_and(|r| r.is_empty() || r.starts_with([' ', '-'])) {
                add(provider, folder.join("Incuse"));
            }
        }
    }
    for folder in ["Incuse", "Sync/Incuse", "Syncthing/Incuse"] {
        add("Synced folder", home.join(folder));
    }
    if let Some(data) = &machine.data_home {
        add("Synced folder", data.join("incuse/backups"));
    }

    // One folder can be reachable twice, for example through a "Google Drive" symlink.
    let mut seen = HashSet::new();
    found.retain(|root| {
        root.path.is_dir() && root.path.canonicalize().is_ok_and(|path| seen.insert(path))
    });
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(machine: impl Fn(&Path) -> Machine, expected: &[(&str, &str)], decoys: &[&str]) {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        for path in expected.iter().map(|e| e.1).chain(decoys.iter().copied()) {
            fs::create_dir_all(home.join(path)).unwrap();
        }
        let found: Vec<_> = discover(&home, &machine(&home))
            .into_iter()
            .map(|r| (r.provider, r.path.canonicalize().unwrap()))
            .collect();
        let expected: Vec<_> = expected
            .iter()
            .map(|(provider, path)| (*provider, home.join(path).canonicalize().unwrap()))
            .collect();
        assert_eq!(found, expected);
    }

    #[test]
    fn macos_accounts_languages_and_providers_in_priority_order() {
        check(
            |_| Machine::default(),
            &[
                (
                    "iCloud Drive",
                    "Library/Mobile Documents/iCloud~com~alekseystrelkov~pfm/Documents",
                ),
                (
                    "Google Drive",
                    "Library/CloudStorage/GoogleDrive-a@example/My Drive/Incuse",
                ),
                (
                    "Google Drive",
                    "Library/CloudStorage/GoogleDrive-b@example/Mój dysk/Incuse",
                ),
                (
                    "Google Drive",
                    // Decomposed, as some macOS file systems return it.
                    "Library/CloudStorage/GoogleDrive-c@example/Мои\u{306} диск/Incuse",
                ),
                ("Google Drive", "My Drive/Incuse"),
                ("Dropbox", "Library/CloudStorage/Dropbox/Incuse"),
                ("OneDrive", "Library/CloudStorage/OneDrive-Personal/Incuse"),
                ("Synced folder", "Incuse"),
            ],
            &[
                "Library/CloudStorage/GoogleDrive-a@example/Shared drives/Incuse",
                "Library/CloudStorage/GoogleDrive-d@example/My Drive/Other",
                "Library/CloudStorage/OneDriveBackup/Incuse",
            ],
        );
    }

    #[test]
    fn windows_drive_letters_and_icloud_package() {
        check(
            |home| Machine {
                icloud: vec![home.join("package/Mobile Documents")],
                drives: vec![home.join("G"), home.join("H-missing")],
                ..Default::default()
            },
            &[
                ("iCloud Drive", "iCloudDrive/iCloud~com~alekseystrelkov~pfm"),
                ("iCloud Drive", "package/Mobile Documents/Incuse"),
                ("Google Drive", "Google Drive/Incuse"),
                ("Google Drive", "G/My Drive/Incuse"),
                ("OneDrive", "OneDrive - Contoso/Incuse"),
            ],
            &["G/Incuse"],
        );
    }

    #[test]
    fn linux_mounts_and_data_home() {
        check(
            |home| Machine {
                data_home: Some(home.join("data")),
                ..Default::default()
            },
            &[
                ("Google Drive", "GoogleDrive/Incuse"),
                ("Nextcloud", "Nextcloud/Incuse"),
                ("Synced folder", "Incuse"),
                ("Synced folder", "Sync/Incuse"),
                ("Synced folder", "data/incuse/backups"),
            ],
            &[],
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_folder_is_listed_once() {
        let temp = tempfile::tempdir().unwrap();
        let mount = temp
            .path()
            .join("Library/CloudStorage/GoogleDrive-a@example");
        fs::create_dir_all(mount.join("My Drive/Incuse")).unwrap();
        std::os::unix::fs::symlink(&mount, temp.path().join("Google Drive")).unwrap();
        assert_eq!(discover(temp.path(), &Machine::default()).len(), 1);
    }
}
