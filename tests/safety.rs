use chrono::{DateTime, Local};
use incuse_local_mcp::{
    backend::{FilesystemBackend, SyncBackend},
    mcp::Server,
};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    fs,
    io::{Cursor, Read, Write},
    path::Path,
};
use uuid::Uuid;
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

const ZIP: &[u8] = include_bytes!("fixtures/PFM-sample-backup.zip");
fn fixture() -> (String, Vec<u8>, Value) {
    let mut z = ZipArchive::new(Cursor::new(ZIP)).unwrap();
    let m: Value = serde_json::from_reader(z.by_name("manifest.json").unwrap()).unwrap();
    let path = format!("book_{}.sqlite", m["books"][0]["uuid"].as_str().unwrap());
    let mut data = vec![];
    z.by_name(&path).unwrap().read_to_end(&mut data).unwrap();
    (path, data, m)
}
fn file_backend(path: &Path, out: Option<&Path>) -> FilesystemBackend {
    FilesystemBackend::new(".".into(), Some(path.into()), None, out.map(Path::to_owned)).unwrap()
}
#[test]
fn rejects_bad_identity_hash_version_and_bomb() {
    let temp = tempfile::tempdir().unwrap();
    let (name, data, m) = fixture();
    let path = temp.path().join("bad.zip");
    for key in [
        "app",
        "version",
        "format",
        "sha256",
        "schema",
        "bomb",
        "preferences",
    ] {
        let mut bad = m.clone();
        match key {
            "sha256" => bad["books"][0][key] = json!("0".repeat(64)),
            "schema" => bad["books"][0][key] = json!(2),
            "version" => bad[key] = json!(2),
            "bomb" => (),
            "preferences" => bad[key] = json!({"schema":1,"sha256":"bad"}),
            _ => bad[key] = json!("unknown"),
        }
        let mut z = ZipWriter::new(fs::File::create(&path).unwrap());
        let opts =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        z.start_file("manifest.json", opts).unwrap();
        z.write_all(&serde_json::to_vec(&bad).unwrap()).unwrap();
        z.start_file(&name, opts).unwrap();
        if key == "bomb" {
            z.write_all(&vec![0; 4 * 1024 * 1024]).unwrap();
        } else {
            z.write_all(&data).unwrap();
        }
        z.finish().unwrap();
        let e = file_backend(&path, None).latest_source().err().unwrap();
        if key == "bomb" {
            assert!(format!("{e:#}").contains("ratio"));
        }
    }
    let path = temp.path().join(name);
    for offset in [60, 68] {
        let mut bytes = data.clone();
        bytes[offset..offset + 4].fill(0);
        fs::write(&path, bytes).unwrap();
        assert!(file_backend(&path, None).latest_source().is_err());
    }
}
#[test]
fn rejects_invalid_mutations_without_publishing() {
    let tmp = tempfile::tempdir().unwrap();
    let backend = file_backend(
        Path::new("tests/fixtures/PFM-sample-backup.zip"),
        Some(tmp.path()),
    );
    let s = Server {
        backend: &backend,
        space: None,
    };
    let base = json!({"kind":"expense","amount":"12.34","account":1,"category":5,"occurredAt":"2026-12-23T12:00:00Z"});
    for (key, value) in [
        ("amount", json!("12.345")),
        ("account", json!(99)),
        ("category", json!(11)),
        ("tags", json!(["absent"])),
        ("currency", json!("JPY")),
        ("occurredAt", json!("2026-02-31T12:00:00Z")),
        ("tzOffsetMin", json!(-1081)),
        ("person", json!(1)),
        ("kind", json!("transfer")),
        ("note", json!("x".repeat(262144))),
    ] {
        let mut invalid = base.clone();
        invalid[key] = value;
        assert!(
            s.call(
                "propose_create",
                &json!({"items":[base,invalid]}),
                Local::now()
            )
            .is_err(),
            "{key}"
        );
    }
    for ids in [
        vec![7, 7],
        vec![7, 18],
        vec![7, 42],
        vec![7, 999],
        vec![],
        (1..202).collect(),
    ] {
        assert!(
            s.call(
                "propose_bulk_edit",
                &json!({"entryIds":ids,"patch":{"account":"Cash"}}),
                Local::now()
            )
            .is_err()
        );
    }
    for patch in [
        json!({}),
        json!({"category":"Salary"}),
        json!({"account":"Travel"}),
        json!({"amount":"0.001"}),
        json!({"addTags":["Work"],"removeTags":["work"]}),
    ] {
        assert!(
            s.call(
                "propose_edit",
                &json!({"entryId":7,"patch":patch}),
                Local::now()
            )
            .is_err()
        );
    }
    assert_eq!(tmp.path().read_dir().unwrap().count(), 0);
    let source = file_backend(Path::new("tests/fixtures/PFM-sample-backup.zip"), None);
    assert!(source.write_proposal(Uuid::new_v4(), b"{}").is_err());
}
#[test]
fn accepts_all_kinds_and_pending_edit() {
    let tmp = tempfile::tempdir().unwrap();
    let backend = file_backend(
        Path::new("tests/fixtures/PFM-sample-backup.zip"),
        Some(tmp.path()),
    );
    let s = Server {
        backend: &backend,
        space: None,
    };
    let mut items = vec![];
    for kind in [
        "expense", "income", "refund", "transfer", "lend", "borrow", "repay", "collect",
    ] {
        let mut item = json!({"kind":kind,"account":"Everyday","amountMinor":1200,"occurredAt":"2026-12-23T12:00:00+01:00"});
        match kind {
            "expense" | "refund" => item["category"] = json!("Coffee"),
            "income" => item["category"] = json!("Salary"),
            "transfer" => {
                item["toAccount"] = json!("Savings");
                item["toAmount"] = json!("2.79");
            }
            _ => item["person"] = json!("Jordan"),
        }
        items.push(item);
    }
    s.call("propose_create", &json!({"items":items}), Local::now())
        .unwrap();
    let r = s
        .call(
            "propose_edit",
            &json!({"entryId":51,"patch":{"amount":"12.34","addTags":["Work"]}}),
            Local::now(),
        )
        .unwrap();
    let file = tmp
        .path()
        .join(format!("mcp-{}.json", r["envelopeId"].as_str().unwrap()));
    let edit: Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
    assert_eq!(edit["edit"]["expectedBefore"]["status"], 1);
    assert_eq!(edit["edit"]["patch"]["amountMinor"], 1234);
}
#[test]
fn standalone_adjustments_refund_and_seven_day_pair() {
    let tmp = tempfile::tempdir().unwrap();
    let (name, data, _) = fixture();
    let path = tmp.path().join(name);
    fs::write(&path, data).unwrap();
    {
        let db = Connection::open(&path).unwrap();
        db.execute_batch("DELETE FROM transactions; DELETE FROM postings; DELETE FROM daily_fx_rates;
 INSERT INTO daily_fx_rates VALUES (20261201,'EUR','1.25'),(20261201,'PLN','0.25'),(20261207,'EUR','9');
 INSERT INTO transactions(id,type,status,effective_day,executed_at,executed_tz_offset_min) VALUES
 (101,0,0,20261208,1796738400000,0),(102,1,0,20261208,1796738400000,0),
 (103,2,0,20261208,1796738400000,0),(104,2,0,20261208,1796738400000,0),
 (105,1,0,20261208,1796738400000,0),(106,1,0,20261209,1796824800000,0);
 INSERT INTO postings VALUES (101,101,1,NULL,5000),(102,102,1,NULL,-600),(103,103,1,NULL,150),
 (104,104,1,5,50),(105,105,3,5,-100),(106,106,3,5,-100);").unwrap();
    }
    let before = fs::read(&path).unwrap();
    let backend = file_backend(&path, None);
    let s = Server {
        backend: &backend,
        space: None,
    };
    let now = DateTime::parse_from_rfc3339("2026-12-23T12:00:00Z")
        .unwrap()
        .into();
    let totals = |start: &str, end: &str| {
        s.call("period_totals", &json!({"from":start,"through":end}), now)
            .unwrap()
    };
    let values = totals("2026-12-08", "2026-12-08");
    assert_eq!(values["earned"]["amount"], "1.5");
    assert_eq!(values["spent"]["amount"], "10.5");
    assert_eq!(values["net"]["amount"], "-9");
    assert_eq!(
        totals("2026-12-09", "2026-12-09")["spent"],
        json!({"incomplete":true,"amount":null})
    );
    assert_eq!(
        totals("2026-12-08", "2026-12-09")["spent"],
        json!({"incomplete":true,"amount":"10.5"})
    );
    let balances = s.call("account_balances", &json!({}), now).unwrap();
    assert_eq!(balances["accounts"][0]["balance"]["amount"], "46");
    assert_eq!(before, fs::read(path).unwrap());
}
