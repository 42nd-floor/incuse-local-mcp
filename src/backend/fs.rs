use super::{BookSource, SyncBackend, archive};
use anyhow::{Context, Result, bail, ensure};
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

const CONTAINER: &str = "iCloud~com~alekseystrelkov~pfm";
fn children(folder: &Path) -> impl Iterator<Item = PathBuf> {
    fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|f| f.path())
}
fn discover(home: &Path) -> Vec<PathBuf> {
    let mut roots = vec![
        home.join("Library/Mobile Documents")
            .join(CONTAINER)
            .join("Documents"),
    ];
    let mut icloud = vec![home.join("iCloudDrive")];
    if cfg!(target_os = "linux") {
        icloud.extend(children(Path::new("/mnt/c/Users")).map(|p| p.join("iCloudDrive")));
    }
    if cfg!(windows) {
        let local = env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData/Local"));
        for package in children(&local.join("Packages")) {
            if package
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .starts_with("AppleInc.iCloud_")
            {
                icloud.push(package.join("LocalCache/Roaming/Apple Computer/Mobile Documents"));
            }
        }
        for drive in 'D'..='Z' {
            roots.push(PathBuf::from(format!("{drive}:/My Drive/Incuse")));
        }
    }
    for base in icloud {
        for name in [CONTAINER, "Incuse"] {
            roots.extend([base.join(name), base.join(name).join("Documents")]);
        }
    }
    for folder in children(&home.join("Library/CloudStorage")) {
        if folder
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .starts_with("GoogleDrive-")
        {
            roots.push(folder.join("My Drive/Incuse"));
        }
    }
    roots.push(home.join("Google Drive/My Drive/Incuse"));
    roots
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

pub struct FilesystemBackend {
    file: Option<PathBuf>,
    dir: Option<PathBuf>,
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
        ensure!(file.is_none() || dir.is_none(), "choose --file or --dir");
        let dir = dir.or_else(|| {
            env::var_os("INCUSE_SYNC_DIR")
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
        });
        Ok(Self {
            file,
            dir,
            home,
            output,
            cached: RefCell::default(),
        })
    }
    fn candidates(&self) -> Result<Vec<Candidate>> {
        if let Some(path) = &self.file {
            return Ok(vec![Candidate::new(path.clone(), None)?]);
        }
        let roots = self
            .dir
            .as_ref()
            .map_or_else(|| discover(&self.home), |d| vec![d.clone()]);
        let mut files = vec![];
        for root in roots {
            for p in children(&root).chain(children(&root.join("Backups"))) {
                if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("zip"))
                    && let Ok(c) = Candidate::new(p, Some(root.clone()))
                {
                    files.push(c);
                }
            }
        }
        files.sort_unstable();
        Ok(files)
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
            || self.dir.is_some()
            || self.cached.borrow().is_some()
            || !self.candidates().unwrap_or_default().is_empty()
    }
    fn latest_source(&self) -> Result<BookSource> {
        let mut last = None;
        for c in self.candidates()?.into_iter().rev() {
            if let Some((old, s)) = &*self.cached.borrow()
                && old == &c
            {
                return Ok(s.clone());
            }
            match archive::stage(&c.path, c.modified) {
                Ok(s) => {
                    ensure!(
                        Candidate::new(c.path.clone(), c.root.clone())? == c,
                        "backup changed during verification, retry"
                    );
                    let s = Rc::new(s);
                    *self.cached.borrow_mut() = Some((c, s.clone()));
                    return Ok(s);
                }
                Err(e) => last = Some(e),
            }
        }
        if let Some(e) = last {
            return Err(e.context("no verified backup"));
        }
        bail!("no backups found, set --dir or --file")
    }
    fn pending_proposals_count(&self) -> Result<usize> {
        let Some(dir) = self.output_dir() else {
            return Ok(0);
        };
        if !dir.try_exists()? {
            return Ok(0);
        }
        let mut count = 0;
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            if entry.file_type()?.is_file() && entry.path().extension().is_some_and(|e| e == "json")
            {
                count += 1;
            }
        }
        Ok(count)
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
