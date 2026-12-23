//! Cruza un estado de cuenta de ahorros con lo que Caudal ya tiene y agrega
//! solo lo que falta. Pasadas, de la evidencia más fuerte a la más débil:
//!
//! 1. Mismo monto en fechas cercanas, primero los del mismo comercio. Si los dos
//!    tienen nombre y no se parecen, se muestra y la persona decide.
//! 2. Pagos partidos: varios abonos del mismo día que suman un ingreso ya registrado.
//! 3. La llegada de una transferencia propia, o la devolución de un pago de tarjeta.
//! 4. Dinero que solo pasó por la cuenta: entra y sale lo mismo el mismo día.
//! 5. El resto entra como nuevo y queda en "Por revisar".

use crate::dates::{date_end, lima_date, lima_noon, to_iso};
use crate::error::Result;
use crate::models::{ExclusionReason, MovementKind, MovementSource};
use crate::money::{Cents, Currency};
use crate::parsers::{AccountBank, AccountStatement, StatementLine};
use crate::services::accounts::{self, BalanceSource};
use crate::services::exclusion::{self, Destinations};
use crate::services::movements::{self, NewMovement};
use crate::services::repeated;
use crate::text::fold;
use crate::Db;
use chrono::{Duration, NaiveDate};
use regex::Regex;
use rusqlite::params;
use serde::Serialize;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

/// Un movimiento de otro de estos bancos no puede ser una línea de esta cuenta.
const BANKS: [&str; 7] = ["bcp", "interbank", "bbva", "io", "cmr", "diners", "scotiabank"];

/// Días permitidos entre la fecha del estado (de proceso) y la de Caudal.
/// Interbank pasa el fin de semana al lunes y llega a 5 días con feriados.
fn window(kind: MovementKind, bank: AccountBank) -> (i64, i64) {
    match (kind, bank) {
        (MovementKind::Expense, AccountBank::Bcp) => (-1, 2),
        (MovementKind::Expense, AccountBank::Interbank) => (-1, 6),
        (MovementKind::Income, _) => (-3, 6),
    }
}
const OWN_TRANSFER_WINDOW: (i64, i64) = (-1, 4);

macro_rules! re {
    ($name:ident, $pattern:literal) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($pattern).expect("regex"));
    };
}
// ITF y mantenimiento de cuenta: no son gasto que el usuario anote.
re!(FEE, r"^ITF [0-9]|^MANT\. CUENTA");
// Glosas de Interbank que pagan tarjetas, cuyas compras ya se contaron.
re!(CARD_PAYMENT, r"^IO\*|^ITF I-BANC E|^BANCO FALABE|^DINERS CLUB");
// Transferencias que el estado muestra sin decir quién envía o recibe.
re!(ANONYMOUS, r"^(TRANSF WEB/APP|TRANSFER BPI|I-BANC)$");
re!(WALLET, r"(?i)^(PAGO )?(YAPE|PLIN|ABON PLIN)");
re!(WALLET_SENDER, r"(?i)^(PAGO )?(ABON )?(YAPE|PLIN)[- ]*(DE )?");
re!(BETWEEN_MY_ACCOUNTS, r"(?i)entre\s+mis\s+cuentas");
re!(REFUND, r"(?i)^DEVOLUCION");

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LineOutcome {
    Fee,
    Existing(String),
    /// Coincide en monto y fecha con este, pero dicen otro nombre.
    Alike(String),
    New { excluded: Option<ExclusionReason>, transfer_of: Option<String> },
}

const FRESH: LineOutcome = LineOutcome::New { excluded: None, transfer_of: None };

