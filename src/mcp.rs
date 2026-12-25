use crate::{
    NAME, VERSION,
    backend::{SyncBackend, SyncReport},
    ledger::Ledger,
    proposal,
};
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Local, SecondsFormat};
use serde_json::{Value, json};
use std::io::{self, BufRead, Read, Write};

fn catalog(writable: bool) -> Value {
    let mut tools = vec![];
    let mut add = |name: &str, description: &str, fields: &str| {
        let read = !name.starts_with("propose");
        if !read && !writable {
            return;
        }
        let mut props = json!({});
        let mut required = vec![];
        if !matches!(name, "list_spaces" | "list_sync_sources") {
            props["space"] = json!({"type":"string"});
        }
        for field in fields.split_whitespace() {
            let key = field.trim_end_matches('?');
            if key == field {
                required.push(key)
            }
            props[key] = match key {
                "limit" => json!({"type":"integer","minimum":1,"maximum":12}),
                "before" if name == "net_worth_series" => {
                    json!({"type":"array","items":{"type":"string"},"minItems":1,"maxItems":12})
                }
                "entryId" => json!({"type":"integer"}),
                "entryIds" => {
                    json!({"type":"array","items":{"type":"integer"},"minItems":1,"maxItems":200})
                }
                "items" => {
                    json!({"type":"array","minItems":1,"maxItems":50,"items":{
                        "type":"object","required":["kind","occurredAt"],
                        "properties":{
                            "kind":{"enum":["expense","income","refund","transfer","lend","borrow","repay","collect"]},
                            "account":{"type":["integer","string"]},"amount":{"type":["number","string"]},
                            "occurredAt":{"type":"string"}
                        }
                    }})
                }
                "patch" => json!({"type":"object"}),
                _ => json!({"type":"string"}),
            };
        }
        let mut schema = json!({"type":"object","properties":props});
        if !required.is_empty() {
            schema["required"] = json!(required);
        }
        tools.push(json!({"name":name,"description":description,"inputSchema":schema,
 "annotations":{"readOnlyHint":read,"destructiveHint":false,"idempotentHint":read,"openWorldHint":false}}));
    };
    add("list_spaces", "Space names and IDs", "");
    add(
        "list_sync_sources",
        "Sync folders, active one, backup times",
        "",
    );
    add("space_overview", "Space and balances", "");
    add(
        "account_balances",
        "Assets before ISO timestamp",
        "before? limit?",
    );
    add(
        "period_totals",
        "Booked flows, inclusive YYYY-MM-DD",
        "from through",
    );
    add(
        "spending_by_category",
        "Root spending by day range",
        "from through limit?",
    );
    add(
        "history_search",
        "Find entry IDs by text",
        "from through query limit?",
    );
    add("loan_balances", "Outstanding loans", "");
    add("net_worth_series", "Assets before ISO timestamps", "before");
    add(
        "propose_create",
        "Draft with account, amount, ISO occurredAt, category/toAccount/person, tags, note",
        "items",
    );
    add(
        "propose_edit",
        "Draft amount, note, occurredAt or bulk fields",
        "entryId patch",
    );
    add(
        "propose_bulk_edit",
        "Draft category, account, addTags, removeTags",
        "entryIds patch",
    );
    json!({"tools":tools})
}

fn sync_sources(report: &SyncReport) -> Value {
    let sources: Vec<_> = report
        .sources
        .iter()
        .map(|s| {
            json!({
                "provider": s.provider,
                "folder": s.label,
                "active": s.active,
                "latestBackup": s.latest.as_ref().map(|b| json!({
                    "file": b.file,
                    "createdAt": b.created.to_rfc3339_opts(SecondsFormat::Secs, true),
                    "spaces": b.spaces
                })),
                "unreadableNewerFiles": s.skipped,
                "pendingProposals": s.pending
            })
        })
        .collect();
    json!({"setting":report.setting,"sources":sources,"problem":report.problem})
}

