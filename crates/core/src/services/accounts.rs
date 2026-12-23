//! Cuentas y tarjetas: cuánto hay en cada una y si cuadra con el banco.
//!
//! El saldo de hoy sale del último comprobado (el que imprime un estado de cuenta
//! o el que escribe la persona) más lo que pasó después. Así un olvido viejo no lo
//! arrastra para siempre, y entre dos saldos comprobados se ve cuánto falta anotar.

use crate::dates::{date_end, from_iso, lima_date, lima_noon, lima_time, to_iso, Period};
use crate::db::new_id;
use crate::error::{Error, Result};
use crate::models::{instant_column, text_enum, ExclusionReason, Movement, MovementKind};
use crate::money::{Cents, Currency};
use crate::parsers;
use crate::services::movements::{self, NewMovement, Patch};
use crate::services::names::{self, Named};
use crate::services::fx;
use crate::text::{clean, fold};
use crate::Db;
use chrono::{DateTime, Duration, NaiveDate, Utc};
use rusqlite::{params, OptionalExtension, Row};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};

text_enum!(
    /// bank = cuenta de banco, cash = efectivo o billetera, card = tarjeta de crédito.
    AccountKind { Bank = "bank", Cash = "cash", Card = "card" }
);
text_enum!(BalanceSource { Manual = "manual", Statement = "statement" });

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub id: String,
    pub name: String,
    pub kind: AccountKind,
    /// `None` = lleva soles y dólares, cada uno con su saldo.
    pub currency: Option<Currency>,
    pub provider: Option<String>,
    pub number: Option<String>,
    pub closing_day: Option<u32>,
    pub due_day: Option<u32>,
}