#[derive(Debug, Clone)]
struct Candidate {
    id: String,
    kind: MovementKind,
    amount: Cents,
    date: NaiveDate,
    provider: Option<String>,
    counterparty: Option<String>,
    excluded: Option<ExclusionReason>,
    has_mirror: bool,
    /// La persona ya dijo que llegó a esta cuenta.
    sent_here: bool,
    statement: Option<(String, i64)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NewLine {
    pub date: NaiveDate,
    pub description: String,
    /// Positivo = abono.
    pub amount: Cents,
    pub excluded_reason: Option<ExclusionReason>,
}

/// Una línea que se dio por ya anotada solo por su monto y su fecha.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Alike {
    pub row: usize,
    pub date: NaiveDate,
    pub description: String,
    pub amount: Cents,
    /// Con qué movimiento de Caudal coincide.
    pub movement_id: String,
    pub noted_on: NaiveDate,
    pub noted_as: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub bank: AccountBank,
    pub account: String,
    pub period_start: NaiveDate,
    pub period_end: NaiveDate,
    pub currency: Currency,
    /// Lo que quedó en la cuenta al final, y si Caudal ya lo tenía anotado.
    pub closing: Cents,
    pub balance_known: bool,
    pub lines: usize,
    pub fees: usize,
    /// ITF y mantenimiento: entran juntos, en un solo gasto.
    pub fee_total: Cents,
    pub existing: usize,
    /// Nuevos que cuentan en los totales.
    pub created: usize,
    pub created_excluded: usize,
    pub new_expenses: Cents,
    pub new_incomes: Cents,
    pub new_lines: Vec<NewLine>,
    /// Entre las que ya están, o que la persona separó: conviene mirarlas.
    pub alike: Vec<Alike>,
}

/// Filas que, según la persona, no son el movimiento que se les parece.
pub type Separate = BTreeSet<usize>;

fn reference(s: &AccountStatement) -> String {
    format!("{}:{}:{}", s.bank.name().to_lowercase(), s.account, s.period_end)
}

fn load_candidates(db: &Db, s: &AccountStatement) -> Result<Vec<Candidate>> {
    let mut mirrored = db.conn.prepare("select transfer_of from movements where transfer_of is not null")?;
    let mirrored: HashSet<String> = mirrored.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    let mut refs = db.conn.prepare("select id, statement_ref, statement_row from movements where statement_ref is not null")?;
    let mut refs: HashMap<String, (String, i64)> =
        refs.query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?.collect::<rusqlite::Result<_>>()?;
    let account = accounts::of_statement(db, s.bank.name(), &s.account, s.currency)?.map(|a| a.id);
    let filter = movements::Filter {
        currency: Some(s.currency),
        from: Some(lima_noon(s.period_start - Duration::days(11))),
        to: Some(lima_noon(s.period_end + Duration::days(11))),
        ..Default::default()
    };
    Ok(movements::list(db, &filter)?
        .into_iter()
        .map(|m| Candidate {
            has_mirror: mirrored.contains(&m.id),
            sent_here: account.is_some() && m.to_account_id == account,
            statement: refs.remove(&m.id),
            date: lima_date(m.occurred_at),
            id: m.id,
            kind: m.kind,
            amount: m.amount,
            provider: m.provider.map(|p| p.to_lowercase()),
            counterparty: m.counterparty,
            excluded: m.excluded_reason,
        })
        .collect())
}

fn closest<'a>(
    line: &StatementLine,
    pool: impl Iterator<Item = &'a Candidate>,
    (min, max): (i64, i64),
) -> Option<&'a Candidate> {
    pool.map(|c| ((line.date - c.date).num_days(), c))
        .filter(|(d, _)| (min..=max).contains(d))
        // `min_by_key` se queda con el primero de los empatados, como el orden de la lista.
        .min_by_key(|(d, _)| d.abs())
        .map(|(_, c)| c)
}

/// Lo que no dice con quién fue.
const GENERIC: [&str; 24] = [
    "pago", "pagos", "yape", "plin", "abon", "abono", "cargo", "transf", "transferencia", "transfer", "compra", "consumo",
    "tarjeta", "debito", "credito", "visa", "mastercard", "retiro", "cajero", "deposito", "banco", "peru", "lima", "sac",
];

fn names(text: &str) -> Vec<String> {
    fold(text)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 3 && !w.chars().all(|c| c.is_ascii_digit()) && !GENERIC.contains(w))
        .map(str::to_owned)
        .collect()
}

