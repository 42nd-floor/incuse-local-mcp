use super::{
    Backup, BookSource, Snapshot, SyncBackend, SyncReport, SyncSource, archive,
    config::{backup_dir, config_path},
    discover::{Machine, Root, children, discover},
};
use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, Utc};
use std::{
    cell::RefCell,
    env,
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    rc::Rc,
    time::SystemTime,
};
use uuid::Uuid;

/// Every ZIP in a sync folder, oldest first by modification time.
fn zips(root: &Path) -> Vec<Candidate> {
    let mut files: Vec<_> = children(root)
        .chain(children(&root.join("Backups")))
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("zip")))
        .filter_map(|p| Candidate::new(p, Some(root.into())).ok())
        .collect();
    files.sort_unstable();
    files
}
fn pending(dir: &Path) -> Result<usize> {
    if !dir.try_exists()? {
        return Ok(0);
    }
    let mut count = 0;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_file() && entry.path().extension().is_some_and(|e| e == "json") {
            count += 1;
        }
    }
    Ok(count)
}
/// Shortens the home directory and account addresses, as in `GoogleDrive-al…`.
fn label(path: &Path, home: &Path) -> String {
    let (mut out, path) = match path.strip_prefix(home) {
        Ok(rest) => (PathBuf::from("~"), rest),
        Err(_) => (PathBuf::new(), path),
    };
    for part in path.components() {
        let text = part.as_os_str().to_string_lossy();
        match text.split_once('@') {
            Some((user, _)) => {
                let (prefix, user) = user.split_at(user.find('-').map_or(0, |i| i + 1));
                let user: String = user.chars().take(2).collect();
                out.push(format!("{prefix}{user}…"));
            }
            None => out.push(part),
        }
    }
    out.display().to_string()
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Candidate {
    modified: SystemTime,
    path: PathBuf,
    size: u64,
    root: Option<PathBuf>,
    #[cfg(unix)]
    inode: u64,
}
impl Candidate {
    fn new(path: PathBuf, root: Option<PathBuf>) -> Result<Self> {
        let meta = path.symlink_metadata()?;
        ensure!(meta.is_file(), "expected regular file");
        Ok(Self {
            modified: meta.modified()?,
            path,
            size: meta.len(),
            root,
            #[cfg(unix)]
            inode: std::os::unix::fs::MetadataExt::ino(&meta),
        })
    }
}

struct Folders {
    setting: String,
    explicit: bool,
    roots: Vec<Root>,
}
pub struct FilesystemBackend {
    file: Option<PathBuf>,
    dir: Option<(&'static str, PathBuf)>,
    home: PathBuf,
    output: Option<PathBuf>,
    cached: RefCell<Option<(Candidate, BookSource)>>,
}
impl FilesystemBackend {
    pub fn new(
        home: PathBuf,
        file: Option<PathBuf>,
        dir: Option<PathBuf>,
        output: Option<PathBuf>,
    ) -> Result<Self> {
        ensure!(
            file.is_none() || dir.is_none(),
            "choose --file or --backup-dir"
        );
        let dir = dir.map(|d| ("--backup-dir", d)).or_else(|| {
            // INCUSE_SYNC_DIR is the 0.1.0 name.
            ["INCUSE_BACKUP_DIR", "INCUSE_SYNC_DIR"]
                .into_iter()
                .find_map(|key| {
                    let value = env::var_os(key).filter(|s| !s.is_empty())?;
                    Some((key, value.into()))
                })
        });
        Ok(Self {
            file,
            dir,
            home,
            output,
            cached: RefCell::default(),
        })
    }
    /// Read on each call, so a running server follows `configure` and newly connected drives.
    fn folders(&self) -> Result<Folders> {
        let explicit = match &self.dir {
            Some((setting, path)) => Some(((*setting).into(), path.clone())),
            None => {
                let config = config_path(&self.home, env::consts::OS);
                backup_dir(&config)?.map(|path| (label(&config, &self.home), path))
            }
        };
        let Some((setting, path)) = explicit else {
            return Ok(Folders {
                setting: "automatic".into(),
                explicit: false,
                roots: discover(&self.home, &Machine::current(&self.home)),
            });
        };
        // Never fall back to discovery: proposals could then reach a different phone.
        ensure!(
            path.is_dir(),
            "the backup folder from {setting} is unavailable"
        );
        Ok(Folders {
            setting,
            explicit: true,
            roots: vec![Root {
                provider: "Selected folder",
                path,
            }],
        })
    }
    fn created(&self, candidate: &Candidate) -> Result<DateTime<Utc>> {
        match &*self.cached.borrow() {
            Some((old, snapshot)) if old == candidate => Ok(snapshot.created),
            _ => Ok(archive::peek(&candidate.path, candidate.modified)?.0),
        }
    }
    /// A file replaced during staging is an error, not a reason to try another folder.
    fn admit(&self, c: Candidate, snapshot: Snapshot) -> Result<BookSource> {
        let s = Rc::new(snapshot);
        ensure!(
            Candidate::new(c.path.clone(), c.root.clone())? == c,
            "backup changed during verification, retry"
        );
        *self.cached.borrow_mut() = Some((c, s.clone()));
        Ok(s)
    }
    fn cached(&self, candidate: &Candidate) -> Option<BookSource> {
        let cached = self.cached.borrow();
        let (old, snapshot) = cached.as_ref()?;
        (old == candidate).then(|| snapshot.clone())
    }
    fn source(&self, root: Root, active: Option<&Candidate>) -> SyncSource {
        let active = active.filter(|c| c.root.as_ref() == Some(&root.path));
        let mut skipped = 0;
        let mut latest = None;
        for c in zips(&root.path).into_iter().rev() {
            let found = match active {
                Some(a) if *a != c => None,
                _ => archive::peek(&c.path, c.modified).ok(),
            };
            if let Some((created, spaces)) = found {
                let file = c.path.file_name().unwrap_or_default();
                latest = Some(Backup {
                    file: file.to_string_lossy().into(),
                    created,
                    spaces,
                });
                break;
            }
            skipped += 1;
        }
        let proposals = match (&self.output, active) {
            (Some(output), Some(_)) => output.clone(),
            _ => root.path.join("Proposals"),
        };
        SyncSource {
            provider: root.provider,
            label: label(&root.path, &self.home),
            active: active.is_some(),
            latest,
            skipped,
            pending: pending(&proposals).unwrap_or(0),
            proposals: Some(proposals),
            folder: root.path,
        }
    }
    pub fn output_dir(&self) -> Option<PathBuf> {
        self.output.clone().or_else(|| {
            self.cached
                .borrow()
                .as_ref()?
                .0
                .root
                .as_ref()
                .map(|r| r.join("Proposals"))
        })
    }
}
impl SyncBackend for FilesystemBackend {
    fn proposals_enabled(&self) -> bool {
        if let Some(file) = &self.file {
            return self.output.is_some()
                && (file
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
                    || file
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .and_then(|s| s.strip_prefix("book_"))
                        .is_some_and(|s| Uuid::parse_str(s).is_ok()));
        }
        self.output.is_some()
            || self.cached.borrow().is_some()
            || match self.folders() {
                Ok(f) => f.explicit || f.roots.iter().any(|r| !zips(&r.path).is_empty()),
                // A chosen folder can mount after the client has listed the tools.
                Err(_) => true,
            }
    }
    /// The folder whose newest readable backup was created last wins. Its phone made that
    /// backup, so proposals go back to the same folder.
    fn latest_source(&self) -> Result<BookSource> {
        if let Some(file) = &self.file {
            let c = Candidate::new(file.clone(), None)?;
            return match self.cached(&c) {
                Some(s) => Ok(s),
                None => {
                    let s = archive::stage(&c.path, c.modified).context("no verified backup")?;
                    self.admit(c, s)
                }
            };
        }
        let mut last = None;
        let mut queues: Vec<_> = self
            .folders()?
            .roots
            .iter()
            .map(|r| zips(&r.path))
            .collect();
        loop {
            let mut best: Option<(DateTime<Utc>, usize)> = None;
            for (i, queue) in queues.iter_mut().enumerate() {
                while let Some(c) = queue.last() {
                    match self.created(c) {
                        Ok(created) => {
                            if best.is_none_or(|(newest, _)| created > newest) {
                                best = Some((created, i));
                            }
                            break;
                        }
                        Err(e) => {
                            last = Some(e);
                            queue.pop();
                        }
                    }
                }
            }
            let Some(c) = best.and_then(|(_, i)| queues[i].pop()) else {
                break;
            };
            if let Some(s) = self.cached(&c) {
                return Ok(s);
            }
            match archive::stage(&c.path, c.modified) {
                Ok(s) => return self.admit(c, s),
                Err(e) => last = Some(e),
            }
        }
        if let Some(e) = last {
            return Err(e.context("no verified backup"));
        }
        bail!("no backups found, run doctor or set --backup-dir")
    }
    fn sources(&self) -> SyncReport {
        let latest = self.latest_source();
        let problem = latest.as_ref().err().map(|e| format!("{e:#}"));
        if let Some(file) = &self.file {
            let source = latest.ok().map(|s| SyncSource {
                provider: "Selected file",
                folder: file.clone(),
                label: label(file, &self.home),
                active: true,
                latest: Some(Backup {
                    file: file
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into(),
                    created: s.created,
                    spaces: s.spaces.iter().map(|b| b.name.clone()).collect(),
                }),
                skipped: 0,
                proposals: self.output.clone(),
                pending: self.pending_proposals_count().unwrap_or(0),
            });
            return SyncReport {
                setting: "--file".into(),
                sources: source.into_iter().collect(),
                problem,
            };
        }
        let cached = self.cached.borrow();
        let active = cached.as_ref().filter(|_| latest.is_ok()).map(|c| &c.0);
        let (setting, roots) = match self.folders() {
            Ok(folders) => (folders.setting, folders.roots),
            Err(_) => ("unavailable".into(), vec![]),
        };
        SyncReport {
            setting,
            sources: roots.into_iter().map(|r| self.source(r, active)).collect(),
            problem,
        }
    }
    fn pending_proposals_count(&self) -> Result<usize> {
        self.output_dir().map_or(Ok(0), |dir| pending(&dir))
    }
    fn write_proposal(&self, id: Uuid, bytes: &[u8]) -> Result<PathBuf> {
        ensure!(
            bytes.len() <= 256 * 1024,
            "proposal exceeds 256 KiB, split the batch"
        );
        let dir = self
            .output_dir()
            .context("read-only source, specify --proposals-dir")?;
        fs::create_dir_all(&dir)?;
        ensure!(
            dir.symlink_metadata()?.is_dir(),
            "refusing redirected proposal directory"
        );
        let dest = dir.join(format!("mcp-{id}.json"));
        let tmp = dir.join(format!(".mcp-{id}.json.tmp"));
        let mut out = File::create_new(&tmp)?;
        let publish = || -> Result<()> {
            out.write_all(bytes)?;
            out.sync_all()?;
            drop(out);
            ensure!(!dest.try_exists()?, "proposal already exists");
            fs::rename(&tmp, &dest)?;
            Ok(())
        };
        // Clean up only the temp file this call created.
        publish().inspect_err(|_| {
            let _ = fs::remove_file(tmp);
        })?;
        Ok(dest)
    }
}
