//! All fractions are denominated in reporting minor units. Round only once per output.
use anyhow::{Result, ensure};
use chrono::{Datelike, NaiveDate};
use num_bigint::{BigInt, Sign};
use num_integer::Integer;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};

pub fn key(day: NaiveDate) -> i32 {
    day.year() * 10000 + day.month() as i32 * 100 + day.day() as i32
}
pub fn day(key: i32) -> Result<NaiveDate> {
    Ok(NaiveDate::parse_from_str(&format!("{key:08}"), "%Y%m%d")?)
}
fn ten(n: u32) -> BigInt {
    BigInt::from(10).pow(n)
}
fn decimal(s: &str) -> Result<(BigInt, BigInt)> {
    let (a, b) = s.split_once('.').unwrap_or((s, ""));
    ensure!(
        s.len() <= 256 && !a.is_empty() && a.bytes().chain(b.bytes()).all(|x| x.is_ascii_digit()),
        "invalid decimal"
    );
    Ok((format!("{a}{b}").parse()?, ten(b.len() as u32)))
}
pub fn minor(s: &str, places: u32) -> Result<i64> {
    let (n, d) = decimal(s)?;
    ensure!(
        places <= 18 && d <= ten(places),
        "amount exceeds account precision ({places} decimal places)"
    );
    Ok((n * ten(places) / d).try_into()?)
}
pub struct Pricing {
    pub currency: String,
    places: u32,
    rates: BTreeMap<i32, HashMap<String, (BigInt, BigInt)>>,
}
impl Pricing {
    pub fn load(db: &Connection) -> Result<Self> {
        let currency: String = db.query_row(
            "SELECT coalesce(reporting_currency,
                (SELECT currency_code FROM accounts a
                 LEFT JOIN account_meta m ON m.account_id=a.id
                 WHERE a.type=0 ORDER BY m.sort_order,a.id LIMIT 1),
                'USD') FROM book_meta",
            [],
            |r| r.get(0),
        )?;
        let places = db
            .query_row(
                "SELECT max(decimals) FROM accounts WHERE type=0 AND currency_code=?",
                [&currency],
                |r| r.get::<_, Option<u32>>(0),
            )?
            .unwrap_or(match currency.as_str() {
                "JPY" | "KRW" | "BIF" | "CLP" | "DJF" | "GNF" | "ISK" | "KMF" | "PYG" | "RWF"
                | "UGX" | "VND" | "VUV" | "XAF" | "XOF" | "XPF" => 0,
                "BHD" | "IQD" | "JOD" | "KWD" | "LYD" | "OMR" | "TND" => 3,
                "CLF" | "UYW" => 4,
                _ => 2,
            });
        ensure!(places <= 18, "invalid reporting precision");
        let mut rates = BTreeMap::new();
        let mut q = db.prepare("SELECT date_int,currency_code,rate_text FROM daily_fx_rates")?;
        let mut rows = q.query([])?;
        while let Some(r) = rows.next()? {
            let rate = decimal(&r.get::<_, String>(2)?)?;
            ensure!(rate.0.sign() == Sign::Plus, "nonpositive FX rate");
            rates
                .entry(r.get(0)?)
                .or_insert_with(HashMap::new)
                .insert(r.get(1)?, rate);
        }
        Ok(Self {
            currency,
            places,
            rates,
        })
    }
    pub fn price(&self, amount: i64, scale: u32, code: &str, date: NaiveDate) -> Result<Term> {
        ensure!(scale <= 18, "invalid account precision");
        if amount == 0 {
            return Ok(Term::Zero);
        }
        let n = BigInt::from(amount) * ten(self.places);
        let d = ten(scale);
        if code == self.currency {
            return Ok(Term::Value(n, d));
        }
        let usd = (1.into(), 1.into());
        let first = date - chrono::Duration::days(7);
        for (_, rates) in self.rates.range(key(first)..=key(date)).rev() {
            let get = |c: &str| if c == "USD" { Some(&usd) } else { rates.get(c) };
            if let (Some((a, b)), Some((c, e))) = (get(code), get(&self.currency)) {
                return Ok(Term::Value(n * a * e, d * b * c));
            }
        }
        Ok(Term::Missing)
    }
}
pub enum Term {
    Zero,
    Missing,
    Value(BigInt, BigInt),
}

#[derive(Default)]
pub struct Total {
    fractions: HashMap<BigInt, BigInt>,
    pub missing: bool,
}
impl Total {
    pub fn add(&mut self, term: &Term, sign: i32) {
        match term {
            Term::Zero => (),
            Term::Missing => self.missing = true,
            Term::Value(n, d) => *self.fractions.entry(d.clone()).or_default() += n * sign,
        }
    }
    pub fn rounded(&self) -> BigInt {
        let (mut n, mut d) = (BigInt::from(0), BigInt::from(1));
        for (div, num) in &self.fractions {
            let gcd = d.gcd(div);
            n = n * (div / &gcd) + num * (&d / &gcd);
            d *= div / gcd;
        }
        let (q, r) = n.div_rem(&d);
        if r.magnitude() * 2u32 >= *d.magnitude() {
            if n.sign() == Sign::Minus {
                q - 1
            } else {
                q + 1
            }
        } else {
            q
        }
    }
    pub fn amount(&self, p: &Pricing) -> String {
        let units = self.rounded();
        let mut s = format!(
            "{:0width$}",
            units.magnitude(),
            width = p.places as usize + 1
        );
        if p.places > 0 {
            s.insert(s.len() - p.places as usize, '.');
            s = s.trim_end_matches('0').trim_end_matches('.').into();
        }
        if units.sign() == Sign::Minus {
            s.insert(0, '-');
        }
        s
    }
    pub fn value(&self, p: &Pricing) -> Value {
        json!({
            "amount": (!self.missing||!self.fractions.is_empty()).then(||self.amount(p)),
            "incomplete": self.missing
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact() {
        let mut t = Total::default();
        let half = Term::Value(1.into(), 2.into());
        t.add(&half, -1);
        assert_eq!(t.rounded(), (-1).into());
        t.add(&half, -1);
        assert_eq!(t.rounded(), (-1).into());
        t.add(&Term::Value(5.into(), 3.into()), 1);
        assert_eq!(t.rounded(), 1.into());
        assert_eq!(minor("90071992547409.93", 2).unwrap(), 9007199254740993);
        assert!(minor("1.234", 2).is_err());
    }
}