pub struct Server<'a> {
    pub backend: &'a dyn SyncBackend,
    pub space: Option<String>,
}
impl Server<'_> {
    pub fn call(&self, name: &str, args: &Value, now: DateTime<Local>) -> Result<Value> {
        let tools = catalog(self.backend.proposals_enabled());
        let tool = tools["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == name)
            .context("unknown or disabled tool")?;
        let schema = &tool["inputSchema"];
        for (k, v) in args.as_object().context("expected object arguments")? {
            let valid = match schema["properties"][k]["type"].as_str() {
                Some("string") => v.is_string(),
                Some("integer") => v.is_i64(),
                Some("array") => v.is_array(),
                Some("object") => v.is_object(),
                _ => false,
            };
            ensure!(valid, "unexpected or invalid parameter {k}");
        }
        // Answers without a usable backup too, because that is when people ask.
        if name == "list_sync_sources" {
            return Ok(sync_sources(&self.backend.sources()));
        }
        let source = self.backend.latest_source()?;
        if name == "list_spaces" {
            return Ok(Value::Array(
                source
                    .spaces
                    .iter()
                    .map(|s| json!({"name":s.name,"id":s.id}))
                    .collect(),
            ));
        }
        let selector = args["space"].as_str().or(self.space.as_deref());
        let mut spaces = source
            .spaces
            .iter()
            .filter(|s| selector.is_none_or(|k| k == s.name || s.id.eq_ignore_ascii_case(k)));
        let space = spaces.next().context("unknown Space, call list_spaces")?;
        ensure!(
            selector.is_none() || spaces.next().is_none(),
            "ambiguous Space, use UUID"
        );
        if name.starts_with("propose") {
            proposal::propose(self.backend, space, name, args)
        } else {
            Ledger::new(space, now)?.read(name, args)
        }
    }

    pub fn handle(&self, data: &[u8]) -> Option<Value> {
        let error = |id: &Value, code: i32, message: &str| {
            Some(json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}}))
        };
        let Ok(v) = serde_json::from_slice::<Value>(data) else {
            return error(&Value::Null, -32700, "Parse error");
        };
        if v["jsonrpc"] != "2.0"
            || !v["method"].is_string()
            || !matches!(v["id"], Value::String(_) | Value::Number(_) | Value::Null)
        {
            return error(&Value::Null, -32600, "Invalid request");
        }
        let id = v.get("id")?;
        let empty = json!({});
        let params = v.get("params").unwrap_or(&empty);
        if !params.is_object() {
            return error(id, -32602, "Invalid params");
        }
        let result = match v["method"].as_str()? {
            "initialize" => {
                json!({"protocolVersion":if params["protocolVersion"]=="2024-11-05"{"2024-11-05"}else{"2025-03-26"},
 "capabilities":{"tools":{}},"serverInfo":{"name":NAME,"version":VERSION}})
            }
            "ping" => empty,
            "tools/list" => catalog(self.backend.proposals_enabled()),
            "tools/call" => {
                let Some(name) = params["name"].as_str() else {
                    return error(id, -32602, "Missing tool name");
                };
                match self.call(
                    name,
                    params.get("arguments").unwrap_or(&empty),
                    Local::now(),
                ) {
                    Ok(value) => json!({"content":[{"type":"text","text":value.to_string()}]}),
                    Err(e) => {
                        json!({"isError":true,"content":[{"type":"text","text":format!("{e:#}")}]})
                    }
                }
            }
            _ => return error(id, -32601, "Method not found"),
        };
        Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
    }
    pub fn run(&self) -> Result<()> {
        let mut input = io::stdin().lock();
        let mut out = io::stdout().lock();
        const MAX: u64 = 1024 * 1024;
        let mut data = vec![];
        loop {
            data.clear();
            if input.by_ref().take(MAX + 1).read_until(b'\n', &mut data)? == 0 {
                break;
            }
            ensure!(data.len() <= MAX as usize, "oversized frame");
            if data.trim_ascii().is_empty() {
                continue;
            }
            let framed = data
                .get(..15)
                .is_some_and(|s| s.eq_ignore_ascii_case(b"content-length:"));
            if framed {
                let len = std::str::from_utf8(&data[15..])?.trim().parse::<usize>()?;
                ensure!((1..=MAX as usize).contains(&len), "invalid frame size");
                for n in 0..=8 {
                    data.clear();
                    ensure!(
                        input.by_ref().take(8193).read_until(b'\n', &mut data)? > 0
                            && data.len() <= 8192,
                        "invalid header"
                    );
                    if data.trim_ascii().is_empty() {
                        break;
                    }
                    ensure!(n < 8, "too many headers");
                }
                data.resize(len, 0);
                input.read_exact(&mut data)?;
            }
            if let Some(reply) = self.handle(&data) {
                let bytes = serde_json::to_vec(&reply)?;
                if framed {
                    write!(out, "Content-Length: {}\r\n\r\n", bytes.len())?;
                }
                out.write_all(&bytes)?;
                if !framed {
                    out.write_all(b"\n")?;
                }
                out.flush()?;
            }
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::FilesystemBackend;
    #[test]
    fn catalog_budget() {
        for (enabled, count) in [(false, 9), (true, 12)] {
            let c = catalog(enabled);
            assert_eq!(c["tools"].as_array().unwrap().len(), count);
            let n = c.to_string().len();
            println!("{count} tools: {n} bytes");
            assert!(n <= 4200);
        }
    }
    #[test]
    fn protocol() {
        let tmp = tempfile::tempdir().unwrap();
        let backend = FilesystemBackend::new(
            tmp.path().into(),
            Some("tests/fixtures/PFM-sample-backup.zip".into()),
            None,
            Some(tmp.path().into()),
        )
        .unwrap();
        let server = Server {
            backend: &backend,
            space: None,
        };
        let send = |method: &str, params: Value| {
            server
                .handle(
                    json!({"jsonrpc":"2.0","id":1,"method":method,"params":params})
                        .to_string()
                        .as_bytes(),
                )
                .unwrap()
        };
        assert!(
            server
                .handle(br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
                .is_none()
        );
        for v in ["2024-11-05", "2025-03-26"] {
            assert_eq!(
                send("initialize", json!({"protocolVersion":v}))["result"]["protocolVersion"],
                v
            );
        }
        assert_eq!(send("ping", json!({}))["result"], json!({}));
        assert_eq!(send("tools/list", json!({}))["result"], catalog(true));
        for name in ["unknown", "period_totals"] {
            assert_eq!(
                send("tools/call", json!({"name":name}))["result"]["isError"],
                true
            );
        }
        assert!(
            send("tools/call", json!({"name":"list_spaces"}))["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("Sample book")
        );
        assert!(
            send(
                "tools/call",
                json!({"name":"propose_edit","arguments":{"entryId":7,"patch":{"note":"test"}}})
            )["result"]["isError"]
                .is_null()
        );
        assert_eq!(backend.pending_proposals_count().unwrap(), 1);
    }
}