/// `None` = alguno de los dos no dice con quién fue, y no hay cómo comparar.
fn same_name(line: &StatementLine, c: &Candidate) -> Option<bool> {
    if ANONYMOUS.is_match(&line.description) {
        return None;
    }
    let (a, b) = (names(&line.description), names(c.counterparty.as_deref().unwrap_or_default()));
    let close = |x: &String, y: &String| x.starts_with(y.as_str()) || y.starts_with(x.as_str());
    (!a.is_empty() && !b.is_empty()).then(|| a.iter().any(|x| b.iter().any(|y| close(x, y))))
}

/// "PLIN-ANA T": quien envía empieza con el primer nombre de alguno de tus nombres.
fn sent_by_own_first_name(description: &str, own_names: &[String]) -> bool {
    let sender = fold(&WALLET_SENDER.replace(description, ""));
    let sender = sender.trim();
    !sender.is_empty()
        && own_names.iter().any(|n| {
            fold(n).split_whitespace().next().is_some_and(|first| first.len() >= 3 && sender.starts_with(first))
        })
}

fn kind_of(l: &StatementLine) -> MovementKind {
    if l.amount.is_positive() {
        MovementKind::Income
    } else {
        MovementKind::Expense
    }
}

/// Decide, sin escribir nada, qué pasa con cada línea.
fn classify(
    s: &AccountStatement,
    candidates: Vec<Candidate>,
    own_names: &[String],
    destinations: &Destinations,
    separate: &Separate,
) -> Vec<LineOutcome> {
    let bank = s.bank.name().to_lowercase();
    let this_ref = reference(s);
    let account_prefix = format!("{bank}:{}:", s.account);
    // Filas de ESTE estado ya importadas: se reconocen por su número. Las de otro
    // estado de la misma cuenta son otras operaciones reales y nunca cubren una de este.
    let (own, rest): (Vec<_>, Vec<_>) =
        candidates.into_iter().partition(|c| c.statement.as_ref().is_some_and(|(r, _)| *r == this_ref));
    let candidates: Vec<_> = rest
        .into_iter()
        .filter(|c| !c.statement.as_ref().is_some_and(|(r, _)| r.starts_with(&account_prefix)))
        .collect();
    let mut claimed: HashSet<String> = HashSet::new();
    let mut out: Vec<LineOutcome> = s
        .lines
        .iter()
        .enumerate()
        .map(|(row, line)| {
            let already = own.iter().find(|c| c.statement.as_ref().is_some_and(|(_, r)| *r == row as i64));
            match already {
                Some(c) => LineOutcome::Existing(c.id.clone()),
                None if FEE.is_match(&line.description) => LineOutcome::Fee,
                None => FRESH,
            }
        })
        .collect();

    let this_account = |c: &Candidate| match c.provider.as_deref() {
        None => true,
        Some(p) => p == bank || !BANKS.contains(&p),
    };

    // 1. Monto exacto: primero los que dicen el mismo nombre, para que una compra de
    // otro comercio por el mismo monto no se lleve el movimiento que no es suyo.
    for likeness in [Some(true), None, Some(false)] {
        for (row, (l, o)) in s.lines.iter().zip(&mut out).enumerate().filter(|(_, (_, o))| **o == FRESH) {
            if likeness == Some(false) && separate.contains(&row) {
                continue;
            }
            let kind = kind_of(l);
            let pool = candidates.iter().filter(|c| {
                c.kind == kind
                    && c.amount == l.amount.abs()
                    && !claimed.contains(&c.id)
                    && this_account(c)
                    && same_name(l, c) == likeness
            });
            if let Some(c) = closest(l, pool, window(kind, s.bank)) {
                claimed.insert(c.id.clone());
                let id = c.id.clone();
                *o = if likeness == Some(false) { LineOutcome::Alike(id) } else { LineOutcome::Existing(id) };
            }
        }
    }

    // 2. Abonos partidos del mismo día y la misma glosa.
    let mut groups: Vec<Vec<usize>> = vec![];
    for (i, l) in s.lines.iter().enumerate().filter(|(i, l)| out[*i] == FRESH && l.amount.is_positive()) {
        let same = |g: &&mut Vec<usize>| {
            let first = &s.lines[g[0]];
            first.date == l.date && first.description == l.description
        };
        match groups.iter_mut().find(same) {
            Some(g) => g.push(i),
            None => groups.push(vec![i]),
        }
    }
    for group in groups.into_iter().filter(|g| g.len() > 1) {
        let total: Cents = group.iter().map(|i| s.lines[*i].amount).sum();
        let pool = candidates.iter().filter(|c| {
            c.kind == MovementKind::Income && c.amount == total && !claimed.contains(&c.id) && this_account(c)
        });
        if let Some(c) = closest(&s.lines[group[0]], pool, window(MovementKind::Income, s.bank)) {
            claimed.insert(c.id.clone());
            for i in group {
                out[i] = LineOutcome::Existing(c.id.clone());
            }
        }
    }

    // 3. Llegada de una transferencia propia, o devolución de un pago de tarjeta.
    let arrives_here = |from: &str| {
        destinations.iter().any(|(origin, dest)| origin.to_lowercase() == from && dest.to_lowercase() == bank)
    };
    for (i, l) in s.lines.iter().enumerate() {
        if out[i] != FRESH || !l.amount.is_positive() {
            continue;
        }
        let is_origin = |c: &&Candidate| {
            let Some(from) = c.provider.as_deref() else { return false };
            if c.kind != MovementKind::Expense
                || c.amount != l.amount
                || c.excluded != Some(ExclusionReason::OwnTransfer)
                || claimed.contains(&c.id)
            {
                return false;
            }
            if c.sent_here {
                return !c.has_mirror;
            }
            if from == bank {
                return BETWEEN_MY_ACCOUNTS.is_match(c.counterparty.as_deref().unwrap_or_default())
                    && !WALLET.is_match(&l.description);
            }
            // La línea tiene que poder ser tuya: sin nombre, o con el tuyo.
            let could_be_mine =
                ANONYMOUS.is_match(&l.description) || sent_by_own_first_name(&l.description, own_names);
            arrives_here(from) && !c.has_mirror && could_be_mine
        };
        if let Some(c) = closest(l, candidates.iter().filter(is_origin), OWN_TRANSFER_WINDOW) {
            claimed.insert(c.id.clone());
            out[i] = LineOutcome::New {
                excluded: Some(ExclusionReason::OwnTransfer),
                transfer_of: (!c.has_mirror).then(|| c.id.clone()),
            };
            continue;
        }
        // El pago puede estar "usado" por su propia línea: la devolución lo anula.
        let refunded = |c: &&Candidate| {
            c.kind == MovementKind::Expense
                && c.excluded == Some(ExclusionReason::CardPayment)
                && c.amount == l.amount
                && this_account(c)
        };
        if REFUND.is_match(&l.description)
            && closest(l, candidates.iter().filter(refunded), OWN_TRANSFER_WINDOW).is_some()
        {
            out[i] = LineOutcome::New { excluded: Some(ExclusionReason::CardPayment), transfer_of: None };
        }
    }

    // 4. Dinero que solo pasó por la cuenta.
    let passing = LineOutcome::New { excluded: Some(ExclusionReason::OwnTransfer), transfer_of: None };
    for i in 0..out.len() {
        let l = &s.lines[i];
        if out[i] != FRESH || !l.amount.is_positive() || !ANONYMOUS.is_match(&l.description) {
            continue;
        }
        let back = (0..out.len()).find(|j| {
            let o = &s.lines[*j];
            out[*j] == FRESH && o.amount == -l.amount && o.date == l.date && ANONYMOUS.is_match(&o.description)
        });
        if let Some(j) = back {
            out[i] = passing.clone();
            out[j] = passing.clone();
        }
    }

    // 5. Lo nuevo. Un abono sin nombre que Caudal no conoce suele ser plata tuya de
    // otra cuenta: entra excluido pero por revisar, y se incluye con un clic.
    for (l, o) in s.lines.iter().zip(&mut out).filter(|(_, o)| **o == FRESH) {
        let excluded = if !l.amount.is_positive() && CARD_PAYMENT.is_match(&l.description) {
            Some(ExclusionReason::CardPayment)
        } else if l.amount.is_positive() && ANONYMOUS.is_match(&l.description) {
            Some(ExclusionReason::OwnTransfer)
        } else {
            exclusion::detect(Some(&l.description), None, own_names)
        };
        *o = LineOutcome::New { excluded, transfer_of: None };
    }
    out
}

