//! Estado de cuenta en PDF: los movimientos de un filtro, con sus totales.
//!
//! Aquí se decide qué dice el documento, como datos simples que se pueden probar;
//! `draw` solo lo dibuja.

mod draw;

use crate::dates::{lima_date, short_date, Period, LIMA_OFFSET_HOURS, MONTHS};
use crate::error::Result;
use crate::models::{Category, Movement, MovementKind};
use crate::money::{format_money, Cents, Currency};
use crate::services::movements::{self, Filter, Pick};
use crate::services::reports::{self, CurrencySummary};
use crate::services::{categories, tags};
use crate::text::clean;
use crate::Db;
use chrono::{DateTime, Datelike, Duration, Utc};
use std::collections::HashMap;

/// Filas del detalle: más allá, el documento avisa que está recortado.
const MAX_ROWS: usize = 1500;

struct Model {
    period: String,
    /// Nombre o correo de quién es el estado de cuenta.
    owner: Option<String>,
    generated_at: String,
    /// Filtros activos: sin decirlos, el lector creería que esto es todo.
    filters: Option<String>,
    blocks: Vec<Block>,
    global: Option<Global>,
    notices: Vec<String>,
    rows: Vec<Line>,
}

#[derive(Debug, PartialEq)]
struct Totals {
    label: &'static str,
    income: String,
    expense: String,
    balance: String,
    negative: bool,
}

struct Block {
    totals: Totals,
    bars: Vec<Bar>,
}

/// Todo convertido a soles; solo aparece si hay dólares.
struct Global {
    totals: Totals,
    warning: Option<String>,
}

#[derive(Debug, PartialEq)]
struct Bar {
    name: String,
    amount: String,
    /// Largo respecto de la barra mayor, de 0 a 1.
    ratio: f64,
    /// Posición de la categoría en `categories::list`: de ahí sale su color, igual
    /// que en la app. `None` = sin categoría.
    color: Option<usize>,
}

#[derive(Debug, PartialEq)]
struct Line {
    date: String,
    merchant: String,
    category: String,
    amount: String,
    kind: MovementKind,
    /// Aparece en el detalle pero no suma.
    excluded: bool,
}

/// PDF con los movimientos que cumplen el filtro, del más nuevo al más antiguo.
/// Ignora `limit` y `offset`: un estado de cuenta es del período entero.
pub fn export(db: &Db, filter: &Filter, owner: Option<&str>) -> Result<Vec<u8>> {
    draw::render(&model(db, filter, owner)?)
}

fn totals(label: &'static str, currency: Currency, income: Cents, expense: Cents) -> Totals {
    let balance = income - expense;
    Totals {
        label,
        income: format_money(currency, income),
        expense: format_money(currency, expense),
        balance: format_money(currency, balance),
        negative: balance < Cents::ZERO,
    }
}

fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn model(db: &Db, filter: &Filter, owner: Option<&str>) -> Result<Model> {
    let all = movements::list(db, &Filter { limit: None, offset: 0, ..filter.clone() })?;
    let categories = categories::list(db)?;
    let names: HashMap<String, String> = categories.iter().map(|c| (c.id.clone(), c.name.clone())).collect();
    let summary = reports::summarize_in(&all, &names, filter.category.as_ref());

    let mut notices = vec![];
    let excluded = all.iter().filter(|m| m.excluded).count();
    if excluded > 0 {
        let marked = count(excluded, "movimiento marcado", "movimientos marcados");
        notices.push(format!(
            "{marked} como no contabilizable: aparecen en el detalle pero no suman a los totales."
        ));
    }
    if all.len() > MAX_ROWS {
        notices.push(format!(
            "Mostrando los primeros {MAX_ROWS} de {} movimientos; los totales sí los incluyen todos. Usa un rango de \
             fechas más corto o exporta el CSV para verlos todos.",
            all.len()
        ));
    }
    if all.is_empty() {
        notices.push("No hay movimientos que coincidan con estos filtros.".into());
    }

    let g = summary.global;
    Ok(Model {
        period: period_label(filter),
        owner: clean(owner),
        generated_at: long_datetime(db.now()),
        filters: describe_filters(db, filter, &names)?,
        blocks: summary.currencies.iter().map(|(currency, s)| block(*currency, s, &categories)).collect(),
        global: g.has_usd.then(|| Global {
            totals: totals("Total aprox. en soles", Currency::Pen, g.income, g.expense),
            warning: (g.unconverted_usd > 0).then(|| {
                let missing = count(g.unconverted_usd, "movimiento", "movimientos");
                format!("{missing} en US$ sin tipo de cambio, no incluidos en este total")
            }),
        }),
        notices,
        rows: all.iter().take(MAX_ROWS).map(|m| line(m, &names, filter.category.as_ref())).collect(),
    })
}

