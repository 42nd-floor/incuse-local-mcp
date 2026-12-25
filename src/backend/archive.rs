use super::{Snapshot, Space};
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OpenFlags};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs::File,
    io::{self, Read, Write},
    path::Path,
    time::SystemTime,
};
use uuid::Uuid;
use zip::{CompressionMethod, ZipArchive};

const MAX_JSON: u64 = 16 * 1024 * 1024;
#[derive(Deserialize)]
struct Manifest {
    app: String,
    format: String,
    version: u32,
    #[serde(rename = "createdAt")]
    created_at: Option<String>,
    books: Vec<Book>,
    preferences: Option<Descriptor>,
}
#[derive(Deserialize)]
struct Descriptor {
    schema: u32,
    sha256: String,
}
#[derive(Deserialize)]
struct Book {
    uuid: String,
    name: String,
    #[serde(flatten)]
    descriptor: Descriptor,
}

fn extract(zip: &mut ZipArchive<File>, name: &str, mut out: impl Write, limit: u64) -> Result<()> {
    let file = zip.by_name(name)?;
    let size = file.size();
    ensure!(size <= limit, "oversized member");
    ensure!(
        io::copy(&mut file.take(size + 1), &mut out)? == size,
        "wrong ZIP length"
    );
    Ok(())
}
fn check(mut data: impl Read, desc: &Descriptor) -> Result<()> {
    let mut hash = Sha256::new();
    io::copy(&mut data, &mut hash)?;
    ensure!(
        desc.schema == 1
            && desc
                .sha256
                .eq_ignore_ascii_case(&format!("{:x}", hash.finalize())),
        "invalid schema or SHA-256"
    );
    Ok(())
}
fn open(path: &Path, id: String) -> Result<Space> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON; PRAGMA temp_store=MEMORY;")?;
    for (key, value) in [("application_id", 0x50464d44), ("user_version", 1)] {
        ensure!(
            db.pragma_query_value(None, key, |r| r.get::<_, i64>(0))? == value,
            "invalid PFMD/1 {key}"
        );
    }
    let tables = db
        .prepare("SELECT name FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%'")?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<HashSet<_>>>()?;
    let expected = [
        "accounts",
        "categories",
        "tags",
        "id_sequences",
        "schedules",
        "transactions",
        "postings",
        "transaction_tags",
        "book_meta",
        "account_meta",
        "category_meta",
        "entry_templates",
        "csv_import_schemas",
        "operation_receipts",
        "daily_fx_rates",
        "fx_sync_coverage",
    ];
    ensure!(
        tables.len() == expected.len() && expected.iter().all(|n| tables.contains(*n)),
        "unsupported PFMD layout"
    );
    // Earlier prototypes reused the header with different timestamp and account layouts.
    for query in [
        "SELECT executed_at, executed_tz_offset_min, scheduled_at, scheduled_tz_offset_min,
                type, status, effective_day, schedule_id, note FROM transactions",
        "SELECT iana_zone FROM schedules",
        "SELECT icon_name, color, reporting_currency FROM book_meta",
        "SELECT name, type, currency_code, decimals, is_archived, include_in_total FROM accounts",
        "SELECT name, type, parent_id, is_archived FROM categories",
        "SELECT transaction_id, account_id, category_id, amount FROM postings",
        "SELECT date_int, currency_code, rate_text FROM daily_fx_rates",
    ] {
        db.prepare(query)?;
    }
    ensure!(
        db.query_row("PRAGMA quick_check(1)", [], |r| r.get::<_, String>(0))? == "ok",
        "damaged SQLite snapshot"
    );
    let name = db.query_row(
        "SELECT book_name FROM book_meta WHERE singleton=1",
        [],
        |row| row.get(0),
    )?;
    Ok(Space {
        id,
        name,
        db,
        references: Default::default(),
    })
}
fn manifest(zip: &mut ZipArchive<File>) -> Result<Manifest> {
    let mut bytes = Vec::new();
    extract(zip, "manifest.json", &mut bytes, MAX_JSON)?;
    let manifest: Manifest = serde_json::from_slice(&bytes)?;
    ensure!(
        manifest.app == "PFM"
            && manifest.format == "pfmd"
            && manifest.version == 1
            && !manifest.books.is_empty(),
        "expected PFM pfmd v1"
    );
    Ok(manifest)
}
fn created(manifest: &Manifest) -> Option<DateTime<Utc>> {
    let text = manifest.created_at.as_deref()?;
    Some(DateTime::parse_from_rfc3339(text).ok()?.into())
}
/// Creation time and Space names a backup claims. Only `stage` verifies the books themselves.
pub(super) fn peek(path: &Path, modified: SystemTime) -> Result<(DateTime<Utc>, Vec<String>)> {
    let manifest = manifest(&mut ZipArchive::new(File::open(path)?)?)?;
    Ok((
        created(&manifest).unwrap_or_else(|| modified.into()),
        manifest.books.into_iter().map(|b| b.name).collect(),
    ))
}
fn books(file: File, root: &Path) -> Result<(Option<DateTime<Utc>>, Vec<Space>)> {
    let mut zip = ZipArchive::new(file)?;
    ensure!(!zip.has_overlapping_entries()?, "overlapping ZIP members");
    let mut total = 0u128;
    let mut names = HashSet::new();
    for i in 0..zip.len() {
        let f = zip.by_index_raw(i)?;
        total += u128::from(f.size());
        ensure!(total <= 2 << 30, "ZIP exceeds 2 GiB");
        ensure!(
            names.insert(f.name()?.into_owned())
                && !f.is_symlink()
                && !f.encrypted()
                && matches!(
                    f.compression(),
                    CompressionMethod::Stored | CompressionMethod::Deflated
                )
                && f.size() <= f.compressed_size().saturating_mul(1000),
            "unsafe ZIP member or compression ratio"
        );
    }
    let manifest = manifest(&mut zip)?;
    let created = created(&manifest);
    ensure!(
        zip.len() == 1 + manifest.books.len() + usize::from(manifest.preferences.is_some()),
        "unexpected ZIP contents"
    );
    if let Some(desc) = manifest.preferences {
        let mut bytes = Vec::new();
        extract(&mut zip, "preferences.json", &mut bytes, MAX_JSON)?;
        check(bytes.as_slice(), &desc)?;
        ensure!(
            serde_json::from_slice::<serde_json::Value>(&bytes)?.is_object(),
            "invalid preferences"
        );
    }
    let mut spaces = vec![];
    for book in manifest.books {
        let id = Uuid::parse_str(&book.uuid)?.to_string();
        ensure!(id == book.uuid, "noncanonical book UUID");
        let name = format!("book_{id}.sqlite");
        let dest = root.join(&name);
        extract(&mut zip, &name, File::create_new(&dest)?, 2 << 30)?;
        check(File::open(&dest)?, &book.descriptor)?;
        let space = open(&dest, id)?;
        ensure!(space.name == book.name, "manifest name mismatch");
        spaces.push(space);
    }
    Ok((created, spaces))
}
pub(super) fn stage(path: &Path, modified: SystemTime) -> Result<Snapshot> {
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::{fs::Permissions, os::unix::fs::PermissionsExt};
        builder.permissions(Permissions::from_mode(0o700));
    }
    let temp = builder.prefix("incuse-").tempdir()?;
    let (created, spaces) = match path
        .extension()
        .and_then(|s| s.to_str())
        .context("missing extension")?
        .to_ascii_lowercase()
        .as_str()
    {
        "zip" => books(File::open(path)?, temp.path())?,
        "sqlite" => {
            for suffix in ["-wal", "-journal"] {
                let mut side = path.as_os_str().to_owned();
                side.push(suffix);
                ensure!(
                    !Path::new(&side).try_exists()?,
                    "export a standalone SQLite snapshot first"
                );
            }
            let dest = temp.path().join("snapshot.sqlite");
            io::copy(&mut File::open(path)?, &mut File::create_new(&dest)?)?;
            let id = path
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(|s| s.strip_prefix("book_"))
                .and_then(|s| Uuid::parse_str(s).ok())
                .map_or_else(|| "file".into(), |u| u.to_string());
            (None, vec![open(&dest, id)?])
        }
        _ => anyhow::bail!("expected .zip or .sqlite"),
    };
    Ok(Snapshot {
        path: path.into(),
        modified,
        created: created.unwrap_or_else(|| modified.into()),
        spaces,
        _staging: temp,
    })
}