impl Account {
    pub fn is_card(&self) -> bool {
        self.kind == AccountKind::Card
    }
    pub fn holds(&self, currency: Currency) -> bool {
        self.currency.is_none_or(|c| c == currency)
    }
    pub fn currencies(&self) -> impl Iterator<Item = Currency> + '_ {
        [Currency::Pen, Currency::Usd].into_iter().filter(|c| self.holds(*c))
    }
    /// "··1234": lo justo para reconocerla.
    pub fn ending(&self) -> Option<String> {
        let digits = digits(self.number.as_deref()?);
        (digits.len() >= 3).then(|| format!("··{}", &digits[digits.len().saturating_sub(4)..]))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Input {
    pub name: String,
    pub kind: AccountKind,
    pub currency: Option<Currency>,
    pub provider: Option<String>,
    pub number: Option<String>,
    pub closing_day: Option<u32>,
    pub due_day: Option<u32>,
}

impl Input {
    pub fn new(name: impl Into<String>, kind: AccountKind) -> Self {
        let currency = (kind == AccountKind::Bank).then_some(Currency::Pen);
        Self { name: name.into(), kind, currency, provider: None, number: None, closing_day: None, due_day: None }
    }
}

fn digits(text: &str) -> String {
    text.chars().filter(char::is_ascii_digit).collect()
}

fn from_row(r: &Row<'_>) -> rusqlite::Result<Account> {
    Ok(Account {
        id: r.get("id")?,
        name: r.get("name")?,
        kind: r.get("kind")?,
        currency: r.get("currency")?,
        provider: r.get("provider")?,
        number: r.get("number")?,
        closing_day: r.get("closing_day")?,
        due_day: r.get("due_day")?,
    })
}

/// Primero donde hay plata; después, donde se debe.
pub fn list(db: &Db) -> Result<Vec<Account>> {
    let mut st = db.conn.prepare_cached("select * from accounts order by kind = 'card', fold(name)")?;
    let all = st.query_map([], from_row)?.collect::<rusqlite::Result<_>>()?;
    Ok(all)
}

pub fn get(db: &Db, id: &str) -> Result<Account> {
    db.conn
        .query_row("select * from accounts where id = ?1", [id], from_row)
        .optional()?
        .ok_or_else(|| Error::not_found("Esa cuenta ya no existe"))
}

/// La cuenta que alguien nombró, por su nombre, su banco o sus últimos números.
pub fn find(db: &Db, wanted: &str) -> Result<Account> {
    let all = list(db)?;
    let named: Vec<_> = all
        .iter()
        .map(|a| Named {
            id: a.id.clone(),
            names: [Some(a.name.clone()), a.number.as_deref().map(digits)].into_iter().flatten().collect(),
            label: a.name.clone(),
        })
        .collect();
    let id = names::pick("la cuenta", wanted, &named)?;
    get(db, &id)
}

fn validate(db: &Db, id: Option<&str>, input: &Input) -> Result<Input> {
    let name = clean(Some(&input.name)).ok_or_else(|| Error::invalid("Escribe un nombre para la cuenta"))?;
    if name.chars().count() > 60 {
        return Err(Error::invalid("El nombre puede tener hasta 60 caracteres"));
    }
    if list(db)?.iter().any(|a| Some(a.id.as_str()) != id && fold(&a.name) == fold(&name)) {
        return Err(Error::invalid(format!("Ya tienes una cuenta llamada «{name}»")));
    }
    let is_card = input.kind == AccountKind::Card;
    if input.kind == AccountKind::Bank && input.currency.is_none() {
        return Err(Error::invalid("Una cuenta de banco es en soles o en dólares: crea una por cada moneda"));
    }
    if [input.closing_day, input.due_day].into_iter().flatten().any(|d| !(1..=31).contains(&d)) {
        return Err(Error::invalid("El día va del 1 al 31"));
    }
    if is_card && input.closing_day.is_some() != input.due_day.is_some() {
        return Err(Error::invalid("Indica el día de cierre y el de pago, o ninguno de los dos"));
    }
    Ok(Input {
        name,
        provider: clean(input.provider.as_deref()),
        number: clean(input.number.as_deref()),
        closing_day: input.closing_day.filter(|_| is_card),
        due_day: input.due_day.filter(|_| is_card),
        ..input.clone()
    })
}

/// Crea la cuenta con lo que tiene ahora. En una tarjeta, lo que se debe va en
/// negativo. Lo que ya llegó de ese banco pasa a ser suyo.
pub fn create(db: &Db, input: &Input, balances: &[(Currency, Cents)]) -> Result<Account> {
    db.tx(|| {
        let i = validate(db, None, input)?;
        let (id, now) = (new_id(), db.now_iso());
        db.conn.execute(
            "insert into accounts (id, name, kind, currency, provider, number, closing_day, due_day, created_at, updated_at)
             values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)",
            params![id, i.name, i.kind, i.currency, i.provider, i.number, i.closing_day, i.due_day, now],
        )?;
        let account = get(db, &id)?;
        if !balances.is_empty() {
            for currency in account.currencies() {
                let said = balances.iter().find(|(c, _)| *c == currency).map_or(Cents::ZERO, |(_, b)| *b);
                check(db, &id, currency, db.now(), said, BalanceSource::Manual)?;
            }
        }
        place(db, None)?;
        Ok(account)
    })
}

pub fn update(db: &Db, id: &str, input: &Input) -> Result<Account> {
    db.tx(|| {
        let before = get(db, id)?;
        let i = validate(db, Some(id), input)?;
        if before.currency != i.currency {
            let other = i.currency.map_or("", |c| c.code());
            let sql = "select exists (select 1 from movements where (account_id = ?1 or to_account_id = ?1) and ?2 <> '' and currency <> ?2)";
            if db.conn.query_row(sql, [id, other], |r| r.get::<_, bool>(0))? {
                return Err(Error::invalid("Esta cuenta ya tiene movimientos en la otra moneda"));
            }
        }
        db.conn.execute(
            "update accounts set name = ?2, kind = ?3, currency = ?4, provider = ?5, number = ?6, closing_day = ?7,
                                 due_day = ?8, updated_at = ?9 where id = ?1",
            params![id, i.name, i.kind, i.currency, i.provider, i.number, i.closing_day, i.due_day, db.now_iso()],
        )?;
        place(db, None)?;
        get(db, id)
    })
}

