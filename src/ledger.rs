use crate::{
    backend::Space,
    money::{Pricing, Total, day, key},
};
use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, Datelike, FixedOffset, Local, NaiveDate};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

pub fn instant(s: &str) -> Result<DateTime<FixedOffset>> {
    let t = DateTime::parse_from_rfc3339(s)?;
    ensure!(
        (1..=9999).contains(&t.year())
            && s.as_bytes().get(10) == Some(&b'T')
            && t.offset().local_minus_utc().abs() <= 18 * 3600
            && t.timestamp_subsec_nanos() < 1_000_000_000
            && s.split_once('.').is_none_or(|(_, f)| f
                .bytes()
                .take_while(u8::is_ascii_digit)
                .count()
                <= 3),
        "expected ISO timestamp with seconds and UTC offset"
    );
    Ok(t)
}
fn label(s: String) -> String {
    s.chars().take(80).collect()
}
fn fold(s: &str) -> String {
    s.to_lowercase()
        .replace('ł', "l")
        .nfkd()
        .filter(|c| !is_combining_mark(*c))
        .collect()
}
fn days(args: &Value) -> Result<[i32; 2]> {
    let date = |s: &str| -> Result<NaiveDate> {
        let text = args[s]
            .as_str()
            .context("supply from and through YYYY-MM-DD")?;
        let d = NaiveDate::parse_from_str(text, "%Y-%m-%d")?;
        ensure!(text.len() == 10 && d.year() > 0, "invalid day");
        Ok(d)
    };
    let (a, b) = (date("from")?, date("through")?);
    ensure!(
        (0..=3660).contains(&(b - a).num_days()),
        "expected inclusive range up to 3660 days"
    );
    Ok([key(a), key(b)])
}
pub struct Ledger<'a> {
    space: &'a Space,
    p: Pricing,
    now: DateTime<Local>,
}
impl<'a> Ledger<'a> {
    pub fn new(space: &'a Space, now: DateTime<Local>) -> Result<Self> {
        Ok(Self {
            space,
            p: Pricing::load(&space.db)?,
            now,
        })
    }
    pub fn read(&self, name: &str, args: &Value) -> Result<Value> {
        let limit = args
            .get("limit")
            .map_or(Some(8), Value::as_u64)
            .filter(|n| (1..=12).contains(n))
            .context("limit must be 1..12")? as usize;
        match name {
            "space_overview" => Ok(json!({
                "name": self.space.name,
                "id": self.space.id,
                "writable": false,
                "balances": self.balances(self.now,8,false,false)?
            })),
            "account_balances" => self.balances(
                match args.get("before") {
                    Some(s) => instant(s.as_str().context("expected timestamp")?)?.into(),
                    None => self.now,
                },
                limit,
                false,
                false,
            ),
            "loan_balances" => self.balances(self.now, 0, true, false),
            "net_worth_series" => {
                let times = args["before"]
                    .as_array()
                    .filter(|a| (1..=12).contains(&a.len()))
                    .context("before needs 1..12 timestamps")?;
                let mut points = vec![];
                for t in times {
                    let cutoff = instant(t.as_str().context("expected timestamp")?)?;
                    points.push(
                        json!({"before":t,"assets":self.balances(cutoff.into(),0,false,true)?}),
                    );
                }
                Ok(json!({"currency":self.p.currency,"points":points}))
            }
            "period_totals" | "spending_by_category" => {
                self.flows(days(args)?, limit, name == "period_totals")
            }
            "history_search" => self.history(
                days(args)?,
                args["query"].as_str().context("query required")?.trim(),
                limit,
            ),
            _ => bail!("unknown tool"),
        }
    }
    fn balances(
        &self,
        cut: DateTime<Local>,
        limit: usize,
        loans: bool,
        series: bool,
    ) -> Result<Value> {
        let mut q = self.space.db.prepare(
            "SELECT a.name,a.currency_code,a.decimals,a.is_archived,
             coalesce((SELECT sum(p.amount) FROM postings p JOIN transactions t ON t.id=p.transaction_id
             WHERE p.account_id=a.id AND t.status=0 AND t.executed_at<?),0)
             FROM accounts a LEFT JOIN account_meta m ON m.account_id=a.id WHERE a.type=? ORDER BY m.sort_order,a.id",
        )?;
        let mut rows = q.query([
            if loans {
                i64::MAX
            } else {
                cut.timestamp_millis()
            },
            i64::from(loans),
        ])?;
        let date = if loans {
            cut.date_naive()
        } else {
            (cut - chrono::Duration::milliseconds(1)).date_naive()
        };
        let mut accounts = vec![];
        let (mut total, mut positive, mut negative) =
            (Total::default(), Total::default(), Total::default());
        let mut count = 0;
        while let Some(r) = rows.next()? {
            count += 1;
            let code: String = r.get(1)?;
            let amount: i64 = r.get(4)?;
            let term = self.p.price(amount, r.get(2)?, &code, date)?;
            total.add(&term, 1);
            if loans {
                if amount > 0 {
                    positive.add(&term, 1)
                } else {
                    negative.add(&term, -1)
                }
            } else if count <= limit {
                let mut value = Total::default();
                value.add(&term, 1);
                accounts.push(json!({
                    "account": label(r.get(0)?),
                    "account_currency": code,
                    "archived": r.get::<_,bool>(3)?,
                    "balance": value.value(&self.p)
                }));
            }
        }
        let p = &self.p;
        if loans {
            if count == 0 {
                return Ok(json!({"has_loans":false}));
            }
            return Ok(json!({
                "has_loans": true,
                "currency": p.currency,
                "incomplete": total.missing,
                "net": total.value(p),
                "owed_to_you": (!total.missing).then(||positive.amount(p)),
                "you_owe": (!total.missing).then(||negative.amount(p))
            }));
        }
        if series {
            return Ok(total.value(p));
        }
        Ok(json!({"currency":p.currency,"accounts":accounts,"truncated":count>limit}))
    }
    fn flows(&self, range: [i32; 2], limit: usize, totals: bool) -> Result<Value> {
        let mut q = self.space.db.prepare(
            "SELECT t.effective_day,p.amount,a.currency_code,a.decimals,
 t.type=1 OR coalesce(c.type=0,0),coalesce(c.parent_id,c.id,0),coalesce(parent.name,c.name)
 FROM transactions t JOIN postings p ON t.id=p.transaction_id JOIN accounts a ON p.account_id=a.id
 LEFT JOIN categories c ON p.category_id=c.id LEFT JOIN categories parent ON c.parent_id=parent.id
 WHERE t.status=0 AND t.type IN (1,2) AND t.effective_day BETWEEN ? AND ?",
        )?;
        let mut rows = q.query(range)?;
        let (mut earned, mut spent, mut net) =
            (Total::default(), Total::default(), Total::default());
        let mut groups = BTreeMap::<i64, (Option<String>, Total)>::new();
        let p = &self.p;
        while let Some(r) = rows.next()? {
            let term = p.price(
                r.get(1)?,
                r.get(3)?,
                &r.get::<_, String>(2)?,
                day(r.get(0)?)?,
            )?;
            net.add(&term, 1);
            if r.get(4)? {
                spent.add(&term, -1);
                if !totals {
                    groups
                        .entry(r.get(5)?)
                        .or_insert((r.get(6)?, Total::default()))
                        .1
                        .add(&term, -1);
                }
            } else {
                earned.add(&term, 1)
            }
        }
        if totals {
            return Ok(json!({
                "currency": p.currency,
                "earned": earned.value(p),
                "spent": spent.value(p),
                "net": net.value(p)
            }));
        }
        let mut groups = groups.into_iter().collect::<Vec<_>>();
        groups.sort_by_cached_key(|(id, (_, t))| (std::cmp::Reverse(t.rounded()), id.to_string()));
        let truncated = groups.len() > limit;
        let categories = groups
            .into_iter()
            .take(limit)
            .map(|(_, (name, total))| json!({"category":name.map(label),"spent":total.value(p)}))
            .collect::<Vec<_>>();
        Ok(json!({
            "currency": p.currency,
            "total": spent.value(p),
            "categories": categories,
            "truncated": truncated
        }))
    }
    fn history(&self, range: [i32; 2], query: &str, limit: usize) -> Result<Value> {
        ensure!(!query.is_empty(), "provide a nonempty search term");
        let term = fold(query);
        ensure!(!term.is_empty(), "empty normalized query");
        let mut q = self.space.db.prepare(
            "SELECT t.id,t.effective_day,t.type,t.status,coalesce(t.executed_at,t.scheduled_at),
             a.name,a.type,a.currency_code,a.decimals,p.amount,c.name,parent.name,t.note,b.name,b.type,
             (SELECT group_concat(g.name,char(10)) FROM transaction_tags j JOIN tags g ON g.id=j.tag_id WHERE j.transaction_id=t.id),t.schedule_id
             FROM transactions t JOIN postings p ON p.transaction_id=t.id JOIN accounts a ON a.id=p.account_id
             LEFT JOIN postings other ON other.transaction_id=t.id AND other.id<>p.id LEFT JOIN accounts b ON b.id=other.account_id
             LEFT JOIN categories c ON c.id=p.category_id LEFT JOIN categories parent ON parent.id=c.parent_id
             WHERE t.effective_day BETWEEN ? AND ? AND (t.type<>3 OR p.amount<0)
             ORDER BY t.effective_day DESC,coalesce(t.executed_at,t.scheduled_at) DESC,t.id DESC",
        )?;
        let mut rows = q.query(range)?;
        let mut entries = vec![];
        let mut more = false;
        while let Some(r) = rows.next()? {
            let text = |i: usize| r.get::<_, Option<String>>(i);
            let (id, ty, status) = (
                r.get::<_, i64>(0)?,
                r.get::<_, i32>(2)?,
                r.get::<_, i32>(3)?,
            );
            let person: bool = r.get(6)?;
            let account: String = r.get(5)?;
            let other = text(13)?.unwrap_or_default();
            let cat = text(10)?;
            let parent = text(11)?;
            let note = text(12)?.unwrap_or_default();
            let mut search = vec![
                account.clone(),
                other.clone(),
                cat.clone().unwrap_or_default(),
                parent.clone().unwrap_or_default(),
                note.clone(),
                text(15)?.unwrap_or_default(),
            ];
            let transfer_label = format!("{account} → {other}");
            let flow = if ty == 1 { "Expense" } else { "Income" };
            let (title, mut subtitle) = match ty {
                3 if person => (format!("Money from {account}"), transfer_label),
                3 if r.get::<_, bool>(14)? => (format!("Money to {other}"), transfer_label),
                3 => (transfer_label, "Transfer".into()),
                _ if person => (
                    format!("{account} · {flow}"),
                    cat.as_ref()
                        .map_or_else(|| "Loan".into(), |c| format!("Loan · {c}")),
                ),
                0 => ("Balance correction".into(), account.clone()),
                _ => {
                    let title = parent
                        .as_ref()
                        .or(cat.as_ref())
                        .map_or(flow, String::as_str);
                    let mut line = if ty == 2 {
                        format!("{title} → {account}")
                    } else {
                        account.clone()
                    };
                    if parent.is_some()
                        && let Some(child) = &cat
                    {
                        line.push_str(&format!(" · {child}"));
                    }
                    (title.into(), line)
                }
            };
            if !note.is_empty() {
                if person || ty == 0 || (ty == 3 && r.get::<_, bool>(14)?) {
                    subtitle.push_str(&format!(" · {note}"));
                } else {
                    subtitle.push_str(&format!(" · “{note}”"));
                }
            }
            search.extend([title, subtitle]);
            if !search.iter().any(|s| fold(s).contains(&term)) {
                continue;
            }
            if entries.len() == limit {
                more = true;
                break;
            }
            let date = day(r.get(1)?)?;
            let kind = if person {
                "loan"
            } else {
                match ty {
                    0 => "correction",
                    1 => "expense",
                    2 => "income",
                    3 => "transfer",
                    _ => bail!("invalid transaction type"),
                }
            };
            let state = match status {
                0 => "booked",
                2 => "skipped",
                _ if r.get::<_, i64>(4)? < self.now.timestamp_millis() => "overdue",
                _ => "planned",
            };
            let amount = if status == 0 && ty != 3 {
                let mut t = Total::default();
                t.add(
                    &self
                        .p
                        .price(r.get(9)?, r.get(8)?, &r.get::<_, String>(7)?, date)?,
                    1,
                );
                t.value(&self.p)
            } else {
                Value::Null
            };
            let mut row = json!({
                "entryId": id,
                "account": (!person).then(||label(account)),
                "category": cat.map(label),
                "day": date.to_string(),
                "kind": kind,
                "status": state,
                "reporting_amount": amount
            });
            if status == 0
                && !person
                && matches!(ty, 1 | 2)
                && r.get::<_, Option<i64>>(16)?.is_none()
            {
                row["entry_reference"] = json!(format!(
                    "entry_{}",
                    self.space
                        .references
                        .borrow_mut()
                        .entry(id)
                        .or_insert_with(uuid::Uuid::new_v4)
                ));
            }
            entries.push(row);
        }
        Ok(json!({"currency":self.p.currency,"entries":entries,"has_more":more}))
    }
}