fn block(currency: Currency, s: &CurrencySummary, categories: &[Category]) -> Block {
    let label = match currency {
        Currency::Pen => "Soles · PEN",
        Currency::Usd => "Dólares · USD",
    };
    // Si solo hay ingresos, el desglose es de ingresos.
    let slices = if s.expense.by_category.is_empty() { &s.income.by_category } else { &s.expense.by_category };
    let largest = slices.iter().map(|x| x.total).max().unwrap_or_default();
    let bars = slices.iter().map(|x| Bar {
        name: x.name.clone(),
        amount: format_money(currency, x.total),
        ratio: x.total.ratio(largest),
        color: categories.iter().position(|c| Some(&c.id) == x.key.as_ref()),
    });
    Block { totals: totals(label, currency, s.income.total, s.expense.total), bars: bars.collect() }
}

fn line(m: &Movement, names: &HashMap<String, String>, only: Option<&Pick>) -> Line {
    let text = |t: &Option<String>| clean(t.as_deref());
    let sign = if m.kind == MovementKind::Expense { "-" } else { "" };
    Line {
        date: lima_date(m.occurred_at).format("%d/%m/%Y").to_string(),
        merchant: text(&m.counterparty).or_else(|| text(&m.note)).unwrap_or_else(|| "Sin detalle".into()),
        category: m
            .shares()
            .iter()
            .map(|(c, _)| c.and_then(|id| names.get(id)).map_or("Sin categoría", String::as_str))
            .collect::<Vec<_>>()
            .join(" + "),
        // El detalle suma lo mismo que los totales.
        amount: format!("{sign}{}", format_money(m.currency, movements::counted(m, only))),
        kind: m.kind,
        excluded: m.excluded,
    }
}

/// "1 de julio de 2026, 10:00", en hora de Lima.
fn long_datetime(at: DateTime<Utc>) -> String {
    let day = lima_date(at);
    let time = (at - Duration::hours(LIMA_OFFSET_HOURS)).format("%H:%M");
    format!("{} de {} de {}, {time}", day.day(), MONTHS[day.month0() as usize], day.year())
}

fn period_label(filter: &Filter) -> String {
    match (filter.from.map(lima_date), filter.to.map(lima_date)) {
        (None, None) => "Todos los movimientos".into(),
        (Some(from), None) => format!("Desde {}", short_date(from)),
        (None, Some(to)) => format!("Hasta {}", short_date(to)),
        (Some(from), Some(to)) => {
            let month = Period::of_date(from);
            if (from, to) == (month.first_day(), month.last_day()) {
                month.label()
            } else if from == to {
                short_date(from)
            } else {
                format!("{} - {}", short_date(from), short_date(to))
            }
        }
    }
}