/// Sus movimientos se quedan, sin cuenta.
pub fn delete(db: &Db, id: &str) -> Result<()> {
    get(db, id)?;
    db.conn.execute("delete from accounts where id = ?1", [id])?;
    Ok(())
}

// Saldos -----------------------------------------------------------------------

/// Anota cuánto había en un momento.
pub fn check(
    db: &Db,
    id: &str,
    currency: Currency,
    at: DateTime<Utc>,
    balance: Cents,
    source: BalanceSource,
) -> Result<()> {
    let account = get(db, id)?;
    if !account.holds(currency) {
        return Err(Error::invalid(format!("«{}» no lleva {}", account.name, currency_name(currency))));
    }
    if at > db.now() && source == BalanceSource::Manual {
        return Err(Error::invalid("Esa fecha todavía no llega"));
    }
    db.conn.execute(
        "insert into account_balances (account_id, currency, at, balance, source) values (?1, ?2, ?3, ?4, ?5)
         on conflict (account_id, currency, at) do update set balance = excluded.balance, source = excluded.source",
        params![id, currency, to_iso(at), balance, source],
    )?;
    Ok(())
}

fn currency_name(currency: Currency) -> &'static str {
    match currency {
        Currency::Pen => "soles",
        Currency::Usd => "dólares",
    }
}

/// Cuándo se tuvo ese saldo: ahora si es de hoy; si no, al terminar ese día.
pub fn moment(db: &Db, date: Option<NaiveDate>) -> DateTime<Utc> {
    // Con la precisión con que se guarda, para poder encontrarlo después.
    let now = || from_iso(&db.now_iso()).unwrap_or_else(|| db.now());
    date.filter(|d| *d != db.today()).map_or_else(now, date_end)
}

