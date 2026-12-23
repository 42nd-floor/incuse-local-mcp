use chrono::DateTime;
use incuse_local_mcp::{backend::FilesystemBackend, mcp::Server};
use serde_json::Value;
use std::collections::HashMap;
use uuid::Uuid;

#[test]
fn all_swift_reads() {
    let backend = FilesystemBackend::new(
        ".".into(),
        Some("tests/fixtures/PFM-sample-backup.zip".into()),
        None,
        None,
    )
    .unwrap();
    let server = Server {
        backend: &backend,
        space: None,
    };
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/golden_reads.json")).unwrap();
    let mut refs = HashMap::new();
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let mut expected = case["expected"].clone();
        let mut actual = server
            .call(
                name,
                &case["arguments"],
                DateTime::parse_from_rfc3339("2026-12-23T12:00:00Z")
                    .unwrap()
                    .into(),
            )
            .unwrap();
        if name == "history_search" {
            for (i, row) in actual["entries"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .enumerate()
            {
                let id = row
                    .as_object_mut()
                    .unwrap()
                    .remove("entryId")
                    .unwrap()
                    .as_i64()
                    .unwrap();
                assert!(id > 0);
                if let Some(value) = row.get_mut("entry_reference") {
                    let swift = &mut expected["entries"][i]["entry_reference"];
                    for r in [&*value, &*swift] {
                        Uuid::parse_str(r.as_str().unwrap().strip_prefix("entry_").unwrap())
                            .unwrap();
                    }
                    let pair = (id, value.to_string());
                    assert_eq!(
                        refs.entry(swift.to_string())
                            .or_insert_with(|| pair.clone()),
                        &pair
                    );
                    *value = swift.clone();
                }
            }
        }
        assert_eq!(actual, expected, "{name} {}", case["arguments"]);
    }
}