fn summarize(s: &AccountStatement, outcomes: &[LineOutcome], alike: Vec<Alike>, balance_known: bool) -> Summary {
    let new_lines: Vec<NewLine> = s
        .lines
        .iter()
        .zip(outcomes)
        .filter_map(|(l, o)| match o {
            LineOutcome::New { excluded, .. } => Some(NewLine {
                date: l.date,
                description: l.description.clone(),
                amount: l.amount,
                excluded_reason: *excluded,
            }),
            _ => None,
        })
        .collect();
    let counted = || new_lines.iter().filter(|l| l.excluded_reason.is_none());
    Summary {
        bank: s.bank,
        account: s.account.clone(),
        period_start: s.period_start,
        period_end: s.period_end,
        currency: s.currency,
        closing: s.closing,
        balance_known,
        fee_total: fee_total(s, outcomes),
        lines: s.lines.len(),
        fees: outcomes.iter().filter(|o| **o == LineOutcome::Fee).count(),
        existing: outcomes.iter().filter(|o| matches!(o, LineOutcome::Existing(_) | LineOutcome::Alike(_))).count(),
        created: counted().count(),
        created_excluded: new_lines.len() - counted().count(),
        new_expenses: -counted().map(|l| l.amount).filter(|a| a.0 < 0).sum::<Cents>(),
        new_incomes: counted().map(|l| l.amount).filter(|a| a.is_positive()).sum(),
        new_lines,
        alike,
    }
}