fn describe_filters(db: &Db, f: &Filter, categories: &HashMap<String, String>) -> Result<Option<String>> {
    let mut parts: Vec<String> = vec![];
    parts.extend(f.kind.map(|k| match k {
        MovementKind::Income => "Solo ingresos".into(),
        MovementKind::Expense => "Solo gastos".into(),
    }));
    parts.extend(f.currency.map(|c| match c {
        Currency::Pen => "Solo soles".into(),
        Currency::Usd => "Solo dólares".into(),
    }));
    parts.extend(f.category.as_ref().map(|c| match c {
        Pick::None => "Sin categoría".into(),
        Pick::Is(id) => format!("Categoría: {}", categories.get(id).map_or("desconocida", String::as_str)),
    }));
    match &f.tag {
        Some(Pick::None) => parts.push("Sin etiquetas".into()),
        Some(Pick::Is(id)) => {
            let tag = tags::list(db)?.into_iter().find(|t| t.tag.id == *id);
            parts.push(format!("Etiqueta: {}", tag.map_or("desconocida".into(), |t| t.tag.name)));
        }
        None => {}
    }
    parts.extend(f.provider.as_ref().map(|p| match p {
        Pick::None => "Origen: manual".into(),
        Pick::Is(name) => format!("Proveedor: {name}"),
    }));
    parts.extend(f.excluded.map(|only| {
        if only { "Solo no contabilizables".into() } else { "Sin los no contabilizables".into() }
    }));
    parts.extend(f.reviewed.map(|yes| if yes { "Solo revisados".into() } else { "Solo por revisar".into() }));
    parts.extend(clean(f.query.as_deref()).map(|q| format!("Búsqueda: «{q}»")));
    Ok((!parts.is_empty()).then(|| parts.join(" · ")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dates::{from_iso, parse_date};
    use crate::money::FxRate;
    use crate::services::movements::{NewMovement, Patch};

    fn db() -> Db {
        Db::in_memory().unwrap().with_clock(|| from_iso("2026-07-01T15:00:00Z").unwrap())
    }
    fn add(db: &Db, new: NewMovement) -> String {
        movements::create(db, new).unwrap().id
    }
    fn usd(cents: i64, rate: Option<i64>) -> NewMovement {
        NewMovement { currency: Currency::Usd, fx_rate: rate.map(FxRate), ..NewMovement::expense(Cents(cents)) }
    }
    fn whole(db: &Db) -> Model {
        model(db, &Filter::default(), None).unwrap()
    }

    #[test]
    fn suma_ingresos_gastos_y_balance_por_moneda() {
        let db = db();
        add(&db, NewMovement::income(Cents(50_000)));
        add(&db, NewMovement::expense(Cents(12_050)));
        let m = whole(&db);
        assert_eq!(m.blocks.len(), 1);
        let expected = Totals {
            label: "Soles · PEN",
            income: "S/ 500.00".into(),
            expense: "S/ 120.50".into(),
            balance: "S/ 379.50".into(),
            negative: false,
        };
        assert_eq!(m.blocks[0].totals, expected);
        assert!(m.global.is_none(), "todo en soles: el total global solo repetiría");
        add(&db, NewMovement::expense(Cents(50_000)));
        let totals = &whole(&db).blocks[0].totals;
        assert_eq!((totals.balance.as_str(), totals.negative), ("S/ -120.50", true));
    }

    #[test]
    fn lo_no_contabilizable_se_ve_pero_no_suma() {
        let db = db();
        add(&db, NewMovement::expense(Cents(10_000)));
        let id = add(&db, NewMovement::expense(Cents(99_900)));
        movements::update(&db, &id, Patch { excluded: Some(true), ..Default::default() }).unwrap();
        let m = whole(&db);
        assert_eq!(m.blocks[0].totals.expense, "S/ 100.00");
        assert_eq!((m.rows.len(), m.rows.iter().filter(|r| r.excluded).count()), (2, 1));
        assert!(m.notices[0].starts_with("1 movimiento marcado como no contabilizable"));
    }

    #[test]
    fn soles_antes_que_dolares_y_un_total_convertido_aparte() {
        let db = db();
        add(&db, usd(1_000, Some(38_000)));
        add(&db, NewMovement::expense(Cents(10_000)));
        let m = whole(&db);
        assert_eq!(m.blocks.iter().map(|b| b.totals.label).collect::<Vec<_>>(), ["Soles · PEN", "Dólares · USD"]);
        let global = m.global.unwrap();
        assert_eq!((global.totals.expense.as_str(), global.warning), ("S/ 138.00", None));
    }

    #[test]
    fn avisa_de_los_dolares_sin_tipo_de_cambio() {
        let db = db();
        add(&db, usd(1_000, None));
        add(&db, usd(2_000, None));
        let global = whole(&db).global.unwrap();
        assert_eq!(global.totals.expense, "S/ 0.00");
        assert!(global.warning.unwrap().starts_with("2 movimientos en US$ sin tipo de cambio"));
    }

    #[test]
    fn el_desglose_va_de_mayor_a_menor_con_el_color_de_la_app() {
        let db = db();
        let list = categories::list(&db).unwrap();
        let expense: Vec<_> = list.iter().filter(|c| c.kind == MovementKind::Expense).take(2).collect();
        add(&db, NewMovement { category_id: Some(expense[0].id.clone()), ..NewMovement::expense(Cents(5_000)) });
        add(&db, NewMovement { category_id: Some(expense[1].id.clone()), ..NewMovement::expense(Cents(20_000)) });
        add(&db, NewMovement::expense(Cents(1_000)));
        let m = whole(&db);
        let bars = &m.blocks[0].bars;
        let position = |id: &str| list.iter().position(|c| c.id == id);
        assert_eq!(bars[0].name, expense[1].name);
        assert_eq!((bars[0].ratio, bars[1].ratio, bars[2].ratio), (1.0, 0.25, 0.05));
        assert_eq!((bars[0].color, bars[1].color), (position(&expense[1].id), position(&expense[0].id)));
        assert_eq!((bars[2].name.as_str(), bars[2].color), ("Sin categoría", None));
    }

    #[test]
    fn cada_fila_dice_lo_mejor_que_sabe() {
        let db = db();
        let at = |s: &str| from_iso(s);
        let note = Some("almuerzo".to_owned());
        add(&db, NewMovement { note, occurred_at: at("2026-07-01T03:00:00Z"), ..NewMovement::expense(Cents(1_000)) });
        add(&db, NewMovement { occurred_at: at("2026-06-15T15:00:00Z"), ..NewMovement::income(Cents(2_000)) });
        let rows = whole(&db).rows;
        // Las 3:00 UTC del 1 de julio todavía son 30 de junio en Lima.
        assert_eq!((rows[0].date.as_str(), rows[0].merchant.as_str()), ("30/06/2026", "almuerzo"));
        assert_eq!((rows[0].category.as_str(), rows[0].amount.as_str()), ("Sin categoría", "-S/ 10.00"));
        assert_eq!((rows[1].merchant.as_str(), rows[1].amount.as_str()), ("Sin detalle", "S/ 20.00"));
    }

    #[test]
    fn el_detalle_se_recorta_avisando_y_los_totales_no() {
        let db = db();
        db.tx(|| {
            for _ in 0..MAX_ROWS + 1 {
                add(&db, NewMovement::expense(Cents(100)));
            }
            Ok(())
        })
        .unwrap();
        let m = whole(&db);
        assert_eq!((m.rows.len(), m.blocks[0].totals.expense.as_str()), (MAX_ROWS, "S/ 1,501.00"));
        assert!(m.notices[0].starts_with("Mostrando los primeros 1500 de 1501 movimientos"));
    }

    #[test]
    fn un_resultado_vacio_lo_dice() {
        let m = whole(&db());
        assert_eq!(m.notices, ["No hay movimientos que coincidan con estos filtros."]);
        assert!(m.blocks.is_empty() && m.rows.is_empty() && m.filters.is_none());
        assert_eq!(m.generated_at, "1 de julio de 2026, 10:00");
    }

    #[test]
    fn nombra_el_periodo_en_dias_de_lima() {
        let label = |from: &str, to: &str| {
            period_label(&Filter::days(parse_date(from).unwrap(), parse_date(to).unwrap()))
        };
        assert_eq!(period_label(&Filter::month(Period::parse("2026-07").unwrap())), "Julio 2026");
        assert_eq!(label("2026-07-01", "2026-07-31"), "Julio 2026");
        assert_eq!(label("2026-07-03", "2026-07-10"), "3 jul 2026 - 10 jul 2026", "parte del mes no es el mes");
        assert_eq!(label("2026-06-15", "2026-08-02"), "15 jun 2026 - 2 ago 2026");
        assert_eq!(label("2026-06-15", "2026-06-15"), "15 jun 2026");
        assert_eq!(period_label(&Filter::default()), "Todos los movimientos");
        let from = Filter { to: None, ..Filter::month(Period::parse("2026-07").unwrap()) };
        assert_eq!(period_label(&from), "Desde 1 jul 2026");
    }

    #[test]
    fn dice_todos_los_filtros_activos() {
        let db = db();
        let cat = categories::create(&db, "Gasolina", MovementKind::Expense).unwrap().id;
        let tag = tags::create(&db, "Viaje").unwrap().id;
        let describe = |f: &Filter| model(&db, f, None).unwrap().filters;
        let some = Filter {
            kind: Some(MovementKind::Expense),
            category: Some(Pick::Is(cat)),
            tag: Some(Pick::Is(tag)),
            query: Some(" peajes ".into()),
            ..Default::default()
        };
        let expected = "Solo gastos · Categoría: Gasolina · Etiqueta: Viaje · Búsqueda: «peajes»";
        assert_eq!(describe(&some).as_deref(), Some(expected));
        let rest = Filter {
            currency: Some(Currency::Usd),
            provider: Some(Pick::None),
            excluded: Some(false),
            reviewed: Some(false),
            ..Default::default()
        };
        let expected = "Solo dólares · Origen: manual · Sin los no contabilizables · Solo por revisar";
        assert_eq!(describe(&rest).as_deref(), Some(expected));
    }

    #[test]
    fn exporta_un_pdf_aunque_el_texto_sea_raro() {
        let db = db();
        let who = Some("🎉 Café ≈ Perú\n漢字 👨‍👩‍👧".to_owned());
        add(&db, NewMovement { counterparty: who, ..NewMovement::expense(Cents(100)) });
        let query = Filter { query: Some("é".into()), limit: Some(1), offset: 5, ..Default::default() };
        let pdf = export(&db, &query, Some("ana@example.com")).unwrap();
        assert!(pdf.starts_with(b"%PDF-"));
        assert!(export(&db, &Filter { query: Some("nada".into()), ..Default::default() }, None).is_ok());
    }
}
