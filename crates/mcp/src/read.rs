//! Herramientas de lectura.

use crate::Caudal;
use caudal_core::dates::{lima_date, Period};
use caudal_core::error::{Error, Result};
use caudal_core::models::{Movement, MovementKind};
use caudal_core::money::{Cents, Currency};
use caudal_core::services::movements::{self, Filter, Pick};
use caudal_core::services::names::{category_id, means_none, tag_id};
use caudal_core::services::reports::{self, Slice};
use caudal_core::services::{accounts, allocations, budgets, categories, deductions, forecast, people, receivables, recurring, tags, taxes};
use caudal_core::Db;
use chrono::{Datelike, NaiveDate};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::{schemars, tool, tool_router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};

const MAX_ROWS: usize = 200;
const MAX_PEOPLE: usize = 25;

#[derive(Deserialize, schemars::JsonSchema)]
pub struct MonthArgs {
    /// Mes en formato AAAA-MM. Sin él, el mes actual.
    period: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SearchArgs {
    /// Fecha inicial inclusive, AAAA-MM-DD.
    from: Option<NaiveDate>,
    /// Fecha final inclusive, AAAA-MM-DD.
    to: Option<NaiveDate>,
    /// income = ingreso, expense = gasto.
    kind: Option<MovementKind>,
    /// Nombre de una categoría, o "Sin categoría".
    category: Option<String>,
    /// Banco o billetera, tal como aparece en los movimientos.
    provider: Option<String>,
    /// Nombre de una de sus cuentas o tarjetas (ver «cuentas»).
    account: Option<String>,
    /// Nombre de una etiqueta.
    tag: Option<String>,
    /// Texto libre sobre comercio y nota.
    search: Option<String>,
    /// Incluir los que no cuentan en los totales. Por defecto, no.
    #[serde(default)]
    include_excluded: bool,
    /// Máximo de filas: 50 por defecto, 200 como mucho.
    limit: Option<usize>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct TrendArgs {
    /// Cuántos meses hacia atrás: 12 por defecto, 36 como mucho.
    months: Option<u32>,
    /// Nombre de una categoría para ver solo su evolución.
    category: Option<String>,
    /// Con «category»: hace falta si el nombre existe para ingresos y para gastos.
    kind: Option<MovementKind>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct CategoryTotalsArgs {
    /// Fecha inicial inclusive, AAAA-MM-DD.
    from: NaiveDate,
    /// Fecha final inclusive, AAAA-MM-DD.
    to: NaiveDate,
    /// Por defecto, gastos.
    kind: Option<MovementKind>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct ReceivablesArgs {
    /// Incluir también lo ya cobrado o cerrado. Por defecto, solo lo abierto.
    #[serde(default)]
    all: bool,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct YearArgs {
    /// Año de cuatro cifras. Sin él, el actual.
    year: Option<i32>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct RangeArgs {
    /// Fecha inicial inclusive, AAAA-MM-DD. Sin ella, el 1 de enero.
    from: Option<NaiveDate>,
    /// Fecha final inclusive, AAAA-MM-DD. Sin ella, hoy.
    to: Option<NaiveDate>,
}

/// Montos por moneda: `{"PEN": "120.00"}`.
fn per_currency(items: impl IntoIterator<Item = (Currency, Cents)>) -> BTreeMap<Currency, Cents> {
    let mut out = BTreeMap::new();
    for (currency, amount) in items {
        *out.entry(currency).or_insert(Cents::ZERO) += amount;
    }
    out
}

fn percent_of(part: Cents, whole: Cents) -> f64 {
    (part.ratio(whole) * 1000.0).round() / 10.0
}

pub(crate) fn row(m: &Movement, names: &HashMap<String, String>) -> Value {
    let mut v = json!({
        "id": m.id,
        "date": lima_date(m.occurred_at),
        "kind": m.kind,
        "amount": m.amount,
        "currency": m.currency,
        "counterparty": m.counterparty,
        "provider": m.provider,
        "category": m.category_id.as_ref().and_then(|id| names.get(id)),
    });
    let extra = [
        ("installments", m.installments.map(|n| json!(n))),
        ("note", m.note.as_ref().map(|n| json!(n))),
        ("tags", (!m.tags.is_empty()).then(|| m.tags.iter().map(|t| json!(t.name)).collect())),
        ("excluded", m.excluded.then(|| m.excluded_reason.map_or(json!("manual"), |r| json!(r)))),
        ("pendingReview", (!m.reviewed).then_some(json!(true))),
        ("fxRate", m.fx_rate.map(|r| json!(r))),
        ("refunded", m.refunded.is_positive().then(|| json!(m.refunded))),
        ("refundOf", m.refund_of.as_ref().map(|id| json!(id))),
        ("split", (!m.parts.is_empty()).then(|| {
            let name = |c: Option<&str>| c.and_then(|id| names.get(id)).cloned();
            m.shares().into_iter().map(|(c, a)| json!({"category": name(c), "amount": a})).collect()
        })),
    ];
    for (key, value) in extra {
        if let Some(value) = value {
            v[key] = value;
        }
    }
    v
}

fn period(db: &Db, text: Option<&str>) -> Result<Period> {
    match text {
        Some(s) => Period::parse(s).ok_or_else(|| Error::invalid(format!("Mes inválido «{s}»: usa AAAA-MM"))),
        None => Ok(Period::of_date(db.today())),
    }
}

fn slices(total: Cents, list: &[Slice]) -> Vec<Value> {
    list.iter()
        .map(|s| json!({"name": s.name, "total": s.total, "count": s.count, "percent": percent_of(s.total, total)}))
        .collect()
}

/// Lo gastado y lo recibido por moneda, sin lo no contabilizado.
fn sums(s: &reports::Summary) -> Value {
    s.currencies.iter().map(|(c, t)| (c.code().to_owned(), json!({"expense": t.expense.total, "income": t.income.total}))).collect()
}

fn search(db: &Db, a: &SearchArgs) -> Result<Value> {
    let base = match (a.from, a.to) {
        (from, to) if from.is_some() || to.is_some() => {
            let (min, max) = (NaiveDate::from_ymd_opt(1990, 1, 1), NaiveDate::from_ymd_opt(2200, 1, 1));
            Filter::days(from.or(min).unwrap_or_default(), to.or(max).unwrap_or_default())
        }
        _ => Filter::default(),
    };
    let category = match a.category.as_deref() {
        Some(name) if means_none(name) => Some(Pick::None),
        Some(name) => Some(Pick::Is(category_id(db, name, a.kind)?)),
        None => None,
    };
    let limit = a.limit.unwrap_or(50).clamp(1, MAX_ROWS);
    let filter = Filter {
        kind: a.kind,
        category,
        tag: a.tag.as_deref().map(|t| tag_id(db, t).map(Pick::Is)).transpose()?,
        provider: a.provider.clone().map(Pick::Is),
        account: a.account.as_deref().map(|n| accounts::find(db, n)).transpose()?.map(|a| Pick::Is(a.id)),
        excluded: (!a.include_excluded).then_some(false),
        query: a.search.clone(),
        ..base
    };
    let total = movements::count(db, &filter)?;
    let every = reports::summary(db, &filter)?;
    let left_out = movements::count(db, &Filter { excluded: Some(true), ..filter.clone() })?;
    let rows = movements::list(db, &Filter { limit: Some(limit), ..filter })?;
    let names = reports::category_names(db)?;
    Ok(json!({
        "count": rows.len(),
        "total": total,
        // Ya sumado: un modelo chico se equivoca hasta con dos montos.
        "sumOfThese": sums(&reports::summarize(&rows, &names)),
        "sumOfTotal": sums(&every),
        // Con include_excluded salen en la lista, pero ninguna suma los cuenta.
        "notInAnySum": if a.include_excluded { left_out } else { 0 },
        "movements": rows.iter().map(|m| row(m, &names)).collect::<Vec<_>>(),
    }))
}

fn trends(db: &Db, a: &TrendArgs) -> Result<Value> {
    let end = Period::of_date(db.today());
    let months = a.months.unwrap_or(12).clamp(1, 36);
    let Some(name) = &a.category else {
        let out: BTreeMap<_, Vec<_>> = reports::monthly_trends(db, end, months)?
            .into_iter()
            .map(|(currency, points)| {
                let points = points.iter().map(|p| {
                    json!({"period": p.period, "income": p.income, "expense": p.expense, "savings": p.income - p.expense})
                });
                (currency, points.collect())
            })
            .collect();
        return Ok(json!(out));
    };
    let id = category_id(db, name, a.kind)?;
    let kind = categories::get(db, &id)?.kind;
    let periods = end.shift(1 - months as i32).through(end);
    let out: BTreeMap<_, Vec<_>> = reports::category_trends(db, kind, end, months)?
        .into_iter()
        .filter_map(|(currency, list)| {
            let trend = list.into_iter().find(|t| t.category_id.as_ref() == Some(&id))?;
            let points = periods.iter().zip(&trend.totals).map(|(p, t)| json!({"period": p, "total": t}));
            Some((currency, points.collect()))
        })
        .collect();
    Ok(json!({"category": name, "kind": kind, "byCurrency": out}))
}

fn allocations_at(db: &Db, at: Period) -> Result<Value> {
    let list = allocations::summary(db, at.first_day().year(), true)?;
    let rows: Vec<_> = list
        .iter()
        .map(|y| {
            let by_currency: BTreeMap<_, _> = y
                .currencies
                .iter()
                .map(|c| {
                    let until = || y.months.iter().filter(|m| m.period <= at).filter_map(|m| m.by_currency.get(c));
                    let month = y.months.iter().find(|m| m.period == at).and_then(|m| m.by_currency.get(c));
                    let year = json!({
                        "due": until().map(|t| t.due).sum::<Cents>(),
                        "paid": until().map(|t| t.paid).sum::<Cents>(),
                    });
                    (c, json!({"month": month, "yearToDate": year, "balance": month.map(|t| t.balance)}))
                })
                .collect();
            let a = &y.allocation;
            json!({
                "name": a.name, "percent": a.percent, "enabled": a.enabled, "startsOn": a.starts_on,
                "byCurrency": by_currency,
            })
        })
        .collect();
    Ok(json!({"month": at, "allocations": rows}))
}

fn owed(db: &Db, all: bool) -> Result<Value> {
    let list = if all { receivables::list(db)? } else { receivables::list_open(db)? };
    let open = list.iter().filter(|r| r.status == receivables::Status::Open).map(|r| (r.currency, r.remaining));
    let rows: Vec<_> = list
        .iter()
        .map(|r| {
            let installments: Vec<_> = r
                .installments
                .iter()
                .map(|i| {
                    json!({"dueOn": i.due_on, "promisedOn": i.promised_on, "amount": i.amount, "paid": i.paid,
                           "status": i.status})
                })
                .collect();
            json!({
                "id": r.id, "counterparty": r.counterparty, "description": r.description, "currency": r.currency,
                "status": r.status, "total": r.total, "collected": r.paid, "pending": r.remaining,
                "nextDueOn": r.next_due_on, "nextAmount": r.next_amount, "installments": installments,
            })
        })
        .collect();
    Ok(json!({"totalPending": per_currency(open), "receivables": rows}))
}

fn budget(db: &Db, a: &MonthArgs) -> Result<Value> {
    let period = period(db, a.period.as_deref())?;
    let rows: Vec<_> = budgets::progress(db, period)?
        .into_iter()
        .map(|p| {
            json!({
                "category": p.budget.category_id.as_ref().map(|_| &p.budget.name),
                "currency": p.budget.currency,
                "monthly": p.budget.amount,
                "carriedOver": p.budget.carry.then_some(p.carried),
                "spent": p.spent,
                "left": p.left,
            })
        })
        .collect();
    Ok(json!({"period": period, "budgets": rows}))
}

fn all_accounts(db: &Db) -> Result<Value> {
    let (mut rows, mut every) = (vec![], vec![]);
    for a in accounts::list(db)? {
        let standings = accounts::standings(db, &a)?;
        let balances: Vec<_> = standings
            .iter()
            .map(|s| {
                let mut v = json!({"currency": s.currency, "balance": s.balance, "checkedOn": lima_date(s.checked_at)});
                if let Some(gap) = s.gap {
                    v["unexplained"] = json!({"amount": gap, "since": s.gap_since.map(lima_date)});
                }
                if let Some(b) = &s.bill {
                    v["toPay"] = json!({"amount": b.amount, "dueOn": b.due_on});
                    v["openCycle"] = json!({"spent": b.running, "closesOn": b.closes_on});
                }
                v
            })
            .collect();
        rows.push(json!({"name": a.name, "kind": a.kind, "bank": a.provider, "balances": balances}));
        every.extend(standings);
    }
    let t = accounts::totals(db, &every)?;
    let ahead: Vec<_> = forecast::forecast(db, forecast::DAYS)?
        .into_iter()
        .map(|f| json!({"currency": f.currency, "events": f.events, "endsWith": f.last, "shortOn": f.short_on, "shortBy": f.short_by}))
        .collect();
    Ok(json!({"accounts": rows, "have": t.have, "owe": t.owe, "netPen": t.net_pen, "next30Days": ahead}))
}

fn tax_year(db: &Db, year: i32) -> Result<Value> {
    let (t, d) = (taxes::summary(db, year)?, deductions::summary(db, year)?);
    let months: Vec<_> = t
        .months
        .iter()
        .filter(|m| m.receipt_count > 0 || m.paid.is_some())
        .map(|m| {
            json!({
                "period": m.period, "receipts": m.receipt_count, "grossPen": m.gross_pen, "withheldPen": m.withheld_pen,
                "uncollectedPen": m.uncollected_pen, "usdNotCounted": m.foreign_count, "advancePen": m.advance_pen, "duePen": m.due_pen, "status": m.status, "dueDate": m.due_date,
                "paid": m.paid.as_ref().map(|p| json!({"amount": p.amount, "paidOn": p.paid_on, "source": p.source})),
            })
        })
        .collect();
    let concepts: Vec<_> = d
        .concepts
        .iter()
        .map(|c| {
            json!({"name": c.label, "rate": c.rate, "spentPen": c.spent_pen, "deductiblePen": c.deductible_pen,
                   "count": c.movement_count})
        })
        .collect();
    Ok(json!({
        "year": year,
        "fourthCategory": {
            // El RUC no hace falta para responder: no sale de aquí.
            "hasRuc": t.ruc.is_some(), "rate": t.rate, "monthlyThresholdPen": t.monthly_threshold_pen,
            "annualThresholdPen": t.annual_threshold_pen, "suspendedFrom": t.suspended_from, "grossPen": t.gross_pen,
            "withheldPen": t.withheld_pen, "estimatedDuePen": t.due_pen, "recordedPaidPen": t.paid_pen, "months": months,
        },
        "deduction3Uit": {
            "uitPen": d.uit_value, "capPen": d.cap_pen, "deductiblePen": d.deductible_pen, "countedPen": d.counted_pen,
            "remainingPen": d.remaining_pen, "concepts": concepts,
        },
    }))
}

fn people_between(db: &Db, a: &RangeArgs) -> Result<Value> {
    let (start, today) = people::default_range(db);
    let (from, to) = (a.from.unwrap_or(start), a.to.unwrap_or(today));
    let report = people::report(db, from, to)?;
    let rows = |list: &[people::Person]| -> Vec<Value> {
        list.iter()
            .take(MAX_PEOPLE)
            .map(|p| {
                json!({"name": p.name, "count": p.count, "totals": p.totals, "totalPen": p.total_pen,
                       "firstDate": p.first_date, "lastDate": p.last_date, "category": p.category_name, "owed": p.owed})
            })
            .collect()
    };
    Ok(json!({
        "from": from, "to": to, "sent": rows(&report.sent), "received": rows(&report.received),
        "sentPeople": report.sent.len(), "receivedPeople": report.received.len(),
    }))
}

#[tool_router(router = read_tools, vis = "pub(crate)")]
impl Caudal {
    #[tool(
        name = "resumen_mes",
        description = "Ingresos, gastos y balance de un mes, por moneda, con el desglose por categoría y por banco, y cuántos movimientos faltan revisar (igual cuentan). Los movimientos no contabilizados (entre cuentas propias, pagos de tarjeta) quedan fuera.",
        annotations(title = "Resumen del mes", read_only_hint = true, open_world_hint = false)
    )]
    fn month_summary(&self, Parameters(a): Parameters<MonthArgs>) -> CallToolResult {
        self.json(|db| {
            let period = period(db, a.period.as_deref())?;
            let s = reports::summary(db, &Filter::month(period))?;
            let by_currency: BTreeMap<_, _> = s
                .currencies
                .iter()
                .map(|(c, v)| {
                    let side = |k: &reports::KindTotals| {
                        json!({"total": k.total, "count": k.count, "byCategory": slices(k.total, &k.by_category),
                               "byProvider": slices(k.total, &k.by_provider)})
                    };
                    (c, json!({"income": side(&v.income), "expense": side(&v.expense), "balance": v.net()}))
                })
                .collect();
            let pending = movements::count(db, &Filter { reviewed: Some(false), ..Filter::month(period) })?;
            Ok(json!({"period": period, "byCurrency": by_currency, "pendingReview": pending}))
        })
    }

    #[tool(
        name = "buscar_movimientos",
        description = "Movimientos uno por uno, del más reciente al más antiguo, con filtros opcionales. «total» dice cuántos hay aunque se muestren menos. Trae las sumas hechas: sumOfThese es de los que se muestran y sumOfTotal de todos.",
        annotations(title = "Buscar movimientos", read_only_hint = true, open_world_hint = false)
    )]
    fn search_movements(&self, Parameters(a): Parameters<SearchArgs>) -> CallToolResult {
        self.json(|db| search(db, &a))
    }

    #[tool(
        name = "tendencias",
        description = "Ingresos, gastos y ahorro mes a mes por moneda, hasta el mes actual. Con una categoría, solo su total mensual.",
        annotations(title = "Tendencias mensuales", read_only_hint = true, open_world_hint = false)
    )]
    fn trends(&self, Parameters(a): Parameters<TrendArgs>) -> CallToolResult {
        self.json(|db| trends(db, &a))
    }