/// Lo que el banco cobró, menos lo que devolvió.
fn fee_total(s: &AccountStatement, outcomes: &[LineOutcome]) -> Cents {
    -s.lines.iter().zip(outcomes).filter(|(_, o)| **o == LineOutcome::Fee).map(|(l, _)| l.amount).sum::<Cents>()
}

/// La fila con la que se guardan los cobros del banco: no es ninguna del estado.
const FEE_ROW: i64 = -1;

fn balance_known(db: &Db, s: &AccountStatement) -> Result<bool> {
    match accounts::of_statement(db, s.bank.name(), &s.account, s.currency)? {
        Some(a) => accounts::is_checked(db, &a.id, s.currency, s.period_end),
        None => Ok(false),
    }
}

/// Qué pasa con cada línea, y las que se parecen a algo anotado con otro nombre.
fn plan(db: &Db, s: &AccountStatement, separate: &Separate) -> Result<(Vec<LineOutcome>, Vec<Alike>)> {
    let candidates = load_candidates(db, s)?;
    let (own_names, destinations) = (exclusion::own_names(db)?, exclusion::destinations(db)?);
    let decide = |separate: &Separate| classify(s, candidates.clone(), &own_names, &destinations, separate);
    let outcomes = decide(&Separate::new());
    let doubt = |(row, o): (usize, &LineOutcome)| {
        let LineOutcome::Alike(id) = o else { return None };
        let (l, c) = (&s.lines[row], candidates.iter().find(|c| c.id == *id)?);
        Some(Alike {
            row,
            date: l.date,
            description: l.description.clone(),
            amount: l.amount.abs(),
            movement_id: id.clone(),
            noted_on: c.date,
            noted_as: c.counterparty.clone().unwrap_or_default(),
        })
    };
    let alike = outcomes.iter().enumerate().filter_map(doubt).collect();
    Ok((if separate.is_empty() { outcomes } else { decide(separate) }, alike))
}

/// Lo que haría importar este estado, sin escribir nada.
pub fn preview(db: &Db, s: &AccountStatement, separate: &Separate) -> Result<Summary> {
    let (outcomes, alike) = plan(db, s, separate)?;
    Ok(summarize(s, &outcomes, alike, balance_known(db, s)?))
}