pub fn forget(db: &Db, id: &str, currency: Currency, at: DateTime<Utc>) -> Result<()> {
    let left: i64 = db.conn.query_row(
        "select count(*) from account_balances where account_id = ?1 and currency = ?2",
        params![id, currency],
        |r| r.get(0),
    )?;
    if left <= 1 {
        return Err(Error::invalid("Es el único saldo de esta cuenta: anota otro antes de quitarlo"));
    }
    db.conn.execute(
        "delete from account_balances where account_id = ?1 and currency = ?2 and at = ?3",
        params![id, currency, to_iso(at)],
    )?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Checked {
    pub currency: Currency,
    pub at: DateTime<Utc>,
    pub balance: Cents,
    pub source: BalanceSource,
    /// Lo que no calza desde el saldo anterior: negativo si salió plata que no
    /// está anotada. `None` en el primero.
    pub gap: Option<Cents>,
    /// Desde qué momento se compara.
    pub since: Option<DateTime<Utc>>,
}

/// Un movimiento visto desde una cuenta: lo que le sumó o le quitó.
#[derive(Debug, Clone)]
struct Flow {
    at: DateTime<Utc>,
    created_at: DateTime<Utc>,
    amount: Cents,
    installments: Option<u32>,
}

impl Flow {
    /// ¿Pasó después de ese saldo? De lo anotado a mano solo se sabe el día; si es
    /// el mismo en que se escribió el saldo, decide cuál se anotó primero.
    fn after(&self, moment: DateTime<Utc>) -> bool {
        let day = lima_date(moment);
        let untimed = lima_time(self.at).is_none() && lima_date(self.at) == day && moment != date_end(day);
        (if untimed { self.created_at } else { self.at }) > moment
    }
}

/// Los de la cuenta y los que llegaron a ella. Cuentan también los que no suman en
/// los totales: pagar la tarjeta no es un gasto, pero la plata salió.
fn flows(db: &Db, id: &str, currency: Currency, since: Option<DateTime<Utc>>) -> Result<Vec<Flow>> {
    // El banco puede fechar un movimiento varios días después de que ocurrió.
    let from = since.map_or(String::new(), |t| to_iso(t - Duration::days(15)));
    let mut st = db.conn.prepare_cached(
        "select occurred_at, created_at, posted_on, case kind when 'income' then amount else -amount end as signed, installments
           from movements where account_id = ?1 and currency = ?2 and occurred_at >= ?3
         union all
         select occurred_at, created_at, null, amount, null
           from movements m where to_account_id = ?1 and currency = ?2 and occurred_at >= ?3
            and not exists (select 1 from movements x where x.transfer_of = m.id)",
    )?;
    let rows = st
        .query_map(params![id, currency, from], |r| {
            let posted = r.get::<_, Option<String>>("posted_on")?.and_then(|d| crate::dates::parse_date(&d));
            Ok(Flow {
                at: match posted {
                    Some(day) => lima_noon(day),
                    None => instant_column(r, "occurred_at")?,
                },
                created_at: instant_column(r, "created_at")?,
                amount: r.get("signed")?,
                installments: r.get("installments")?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

fn between(flows: &[Flow], from: DateTime<Utc>, to: DateTime<Utc>) -> Cents {
    flows.iter().filter(|f| f.after(from) && !f.after(to)).map(|f| f.amount).sum()
}

/// Los saldos comprobados, del más reciente al más antiguo.
pub fn history(db: &Db, id: &str) -> Result<Vec<Checked>> {
    let mut st = db.conn.prepare_cached(
        "select currency, at, balance, source from account_balances where account_id = ?1 order by currency, at desc",
    )?;
    let mut all: Vec<Checked> = st
        .query_map([id], |r| {
            Ok(Checked {
                currency: r.get("currency")?,
                at: instant_column(r, "at")?,
                balance: r.get("balance")?,
                source: r.get("source")?,
                gap: None,
                since: None,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut moved: HashMap<Currency, Vec<Flow>> = HashMap::new();
    for i in 0..all.len().saturating_sub(1) {
        let (now, before) = (all[i].clone(), all[i + 1].clone());
        if now.currency != before.currency {
            continue;
        }
        let flows = match moved.entry(now.currency) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => e.insert(flows(db, id, now.currency, None)?),
        };
        all[i].gap = Some(now.balance - before.balance - between(flows, before.at, now.at));
        all[i].since = Some(before.at);
    }
    all.sort_by_key(|c| std::cmp::Reverse(c.at));
    Ok(all)
}

/// Lo que toca pagar de una tarjeta.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Bill {
    /// El último cierre y hasta cuándo se paga.
    pub closed_on: NaiveDate,
    pub due_on: NaiveDate,
    /// Lo que falta pagar de ese cierre, sin intereses.
    pub amount: Cents,
    pub closes_on: NaiveDate,
    /// Lo que va del ciclo abierto.
    pub running: Cents,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Standing {
    pub currency: Currency,
    /// Negativo = se debe.
    pub balance: Cents,
    pub checked_at: DateTime<Utc>,
    pub source: BalanceSource,
    /// Lo que no calzó la última vez que se comprobó.
    pub gap: Option<Cents>,
    pub gap_since: Option<DateTime<Utc>>,
    pub bill: Option<Bill>,
}

/// La primera fecha con ese día del mes que llega después de otra.
fn next_day(after: NaiveDate, day: u32) -> NaiveDate {
    let month = Period::of_date(after);
    let this = month.day_clamped(day);
    if this > after { this } else { month.shift(1).day_clamped(day) }
}

fn bill(account: &Account, today: NaiveDate, flows: &[Flow], checked: &[&Checked]) -> Option<Bill> {
    let (closing, due) = (account.closing_day?, account.due_day?);
    let closes_on = next_day(today - Duration::days(1), closing);
    let closed_on = Period::of_date(closes_on).shift(-1).day_clamped(closing);
    let close = date_end(closed_on);
    let at_close = match checked.iter().find(|c| c.at <= close) {
        Some(c) => c.balance + between(flows, c.at, close),
        None => {
            let first = checked.last()?;
            first.balance - between(flows, close, first.at)
        }
    };
    // De una compra en cuotas, cada cierre cobra solo una parte.
    let billed = |f: &Flow, close: NaiveDate| -> Cents {
        let total = i64::from(f.installments.unwrap_or(1));
        let first = next_day(lima_date(f.at) - Duration::days(1), closing);
        let months = |d: NaiveDate| i64::from(Period::of_date(d).year) * 12 + i64::from(Period::of_date(d).month);
        let passed = (months(close) - months(first) + 1).clamp(0, total);
        Cents(-f.amount.0 * passed / total)
    };
    let later: Cents =
        flows.iter().filter(|f| f.installments.is_some() && !f.after(close)).map(|f| -f.amount - billed(f, closed_on)).sum();
    let paid: Cents = flows.iter().filter(|f| f.after(close) && f.amount.is_positive()).map(|f| f.amount).sum();
    let running = flows.iter().filter(|f| f.amount.0 < 0).map(|f| billed(f, closes_on) - billed(f, closed_on)).sum();
    Some(Bill {
        closed_on,
        due_on: next_day(closed_on, due),
        amount: (-at_close - later - paid).max(Cents::ZERO),
        closes_on,
        running,
    })
}

/// Cuánto hay hoy en la cuenta, por moneda. Vacío si nunca se anotó un saldo.
pub fn standings(db: &Db, account: &Account) -> Result<Vec<Standing>> {
    let checked = history(db, &account.id)?;
    let mut out = vec![];
    for currency in account.currencies() {
        let own: Vec<&Checked> = checked.iter().filter(|c| c.currency == currency).collect();
        let Some(last) = own.first() else { continue };
        let flows = flows(db, &account.id, currency, if account.is_card() { None } else { Some(last.at) })?;
        let since: Cents = flows.iter().filter(|f| f.after(last.at)).map(|f| f.amount).sum();
        out.push(Standing {
            currency,
            balance: last.balance + since,
            checked_at: last.at,
            source: last.source,
            gap: last.gap.filter(|g| *g != Cents::ZERO),
            gap_since: last.since,
            bill: if account.is_card() { bill(account, db.today(), &flows, &own) } else { None },
        });
    }
    // La segunda moneda solo se muestra si se usa.
    if out.len() > 1 && account.currency.is_none() {
        let used = |s: &Standing| s.balance != Cents::ZERO || s.bill.as_ref().is_some_and(|b| b.running != Cents::ZERO);
        if out.iter().any(used) {
            out.retain(used);
        } else {
            out.truncate(1);
        }
    }
    Ok(out)
}

/// Todo lo que se tiene y lo que se debe.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Totals {
    pub have: BTreeMap<Currency, Cents>,
    pub owe: BTreeMap<Currency, Cents>,
    /// Lo que se tiene menos lo que se debe, con los dólares al cambio de compra.
    /// `None` si hay dólares y no se conoce la tasa.
    pub net_pen: Option<Cents>,
}

pub fn totals(db: &Db, standings: &[Standing]) -> Result<Totals> {
    let mut t = Totals::default();
    for s in standings.iter().filter(|s| s.balance != Cents::ZERO) {
        let side = if s.balance.is_positive() { &mut t.have } else { &mut t.owe };
        *side.entry(s.currency).or_default() += s.balance.abs();
    }
    let net = |c: Currency| t.have.get(&c).copied().unwrap_or_default() - t.owe.get(&c).copied().unwrap_or_default();
    let dollars = net(Currency::Usd);
    t.net_pen = if dollars == Cents::ZERO {
        Some(net(Currency::Pen))
    } else {
        fx::buying(db, db.today())?.map(|rate| net(Currency::Pen) + dollars.convert(rate))
    };
    Ok(t)
}

/// Tarjetas que se pagan de aquí a `days` días, o que ya vencieron.
pub fn dues(db: &Db, days: i64) -> Result<Vec<(Account, Currency, Bill)>> {
    let limit = db.today() + Duration::days(days);
    let mut out = vec![];
    for account in list(db)?.into_iter().filter(Account::is_card) {
        for s in standings(db, &account)? {
            if let Some(b) = s.bill.filter(|b| b.amount.is_positive() && b.due_on <= limit) {
                out.push((account.clone(), s.currency, b));
            }
        }
    }
    out.sort_by_key(|(_, _, b)| b.due_on);
    Ok(out)
}

// De qué cuenta es cada movimiento ------------------------------------------------

/// La única cuenta que puede ser, por su banco y su moneda. Ante la duda, ninguna:
/// la elige la persona o la dice el estado de cuenta.
fn guess<'a>(all: &'a [Account], provider: &str, currency: Currency, by_card: Option<bool>) -> Option<&'a Account> {
    let provider = fold(provider);
    let same = |a: &&Account| a.holds(currency) && a.provider.as_deref().is_some_and(|p| fold(p) == provider);
    let only = |cards: Option<bool>| {
        let mut found = all.iter().filter(same).filter(|a| cards.is_none_or(|c| a.is_card() == c));
        found.next().filter(|_| found.next().is_none())
    };
    only(by_card)
}

/// Con qué palabras aparece una tarjeta en la glosa del banco desde el que se paga.
fn named_in(card: &Account, text: &str) -> bool {
    let text = fold(text);
    let words: Vec<&str> = text.split(|c: char| !c.is_alphanumeric()).collect();
    let provider = fold(card.provider.as_deref().unwrap_or(&card.name));
    let by_name = match provider.as_str() {
        // "BANCO FALABE": los bancos cortan el nombre.
        "cmr" => text.contains("falabe") || words.contains(&"cmr"),
        p => p.split_whitespace().next().is_some_and(|first| words.contains(&first)),
    };
    let ending = digits(card.number.as_deref().unwrap_or_default());
    by_name || (ending.len() >= 4 && words.iter().any(|w| w.ends_with(&ending[ending.len() - 4..])))
}

/// Pone la cuenta a los movimientos que no la tienen: a esos, o a todos. Nunca
/// cambia la que ya tenían.
pub fn place(db: &Db, id: Option<&str>) -> Result<()> {
    let all = list(db)?;
    if all.is_empty() {
        return Ok(());
    }
    let only = if id.is_some() { "m.id = ?1" } else { "?1 is null" };
    let mut st = db.conn.prepare_cached(&format!(
        "select distinct m.provider, m.currency, d.matched_by, d.id is not null
           from movements m left join documents d on d.id = m.document_id
          where m.account_id is null and m.provider is not null and {only}"
    ))?;
    let groups = st
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<rusqlite::Result<Vec<(String, Currency, Option<String>, bool)>>>()?;
    for (provider, currency, matched_by, from_document) in groups {
        let by_card = matched_by.as_deref().and_then(parsers::paid_by_card);
        let Some(account) = guess(&all, &provider, currency, by_card) else { continue };
        db.conn.execute(
            &format!(
                "update movements as m set account_id = ?2
                  where account_id is null and provider = ?3 and currency = ?4 and {only}
                    and (select d.matched_by from documents d where d.id = m.document_id) is ?5
                    and exists (select 1 from documents d where d.id = m.document_id) = ?6"
            ),
            params![id, account.id, provider, currency, matched_by, from_document],
        )?;
    }
    place_card_payments(db, &all, id)
}

/// A qué tarjeta fue cada pago de tarjeta.
fn place_card_payments(db: &Db, all: &[Account], id: Option<&str>) -> Result<()> {
    let only = if id.is_some() { "id = ?1" } else { "?1 is null" };
    let mut st = db.conn.prepare_cached(&format!(
        "select id, currency, provider, coalesce(counterparty, '') || ' ' || coalesce(note, ''), account_id from movements
          where to_account_id is null and excluded_reason = 'card_payment' and kind = 'expense' and {only}"
    ))?;
    let payments = st
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
        .collect::<rusqlite::Result<Vec<(String, Currency, Option<String>, String, Option<String>)>>>()?;
    for (movement, currency, provider, text, from) in payments {
        let cards = || all.iter().filter(|a| a.is_card() && a.holds(currency) && Some(&a.id) != from.as_ref());
        let named: Vec<_> = cards().filter(|a| named_in(a, &text)).collect();
        let card = match named.as_slice() {
            [one] => Some(*one),
            // "Pago Tarjeta de crédito ****1234": la del mismo banco.
            [] => provider.and_then(|p| guess(all, &p, currency, Some(true))),
            _ => None,
        };
        if let Some(card) = card {
            db.conn.execute("update movements set to_account_id = ?2 where id = ?1", [&movement, &card.id])?;
        }
    }
    Ok(())
}

/// Cuántos son de un banco donde hay cuentas, pero no se sabe de cuál.
pub fn unplaced(db: &Db) -> Result<usize> {
    let sql = "select count(*) from movements where account_id is null
                 and fold(provider) in (select fold(provider) from accounts where provider is not null)";
    let n: i64 = db.conn.prepare_cached(sql)?.query_row([], |r| r.get(0))?;
    Ok(usize::try_from(n).unwrap_or(0))
}

/// Cambia la cuenta de un movimiento; `None` la quita.
pub(crate) fn assign(db: &Db, m: &Movement, account_id: Option<&str>) -> Result<()> {
    if let Some(id) = account_id {
        let account = get(db, id)?;
        if !account.holds(m.currency) {
            return Err(Error::invalid(format!("«{}» no lleva {}", account.name, currency_name(m.currency))));
        }
        if m.to_account_id.as_deref() == Some(id) {
            return Err(Error::invalid("Sale y llega a la misma cuenta: elige otra"));
        }
        db.conn.execute(
            "update movements set account_id = ?2, provider = coalesce(provider, ?3) where id = ?1",
            params![m.id, id, account.provider],
        )?;
    } else {
        db.conn.execute("update movements set account_id = null where id = ?1", [&m.id])?;
    }
    Ok(())
}

/// Dice a qué cuenta propia llegó: deja de ser un gasto. `None` solo quita el destino.
pub(crate) fn send_to(db: &Db, m: &Movement, account_id: Option<&str>) -> Result<()> {
    let Some(id) = account_id else {
        db.conn.execute("update movements set to_account_id = null where id = ?1", [&m.id])?;
        return Ok(());
    };
    let account = get(db, id)?;
    if m.kind != MovementKind::Expense {
        return Err(Error::invalid("Solo lo que sale de una cuenta puede llegar a otra"));
    }
    if m.account_id.as_deref() == Some(id) {
        return Err(Error::invalid("Sale y llega a la misma cuenta: elige otra"));
    }
    if !account.holds(m.currency) {
        return Err(Error::invalid(format!("«{}» no lleva {}", account.name, currency_name(m.currency))));
    }
    if db.conn.prepare_cached("select 1 from movements where transfer_of = ?1")?.exists([&m.id])? {
        return Err(Error::invalid("Su llegada a tu otra cuenta ya está registrada"));
    }
    let reason = if account.is_card() { ExclusionReason::CardPayment } else { ExclusionReason::OwnTransfer };
    db.conn.execute(
        "update movements set to_account_id = ?2, excluded_at = coalesce(excluded_at, ?3), excluded_reason = ?4,
                reviewed_at = coalesce(reviewed_at, ?3) where id = ?1",
        params![m.id, id, db.now_iso(), reason],
    )?;
    Ok(())
}

/// Un pase entre cuentas propias, o el pago de una tarjeta.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transfer {
    pub from: String,
    pub to: String,
    pub currency: Currency,
    pub amount: Cents,
    pub at: DateTime<Utc>,
}

pub fn transfer(db: &Db, t: &Transfer) -> Result<Movement> {
    db.tx(|| {
        let (from, to) = (get(db, &t.from)?, get(db, &t.to)?);
        let verb = if to.is_card() { "Pago de" } else { "Pase a" };
        let m = movements::create(db, NewMovement {
            currency: t.currency,
            provider: from.provider.clone(),
            counterparty: Some(format!("{verb} {}", to.name)),
            occurred_at: Some(t.at),
            account_id: Some(from.id),
            ..NewMovement::expense(t.amount)
        })?;
        movements::update(db, &m.id, Patch { to_account_id: Some(Some(to.id)), ..Default::default() })
    })
}

/// Anota la diferencia de un saldo comprobado como un solo movimiento, para que cuadre.
pub fn settle_gap(db: &Db, id: &str, checked: &Checked) -> Result<Movement> {
    let gap = checked.gap.filter(|g| *g != Cents::ZERO).ok_or_else(|| Error::invalid("Ese saldo ya cuadra"))?;
    let kind = if gap.is_positive() { MovementKind::Income } else { MovementKind::Expense };
    let day = lima_date(checked.at);
    // Justo antes del saldo, para que caiga dentro de lo que se comparó.
    let at = checked.at - Duration::milliseconds(1);
    let account = get(db, id)?;
    db.tx(|| {
        let m = movements::create(db, NewMovement {
            currency: checked.currency,
            counterparty: Some(format!("Diferencia de saldo · {}", account.name)),
            note: Some(format!("Lo que faltaba anotar hasta el {}", crate::dates::short_date(day))),
            provider: account.provider.clone(),
            account_id: Some(id.to_owned()),
            occurred_at: Some(at),
            ..NewMovement::new(kind, gap.abs())
        })?;
        Ok(m)
    })
}

// Estados de cuenta ---------------------------------------------------------------

/// La cuenta de un estado, si ya existe: por su número o por ser la única de ese banco.
pub fn of_statement(db: &Db, bank: &str, number: &str, currency: Currency) -> Result<Option<Account>> {
    let wanted = digits(number);
    let all: Vec<_> = list(db)?.into_iter().filter(|a| a.kind == AccountKind::Bank && a.holds(currency)).collect();
    let same_bank = |a: &&Account| a.provider.as_deref().is_some_and(|p| fold(p) == fold(bank));
    let by_number = all.iter().filter(same_bank).find(|a| {
        let own = digits(a.number.as_deref().unwrap_or_default());
        own.len() >= 3 && wanted.ends_with(&own)
    });
    let mut unnumbered = all.iter().filter(same_bank).filter(|a| a.number.is_none());
    let single = unnumbered.next().filter(|_| unnumbered.next().is_none());
    Ok(by_number.or(single).cloned())
}

/// Lo mismo, y si no existe la crea: el estado trae todo lo que hace falta.
pub fn ensure_of_statement(db: &Db, bank: &str, number: &str, currency: Currency) -> Result<Account> {
    if let Some(found) = of_statement(db, bank, number, currency)? {
        if found.number.is_none() {
            db.conn.execute("update accounts set number = ?2 where id = ?1", [&found.id, number])?;
        }
        return get(db, &found.id);
    }
    create_of_statement(db, bank, number, currency)
}

/// Una cuenta nueva. Una tabla puede no traer su número.
pub fn create_of_statement(db: &Db, bank: &str, number: &str, currency: Currency) -> Result<Account> {
    let taken: Vec<_> = list(db)?.into_iter().map(|a| fold(&a.name)).collect();
    let dollars = if currency == Currency::Usd { " dólares" } else { "" };
    let plain = format!("{bank}{dollars}");
    let tail = digits(number);
    let free = |name: &String| !taken.contains(&fold(name));
    let name = if free(&plain) {
        plain
    } else if tail.is_empty() {
        (2..).map(|n| format!("{plain} {n}")).find(free).expect("siempre hay otro número")
    } else {
        format!("{plain} ··{}", &tail[tail.len().saturating_sub(4)..])
    };
    let input = Input {
        currency: Some(currency),
        provider: Some(bank.into()),
        number: Some(number.to_owned()).filter(|n| !n.is_empty()),
        ..Input::new(name, AccountKind::Bank)
    };
    create(db, &input, &[])
}

/// ¿Ya se anotó el saldo de ese día?
pub fn is_checked(db: &Db, id: &str, currency: Currency, day: NaiveDate) -> Result<bool> {
    let sql = "select 1 from account_balances where account_id = ?1 and currency = ?2 and at = ?3";
    Ok(db.conn.prepare_cached(sql)?.exists(params![id, currency, to_iso(date_end(day))])?)
}

#[cfg(test)]
#[path = "accounts_tests.rs"]
mod tests;