    #[tool(
        name = "gasto_por_categoria",
        description = "Total por categoría en un rango de fechas, de mayor a menor y por moneda, con su porcentaje.",
        annotations(title = "Totales por categoría", read_only_hint = true, open_world_hint = false)
    )]
    fn category_totals(&self, Parameters(a): Parameters<CategoryTotalsArgs>) -> CallToolResult {
        self.json(|db| {
            let kind = a.kind.unwrap_or(MovementKind::Expense);
            let s = reports::summary(db, &Filter { kind: Some(kind), ..Filter::days(a.from, a.to) })?;
            let by_currency: BTreeMap<_, _> = s
                .currencies
                .iter()
                .map(|(c, v)| (c, v.of(kind)))
                .map(|(c, t)| (c, json!({"total": t.total, "categories": slices(t.total, &t.by_category)})))
                .collect();
            Ok(json!({"from": a.from, "to": a.to, "kind": kind, "byCurrency": by_currency}))
        })
    }

    #[tool(
        name = "apartados",
        description = "Apartados: la parte de cada ingreso que se reserva para algo (diezmo, ahorro, impuestos). Por cada uno: lo que corresponde (due), lo apartado (paid) y lo pendiente (pending; negativo = adelantado) del mes, el acumulado del año y el saldo (balance) al cierre de ese mes.",
        annotations(title = "Apartados", read_only_hint = true, open_world_hint = false)
    )]
    fn allocations(&self, Parameters(a): Parameters<MonthArgs>) -> CallToolResult {
        self.json(|db| allocations_at(db, period(db, a.period.as_deref())?))
    }

    #[tool(
        name = "presupuesto",
        description = "Cuánto quiere gastar la persona al mes por categoría (category nulo = todo el mes), cuánto lleva y cuánto le queda (left negativo = se pasó).",
        annotations(title = "Presupuesto", read_only_hint = true, open_world_hint = false)
    )]
    fn budget(&self, Parameters(a): Parameters<MonthArgs>) -> CallToolResult {
        self.json(|db| budget(db, &a))
    }

    #[tool(
        name = "cuentas",
        description = "Cuánto hay en cada cuenta y cuánto se debe en cada tarjeta (saldo negativo = se debe), lo que toca pagar y cuándo (toPay), lo que va del ciclo abierto, y el total (have, owe, netPen). unexplained: lo que no calzó con el banco. next30Days: lo que quedaría con los pagos y cobros que ya tienen fecha, sin adivinar otros gastos; shortOn = el día en que no alcanzaría. Sin balances = la persona todavía no anotó su saldo.",
        annotations(title = "Cuentas y tarjetas", read_only_hint = true, open_world_hint = false)
    )]
    fn accounts(&self) -> CallToolResult {
        self.json(all_accounts)
    }

    #[tool(
        name = "por_cobrar",
        description = "Lo que le deben a la persona, con sus cuotas. No cuenta como ingreso hasta que se cobra.",
        annotations(title = "Por cobrar", read_only_hint = true, open_world_hint = false)
    )]
    fn receivables(&self, Parameters(a): Parameters<ReceivablesArgs>) -> CallToolResult {
        self.json(|db| owed(db, a.all))
    }

    #[tool(
        name = "impuestos",
        description = "Renta de cuarta categoría de un año, según los recibos por honorarios guardados: por mes, bruto, retenido, pago a cuenta del 8 %, lo que tocaría pagar, vencimiento y si ya se pagó. También el avance de la deducción adicional de 3 UIT por concepto. Son estimaciones: SUNAT tiene la última palabra. null = dato que todavía no se conoce.",
        annotations(title = "Impuestos", read_only_hint = true, open_world_hint = false)
    )]
    fn taxes(&self, Parameters(a): Parameters<YearArgs>) -> CallToolResult {
        self.json(|db| tax_year(db, a.year.unwrap_or(db.today().year())))
    }

    #[tool(
        name = "personas",
        description = "A quiénes les envió dinero (sent) y de quiénes recibió (received) en un rango de fechas: cuántas veces, totales por moneda, equivalente en soles, primera y última fecha, y lo que aún le deben (owed). Las 25 principales de cada lado.",
        annotations(title = "Personas", read_only_hint = true, open_world_hint = false)
    )]
    fn people(&self, Parameters(a): Parameters<RangeArgs>) -> CallToolResult {
        self.json(|db| people_between(db, &a))
    }

    #[tool(
        name = "recurrentes",
        description = "Movimientos que se repiten cada mes: monto, día, desde cuándo, hasta cuándo y cuántos se generaron.",
        annotations(title = "Movimientos recurrentes", read_only_hint = true, open_world_hint = false)
    )]
    fn recurring(&self) -> CallToolResult {
        self.json(|db| {
            let names = reports::category_names(db)?;
            let rows: Vec<_> = recurring::list(db)?
                .iter()
                .map(|r| {
                    json!({
                        "id": r.id, "kind": r.kind, "amount": r.amount, "currency": r.currency, "counterparty": r.counterparty,
                        "note": r.note, "category": r.category_id.as_ref().and_then(|id| names.get(id)),
                        "dayOfMonth": r.day_of_month, "startPeriod": r.start_period, "endPeriod": r.end_period,
                        "active": !r.ended, "generatedCount": r.generated_count,
                    })
                })
                .collect();
            Ok(json!(rows))
        })
    }

    #[tool(
        name = "categorias_y_etiquetas",
        description = "Nombres válidos de categorías (de gasto y de ingreso), etiquetas y bancos, para usarlos en las demás herramientas.",
        annotations(title = "Categorías y etiquetas", read_only_hint = true, open_world_hint = false)
    )]
    fn names(&self) -> CallToolResult {
        self.json(|db| {
            let all = categories::list(db)?;
            let of = |kind| all.iter().filter(|c| c.kind == kind).map(|c| c.name.as_str()).collect::<Vec<_>>();
            let tags: Vec<_> = tags::list(db)?.into_iter().map(|t| t.tag.name).collect();
            Ok(json!({
                "expenseCategories": of(MovementKind::Expense),
                "incomeCategories": of(MovementKind::Income),
                "tags": tags,
                "providers": movements::providers(db)?,
            }))
        })
    }
}