/// Agrega lo que falta, todo o nada, y anota el saldo que imprime el banco. Importar dos veces el mismo estado no duplica.
pub fn import(db: &Db, s: &AccountStatement, separate: &Separate) -> Result<Summary> {
    db.tx(|| {
        let (outcomes, alike) = plan(db, s, separate)?;
        let this_ref = reference(s);
        let known = balance_known(db, s)?;
        let account = accounts::ensure_of_statement(db, s.bank.name(), &s.account, s.currency)?.id;
        let line = |row: i64, date: NaiveDate, description: &str, amount: Cents| NewMovement {
            currency: s.currency,
            source: MovementSource::Statement,
            provider: Some(s.bank.name().into()),
            counterparty: Some(description.to_owned()),
            occurred_at: Some(lima_noon(date)),
            statement: Some((this_ref.clone(), row)),
            account_id: Some(account.clone()),
            ..NewMovement::new(if amount.is_positive() { MovementKind::Income } else { MovementKind::Expense }, amount.abs())
        };
        // El banco manda: de qué cuenta es y con qué fecha la cuenta.
        let post = |id: &str, date: NaiveDate| {
            let sql = "update movements set account_id = ?2, posted_on = ?3 where id = ?1";
            db.conn.execute(sql, params![id, account, date.to_string()])
        };
        for (row, (l, o)) in s.lines.iter().zip(&outcomes).enumerate() {
            let (excluded, transfer_of) = match o {
                LineOutcome::New { excluded, transfer_of } => (excluded, transfer_of),
                LineOutcome::Existing(id) | LineOutcome::Alike(id) => {
                    post(id, l.date)?;
                    continue;
                }
                LineOutcome::Fee => continue,
            };
            let Some(id) = movements::insert(db, line(row as i64, l.date, &l.description, l.amount))? else { continue };
            post(&id, l.date)?;
            // Ya dijo que son dos: "Por revisar" no se lo vuelve a preguntar.
            if let Some(a) = alike.iter().find(|a| a.row == row) {
                repeated::keep_both(db, &id, &a.movement_id)?;
            }
            // El cruce sabe más que la detección por texto: su decisión manda.
            if excluded.is_some() {
                db.conn.execute(
                    "update movements set excluded_at = coalesce(excluded_at, ?1), excluded_reason = ?2,
                            category_id = null, transfer_of = ?3,
                            reviewed_at = case when ?3 is null then reviewed_at else ?1 end
                      where id = ?4",
                    params![to_iso(db.now()), excluded, transfer_of, id],
                )?;
                accounts::place(db, Some(&id))?;
            }
        }
        let fees = fee_total(s, &outcomes);
        if fees != Cents::ZERO {
            if let Some(id) = movements::insert(db, line(FEE_ROW, s.period_end, "Cobros del banco (ITF y mantenimiento)", -fees))? {
                post(&id, s.period_end)?;
                movements::set_reviewed(db, &[id], true)?;
            }
        }
        for (day, balance) in [(s.period_start - Duration::days(1), s.opening), (s.period_end, s.closing)] {
            accounts::check(db, &account, s.currency, date_end(day), balance, BalanceSource::Statement)?;
        }
        Ok(summarize(s, &outcomes, alike, known))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dates::parse_date;
    use crate::services::movements::{create, list, Filter};

    fn preview(db: &Db, s: &AccountStatement) -> Result<Summary> {
        super::preview(db, s, &Separate::new())
    }
    fn import(db: &Db, s: &AccountStatement) -> Result<Summary> {
        super::import(db, s, &Separate::new())
    }

    fn d(s: &str) -> NaiveDate {
        parse_date(s).unwrap()
    }
    fn statement(bank: AccountBank, lines: &[(&str, &str, i64)]) -> AccountStatement {
        AccountStatement {
            bank,
            account: "191-00000000-0-00".into(),
            period_start: d("2026-01-01"),
            period_end: d("2026-01-31"),
            currency: Currency::Pen,
            opening: Cents(100_000),
            closing: Cents(100_000 + lines.iter().map(|l| l.2).sum::<i64>()),
            lines: lines
                .iter()
                .map(|(date, desc, c)| StatementLine { date: d(date), description: (*desc).into(), amount: Cents(*c) })
                .collect(),
        }
    }
    fn has(db: &Db, date: &str, cents: i64, provider: Option<&str>, who: &str) -> String {
        let kind = if cents > 0 { MovementKind::Income } else { MovementKind::Expense };
        create(db, NewMovement {
            occurred_at: Some(lima_noon(d(date))),
            provider: provider.map(Into::into),
            counterparty: Some(who.into()),
            source: MovementSource::Email,
            ..NewMovement::new(kind, Cents(cents.abs()))
        })
        .unwrap()
        .id
    }
    fn names(db: &Db) {
        exclusion::set_own_names(db, &["Ana Torres Quispe".into()]).unwrap();
        exclusion::set_destinations(db, &Destinations::from([("BCP".into(), "Interbank".into())])).unwrap();
    }

    #[test]
    fn no_repite_lo_que_ya_estaba_y_cada_movimiento_cubre_una_linea() {
        let db = Db::in_memory().unwrap();
        has(&db, "2026-01-10", -2_500, None, "almuerzo");
        let s = statement(AccountBank::Bcp, &[
            ("2026-01-11", "Pago YAPE a 1", -2_500),
            ("2026-01-11", "Pago YAPE a 1", -2_500),
            ("2026-01-12", "ITF 0.005%", -5),
        ]);
        let r = import(&db, &s).unwrap();
        assert_eq!((r.existing, r.created, r.fees, r.new_expenses), (1, 1, 1, Cents(2_500)));
        let again = import(&db, &s).unwrap();
        assert_eq!((again.existing, again.created), (2, 0));
        let all = list(&db, &Filter::default()).unwrap();
        assert_eq!(all.len(), 3, "los cobros del banco entran juntos, una sola vez");
        let fee = all.iter().find(|m| m.amount == Cents(5)).unwrap();
        assert_eq!((fee.counterparty.as_deref(), fee.reviewed), (Some("Cobros del banco (ITF y mantenimiento)"), true));
    }

    #[test]
    fn el_mismo_monto_con_otro_nombre_se_muestra_y_se_puede_separar() {
        let db = Db::in_memory().unwrap();
        let taxi = has(&db, "2026-01-10", -2_500, None, "Taxi al centro");
        let store = has(&db, "2026-01-09", -2_500, None, "Bodega Rosita");
        let s = statement(AccountBank::Bcp, &[
            ("2026-01-10", "BODEGA ROSITA LIMA", -2_500),
            ("2026-01-10", "FARMACIA NORTE", -2_500),
            ("2026-01-10", "Pago YAPE a 1", -9_900),
        ]);
        let r = preview(&db, &s).unwrap();
        // La bodega se queda con la suya aunque el taxi sea del mismo día.
        assert_eq!((r.existing, r.created, r.alike.len()), (2, 1, 1));
        let doubt = &r.alike[0];
        assert_eq!((doubt.row, doubt.movement_id.as_str(), doubt.noted_as.as_str()), (1, taxi.as_str(), "Taxi al centro"));
        assert_ne!(doubt.movement_id, store);

        let apart = Separate::from([1]);
        let r = super::preview(&db, &s, &apart).unwrap();
        assert_eq!((r.existing, r.created, r.alike.len()), (1, 2, 1), "separada, sigue a la vista");
        assert_eq!(super::import(&db, &s, &apart).unwrap().created, 2);
        assert!(repeated::pairs(&db).unwrap().is_empty(), "no se lo vuelve a preguntar");
        assert_eq!(import(&db, &s).unwrap().created, 0);
    }

    #[test]
    fn un_movimiento_de_otro_banco_no_cubre_la_linea() {
        let db = Db::in_memory().unwrap();
        has(&db, "2026-01-10", -2_500, Some("BBVA"), "x");
        has(&db, "2026-01-10", -3_000, Some("SUNAT"), "x");
        let s = statement(AccountBank::Bcp, &[("2026-01-10", "A", -2_500), ("2026-01-10", "B", -3_000)]);
        let r = preview(&db, &s).unwrap();
        assert_eq!((r.existing, r.created), (1, 1));
        assert_eq!(list(&db, &Filter::default()).unwrap().len(), 2, "la vista previa no escribe");
    }

    #[test]
    fn respeta_la_ventana_de_dias_de_cada_banco() {
        for (bank, expected) in [(AccountBank::Bcp, 0), (AccountBank::Interbank, 1)] {
            let db = Db::in_memory().unwrap();
            has(&db, "2026-01-10", -100, None, "x");
            assert_eq!(preview(&db, &statement(bank, &[("2026-01-15", "X", -100)])).unwrap().existing, expected);
        }
    }

    #[test]
    fn reconoce_un_sueldo_pagado_en_dos_partes() {
        let db = Db::in_memory().unwrap();
        has(&db, "2026-01-30", 500_000, None, "Sueldo");
        let s = statement(AccountBank::Interbank, &[
            ("2026-01-30", "ABONO HABERES", 300_000),
            ("2026-01-30", "ABONO HABERES", 200_000),
        ]);
        assert_eq!(preview(&db, &s).unwrap().existing, 2);
    }

    #[test]
    fn la_llegada_de_una_transferencia_propia_se_enlaza_y_no_cuenta() {
        let db = Db::in_memory().unwrap();
        let out = has(&db, "2026-01-10", -50_000, Some("BCP"), "PLIN-ANA TORRES QUISPE");
        names(&db);
        exclusion::exclude(&db, std::slice::from_ref(&out), ExclusionReason::OwnTransfer).unwrap();
        exclusion::delete_mirror(&db, &out).unwrap();
        let s = statement(AccountBank::Interbank, &[
            ("2026-01-10", "PLIN-ANA T", 50_000),
            ("2026-01-10", "PLIN-ROSA M", 50_000),
        ]);
        let r = import(&db, &s).unwrap();
        assert_eq!((r.created, r.created_excluded), (1, 1));
        let mine = list(&db, &Filter { excluded: Some(true), kind: Some(MovementKind::Income), ..Default::default() }).unwrap();
        assert_eq!((mine.len(), mine[0].transfer_of.as_deref(), mine[0].reviewed), (1, Some(out.as_str()), true));
    }

    #[test]
    fn lo_que_entra_y_sale_el_mismo_dia_no_cuenta() {
        let db = Db::in_memory().unwrap();
        let s = statement(AccountBank::Interbank, &[
            ("2026-01-10", "I-BANC", 10_000),
            ("2026-01-10", "TRANSF WEB/APP", -10_000),
            ("2026-01-11", "TRANSF WEB/APP", -7_000),
            ("2026-01-12", "TRANSFER BPI", 8_000),
        ]);
        let r = preview(&db, &s).unwrap();
        assert_eq!((r.created, r.created_excluded, r.new_expenses), (1, 3, Cents(7_000)));
    }

    #[test]
    fn el_pago_de_tarjeta_y_su_devolucion_no_cuentan() {
        let db = Db::in_memory().unwrap();
        has(&db, "2026-01-10", -20_000, Some("Interbank"), "Pago Tarjeta ****1234");
        let s = statement(AccountBank::Interbank, &[
            ("2026-01-10", "IO*ANA TORRES", -30_000),
            ("2026-01-10", "PAGO TC", -20_000),
            ("2026-01-12", "DEVOLUCION TC", 20_000),
        ]);
        let r = preview(&db, &s).unwrap();
        assert_eq!((r.existing, r.created, r.created_excluded), (1, 0, 2));
    }

    #[test]
    fn dos_estados_seguidos_con_lineas_iguales_no_se_tapan() {
        let db = Db::in_memory().unwrap();
        let jan = statement(AccountBank::Bcp, &[("2026-01-31", "Pago YAPE a 1", -1_000)]);
        import(&db, &jan).unwrap();
        let feb = AccountStatement {
            period_start: d("2026-02-01"),
            period_end: d("2026-02-28"),
            ..statement(AccountBank::Bcp, &[("2026-02-01", "Pago YAPE a 1", -1_000)])
        };
        assert_eq!(import(&db, &feb).unwrap().created, 1);
    }
}
