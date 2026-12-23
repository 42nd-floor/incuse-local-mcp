use crate::{
    NAME, VERSION,
    backend::{Space, SyncBackend},
    ledger::instant,
    money::minor,
};
use anyhow::{Context, Result, bail, ensure};
use chrono::{SecondsFormat, Utc};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Item {
    kind: String,
    #[serde(alias = "accountId")]
    account: Value,
    amount: Option<Value>,
    amount_minor: Option<i64>,
    currency: Option<String>,
    #[serde(alias = "toAccountId")]
    to_account: Option<Value>,
    to_amount: Option<Value>,
    to_amount_minor: Option<i64>,
    to_currency: Option<String>,
    #[serde(alias = "categoryId", alias = "categoryPath")]
    category: Option<Value>,
    #[serde(alias = "personAccountId", alias = "personName")]
    person: Option<Value>,
    #[serde(default)]
    tags: Vec<String>,
    note: Option<String>,
    occurred_at: String,
    tz_offset_min: Option<i32>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Patch {
    amount: Option<Value>,
    amount_minor: Option<i64>,
    #[serde(alias = "accountId")]
    account: Option<Value>,
    #[serde(alias = "categoryId", alias = "categoryPath")]
    category: Option<Value>,
    #[serde(default)]
    clear_category: bool,
    #[serde(default)]
    add_tags: Vec<String>,
    #[serde(default)]
    remove_tags: Vec<String>,
    note: Option<String>,
    occurred_at: Option<String>,
    tz_offset_min: Option<i32>,
}
struct Account {
    id: i64,
    name: String,
    currency: String,
    scale: u32,
}
fn account(db: &Connection, v: &Value, person: bool) -> Result<Account> {
    let mut q = db.prepare(
        "SELECT id,name,currency_code,decimals FROM accounts WHERE type=?1 AND is_archived=0 AND (id=?2 OR name=?3)",
    )?;
    let mut rows = q.query(rusqlite::params![person, v.as_i64(), v.as_str()])?;
    let row = rows.next()?.context(if person {
        "unknown counterparty, supply person name or ID"
    } else {
        "unknown active asset account, supply name or ID"
    })?;
    let a = Account {
        id: row.get(0)?,
        name: row.get(1)?,
        currency: row.get(2)?,
        scale: row.get(3)?,
    };
    ensure!(rows.next()?.is_none(), "ambiguous account, supply ID");
    Ok(a)
}
fn category(db: &Connection, v: &Value) -> Result<(i64, String, i32)> {
    let mut q = db.prepare(
        "SELECT c.id,coalesce(p.name || ' > ','') || c.name AS path,c.type
         FROM categories c LEFT JOIN categories p ON p.id=c.parent_id WHERE c.is_archived=0 AND coalesce(p.is_archived,0)=0
         AND (c.id=?1 OR path=?2 OR c.name=?2)",
    )?;
    let mut rows = q.query(rusqlite::params![v.as_i64(), v.as_str()])?;
    let r = rows
        .next()?
        .context("unknown active category, use ID or Parent > Child")?;
    let c = (r.get(0)?, r.get(1)?, r.get(2)?);
    ensure!(rows.next()?.is_none(), "ambiguous category, use ID");
    Ok(c)
}
fn tags(db: &Connection, input: &[String], remove: bool) -> Result<Vec<String>> {
    let mut q =
        db.prepare("SELECT name FROM tags WHERE name=?1 COLLATE NOCASE AND (is_archived=0 OR ?2)")?;
    let mut names = vec![];
    for tag in input {
        let name: String = q
            .query_row((tag, remove), |r| r.get(0))
            .with_context(|| format!("unknown tag: {tag}"))?;
        ensure!(!names.contains(&name), "duplicate tag");
        names.push(name);
    }
    Ok(names)
}
fn amount(decimal: Option<&Value>, units: Option<i64>, places: u32) -> Result<i64> {
    let n = match (decimal, units) {
        (Some(Value::String(s)), None) => minor(s, places)?,
        (Some(Value::Number(s)), None) => minor(&s.to_string(), places)?,
        (None, Some(n)) => n,
        _ => bail!("supply exactly one amount (decimal) or amountMinor (integer)"),
    };
    ensure!(n > 0, "use a positive magnitude");
    Ok(n)
}
fn offset(time: &str, given: Option<i32>) -> Result<i32> {
    let minutes = instant(time)?.offset().local_minus_utc() / 60;
    ensure!(
        given.is_none_or(|v| v == minutes),
        "tzOffsetMin must match occurredAt"
    );
    Ok(minutes)
}
fn check_currency(expected: Option<&str>, a: &Account) -> Result<()> {
    ensure!(
        expected.is_none_or(|s| s == a.currency),
        "account currency is {}",
        a.currency
    );
    Ok(())
}
fn create(db: &Connection, i: Item, index: usize) -> Result<Value> {
    let a = account(db, &i.account, false)?;
    check_currency(i.currency.as_deref(), &a)?;
    let n = amount(i.amount.as_ref(), i.amount_minor, a.scale)?;
    let cat = i.category.as_ref().map(|v| category(db, v)).transpose()?;
    let loan = matches!(i.kind.as_str(), "lend" | "borrow" | "collect" | "repay");
    let transfer = i.kind == "transfer";
    ensure!(
        i.to_account.is_some() == transfer,
        "only transfers require toAccount"
    );
    ensure!(
        i.person.is_some() == loan,
        "only loan movements require person"
    );
    ensure!(
        transfer
            || loan
            || (i.to_currency.is_none() && i.to_amount.is_none() && i.to_amount_minor.is_none()),
        "destination amounts require a transfer or loan"
    );
    match i.kind.as_str() {
        "expense" | "income" | "refund" => ensure!(
            cat.as_ref()
                .is_some_and(|c| c.2 == i32::from(i.kind == "income")),
            "provide a matching category (refund uses expense)"
        ),
        _ if transfer || loan => {
            ensure!(cat.is_none(), "transfer and loan categories must be absent")
        }
        _ => bail!("unknown transaction kind"),
    }
    let person = i
        .person
        .as_ref()
        .map(|v| account(db, v, true))
        .transpose()?;
    let dest = i
        .to_account
        .as_ref()
        .map(|v| account(db, v, false))
        .transpose()?;
    let mut to = None;
    if let Some(b) = dest.as_ref().or(person.as_ref()) {
        ensure!(b.id != a.id, "choose different transfer accounts");
        check_currency(i.to_currency.as_deref(), b)?;
        let same = a.currency == b.currency;
        let value = if same && i.to_amount.is_none() && i.to_amount_minor.is_none() {
            rescale(n, a.scale, b.scale)?
        } else {
            amount(i.to_amount.as_ref(), i.to_amount_minor, b.scale)
                .context("provide a destination amount")?
        };
        ensure!(
            !same || value == rescale(n, a.scale, b.scale)?,
            "same-currency transfer must balance"
        );
        if transfer || !same || a.scale != b.scale {
            to = Some(value);
        }
    }
    Ok(json!({
        "clientRef": index.to_string(),
        "kind": i.kind,
        "amountMinor": n,
        "currency": a.currency,
        "accountId": a.id,
        "accountName": a.name,
        "toAccountId": dest.as_ref().map(|b| b.id),
        "toAccountName": dest.as_ref().map(|b| &b.name),
        "toAmountMinor": to,
        "toCurrency": dest.as_ref().map(|b| &b.currency),
        "categoryId": cat.as_ref().map(|c| c.0),
        "categoryPath": cat.as_ref().map(|c| &c.1),
        "personAccountId": person.as_ref().map(|b| b.id),
        "personName": person.as_ref().map(|b| &b.name),
        "tags": tags(db,&i.tags,false)?,
        "note": i.note,
        "occurredAt": i.occurred_at,
        "tzOffsetMin": offset(&i.occurred_at,i.tz_offset_min)?
    }))
}
fn rescale(n: i64, from: u32, to: u32) -> Result<i64> {
    ensure!(from <= 18 && to <= 18, "invalid scale");
    let num = i128::from(n) * 10i128.pow(to);
    let den = 10i128.pow(from);
    ensure!(num % den == 0, "destination lacks precision");
    Ok((num / den).try_into()?)
}

fn edit(db: &Connection, ids: Vec<i64>, p: Patch, bulk: bool) -> Result<Value> {
    ensure!(
        (1..=200).contains(&ids.len()) && ids.iter().collect::<HashSet<_>>().len() == ids.len(),
        "provide 1..200 distinct entry IDs"
    );
    let add = tags(db, &p.add_tags, false)?;
    let remove = tags(db, &p.remove_tags, true)?;
    ensure!(
        !add.iter().any(|t| remove.contains(t)),
        "cannot both add and remove a tag"
    );
    let cat = p.category.as_ref().map(|v| category(db, v)).transpose()?;
    let dest = p
        .account
        .as_ref()
        .map(|v| account(db, v, false))
        .transpose()?;
    let financial = cat.is_some() || dest.is_some() || p.clear_category;
    let change_amount = p.amount.is_some() || p.amount_minor.is_some();
    let single = change_amount || p.note.is_some() || p.occurred_at.is_some() || p.clear_category;
    ensure!(
        !bulk || !single,
        "bulk patch accepts category, account, addTags or removeTags"
    );
    ensure!(
        single || financial || !add.is_empty() || !remove.is_empty(),
        "empty patch"
    );
    ensure!(
        !p.clear_category || cat.is_none(),
        "choose category or clearCategory"
    );
    ensure!(
        p.occurred_at.is_some() || p.tz_offset_min.is_none(),
        "tzOffsetMin requires occurredAt"
    );
    let tz = p
        .occurred_at
        .as_ref()
        .map(|s| offset(s, p.tz_offset_min))
        .transpose()?;
    let mut entries = vec![];
    let mut units = None;
    let mut q = db.prepare(
        "SELECT t.type,t.status,a.id,p.amount,a.currency_code,a.decimals,other.account_id,other.amount,
         c.id,coalesce(parent.name || ' > ','') || c.name,t.note,t.effective_day,a.type,c.type
         FROM transactions t JOIN postings p ON t.id=p.transaction_id JOIN accounts a ON p.account_id=a.id
         LEFT JOIN postings other ON other.transaction_id=t.id AND other.id<>p.id
         LEFT JOIN categories c ON c.id=p.category_id LEFT JOIN categories parent ON parent.id=c.parent_id
         WHERE t.id=? AND (t.type<>3 OR p.amount<0)",
    )?;
    let mut tag_query = db.prepare(
        "SELECT name FROM transaction_tags j JOIN tags g ON g.id=j.tag_id WHERE j.transaction_id=? ORDER BY g.name",
    )?;
    for id in ids {
        let mut rows = q.query([id])?;
        let r = rows
            .next()?
            .with_context(|| format!("unknown entry {id}, retry history_search"))?;
        let int = |i: usize| r.get::<_, i64>(i);
        let (ty, status, role) = (int(0)?, int(1)?, int(12)?);
        ensure!(matches!(status, 0 | 1), "entry {id} is skipped");
        ensure!(
            (matches!(ty, 1 | 2) && role == 0) || (!bulk && !financial && !change_amount),
            "entry {id} requires a regular asset expense or income for this patch"
        );
        ensure!(
            !(dest.is_some() || cat.is_some()) || r.get::<_, Option<i64>>(8)?.is_some(),
            "entry {id} is a balance correction and cannot be moved or recategorized"
        );
        if status == 0
            && let Some(s) = &p.occurred_at
        {
            ensure!(
                instant(s)?.with_timezone(&Utc) <= Utc::now(),
                "a booked entry cannot move into the future"
            );
        }
        let currency: String = r.get(4)?;
        let scale = r.get(5)?;
        if let Some(a) = &dest {
            ensure!(
                currency == a.currency && scale == a.scale,
                "entry {id} requires a {currency} account with matching precision"
            );
        }
        if let Some(c) = &cat {
            let direction = if ty == 2 && r.get::<_, Option<i64>>(13)? != Some(0) {
                1
            } else {
                0
            };
            ensure!(
                c.2 == direction,
                "category direction mismatch for entry {id}"
            );
        }
        if change_amount {
            let n = amount(p.amount.as_ref(), p.amount_minor, scale)?;
            // v1 patches carry magnitudes. Only expectedBefore contains signed postings.
            units = Some(n);
        }
        let names = tag_query
            .query_map([id], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let nullable = |i: usize| r.get::<_, Option<i64>>(i);
        let before = json!({
            "entryId": id,
            "txType": ty,
            "status": status,
            "accountId": int(2)?,
            "amountMinor": int(3)?,
            "currency": currency,
            "toAccountId": nullable(6)?,
            "toAmountMinor": nullable(7)?,
            "categoryId": nullable(8)?,
            "categoryPath": r.get::<_,Option<String>>(9)?,
            "tagNames": names,
            "note": r.get::<_,Option<String>>(10)?,
            "effectiveDay": int(11)?
        });
        ensure!(rows.next()?.is_none(), "ambiguous postings for entry {id}");
        entries.push(json!({"entryId":id,"expectedBefore":before}));
    }
    let mut patch = json!({
        "categoryId": cat.as_ref().map(|c| c.0),
        "categoryPath": cat.as_ref().map(|c| &c.1),
        "accountId": dest.map(|a|a.id),
        "addTags": add,
        "removeTags": remove
    });
    if bulk {
        return Ok(json!({"entries":entries,"patch":patch}));
    }
    patch["amountMinor"] = json!(units);
    patch["clearCategory"] = json!(p.clear_category);
    patch["note"] = json!(p.note);
    patch["occurredAt"] = json!(p.occurred_at);
    patch["tzOffsetMin"] = json!(tz);
    entries[0]["patch"] = patch;
    Ok(entries.remove(0))
}
pub fn propose(
    backend: &dyn SyncBackend,
    space: &Space,
    name: &str,
    args: &Value,
) -> Result<Value> {
    Uuid::parse_str(&space.id).context("use a ZIP or book_<uuid>.sqlite for proposals")?;
    let db = &space.db;
    let id = Uuid::new_v4();
    let mut envelope = json!({"schemaVersion":1,"envelopeId":id,"createdAt":Utc::now().to_rfc3339_opts(SecondsFormat::Secs,true),
 "producer":format!("{NAME}/{VERSION}"),"bookId":space.id,"bookName":space.name,"create":null,"edit":null,"bulkEdit":null});
    let (op, body) = match name {
        "propose_create" => {
            let items = args["items"]
                .as_array()
                .filter(|v| (1..=50).contains(&v.len()))
                .context("supply 1..50 items")?;
            let mut out = vec![];
            for (n, item) in items.iter().enumerate() {
                out.push(
                    create(db, serde_json::from_value(item.clone())?, n + 1)
                        .with_context(|| format!("item {}", n + 1))?,
                );
            }
            ("create", Value::Array(out))
        }
        "propose_edit" => (
            "edit",
            edit(
                db,
                vec![args["entryId"].as_i64().context("entryId required")?],
                serde_json::from_value(args["patch"].clone())?,
                false,
            )?,
        ),
        "propose_bulk_edit" => (
            "bulkEdit",
            edit(
                db,
                serde_json::from_value(args["entryIds"].clone())?,
                serde_json::from_value(args["patch"].clone())?,
                true,
            )?,
        ),
        _ => bail!("unknown proposal"),
    };
    envelope["operation"] = json!(op);
    envelope[op] = body;
    backend.write_proposal(id, &serde_json::to_vec(&envelope)?)?;
    Ok(json!({"envelopeId":id,"operation":op,"status":"proposed"}))
}
