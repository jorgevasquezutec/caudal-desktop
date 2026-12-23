//! Exportaciones en CSV: la lista que se está viendo y la entrega al contador.

use crate::dates::{lima_date, Period, LIMA_OFFSET_HOURS};
use crate::error::Result;
use crate::models::{Movement, MovementKind, MovementSource};
use crate::money::{Cents, Currency};
use crate::services::movements::Pick;
use crate::services::{categories, movements, reports};
use crate::Db;
use std::collections::HashMap;

/// Sin esto Excel lee las tildes con la codificación equivocada.
const BOM: &str = "\u{feff}";

pub fn source_label(source: MovementSource) -> &'static str {
    match source {
        MovementSource::Manual => "Manual",
        MovementSource::Email => "Correo",
        MovementSource::AndroidNotification => "Notificación",
        MovementSource::Statement => "Estado de cuenta",
        MovementSource::Agent => "Agente",
    }
}

fn field(value: &str) -> String {
    // Una celda que empieza con =, +, - o @ se ejecutaría como fórmula en Excel, y
    // el texto de un correo lo escribe otra persona. Los números sí pasan.
    let formula = value.starts_with(['=', '+', '-', '@', '\t', '\r']) && value.parse::<f64>().is_err();
    let value = if formula { format!("'{value}") } else { value.to_owned() };
    if value.contains(['"', ',', '\n', '\r']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value
    }
}

fn csv(headers: &[&str], rows: impl Iterator<Item = Vec<String>>) -> String {
    let mut out = String::from(BOM);
    out.push_str(&headers.join(","));
    out.push_str("\r\n");
    for row in rows {
        out.push_str(&row.iter().map(|f| field(f)).collect::<Vec<_>>().join(","));
        out.push_str("\r\n");
    }
    out
}

fn kind_label(kind: MovementKind) -> String {
    match kind {
        MovementKind::Income => "Ingreso".into(),
        MovementKind::Expense => "Gasto".into(),
    }
}
fn yes_no(b: bool) -> String {
    if b { "Sí" } else { "No" }.into()
}
fn rate(m: &Movement) -> String {
    m.fx_rate.filter(|_| m.currency == Currency::Usd).map(|r| r.to_string()).unwrap_or_default()
}

/// Una fila por categoría, con lo que de verdad costó.
struct Row {
    m: Movement,
    category: Option<String>,
    amount: Cents,
}

fn rows(items: Vec<Movement>, only: Option<&Pick>) -> Vec<Row> {
    let mine = |c: Option<&str>| match only {
        None => true,
        Some(Pick::None) => c.is_none(),
        Some(Pick::Is(id)) => c == Some(id),
    };
    let split = |m: Movement| {
        let shares: Vec<_> = m.shares().into_iter().filter(|(c, _)| mine(*c)).map(|(c, a)| (c.map(str::to_owned), a)).collect();
        shares.into_iter().map(move |(category, amount)| Row { m: m.clone(), category, amount })
    };
    items.into_iter().flat_map(split).collect()
}

impl Row {
    fn in_pen(&self) -> Option<Cents> {
        match self.m.currency {
            Currency::Pen => Some(self.amount),
            Currency::Usd => self.m.fx_rate.map(|r| self.amount.convert(r)),
        }
    }
    /// Por qué el monto no es el del comprobante.
    fn note(&self) -> String {
        let of = (self.amount != self.m.amount).then(|| {
            let what = if self.m.refunded.is_positive() { format!(", con {} devueltos", self.m.refunded) } else { String::new() };
            format!("(de {}{what})", self.m.amount)
        });
        [self.m.note.clone(), of].into_iter().flatten().collect::<Vec<_>>().join(" ")
    }
}

/// Los movimientos que cumplen el filtro, tal como se ven en la pantalla.
pub fn movements_csv(db: &Db, filter: &movements::Filter) -> Result<String> {
    let names = reports::category_names(db)?;
    let filter = movements::Filter { limit: None, offset: 0, ..filter.clone() };
    let items = movements::list(db, &filter)?;
    Ok(csv(
        &[
            "Fecha", "Tipo", "Monto", "Moneda", "Tipo de cambio", "Equivalente (S/)", "Categoría", "Contraparte", "Nota",
            "Origen", "Proveedor", "No contabilizable",
        ],
        rows(items, filter.category.as_ref()).into_iter().map(|row| {
            let m = &row.m;
            let wall = m.occurred_at - chrono::Duration::hours(LIMA_OFFSET_HOURS);
            vec![
                wall.format("%Y-%m-%d %H:%M").to_string(),
                kind_label(m.kind),
                row.amount.to_string(),
                m.currency.code().into(),
                rate(m),
                row.in_pen().filter(|_| m.currency == Currency::Usd).map(|a| a.to_string()).unwrap_or_default(),
                row.category.as_ref().and_then(|id| names.get(id).cloned()).unwrap_or_default(),
                m.counterparty.clone().unwrap_or_default(),
                row.note(),
                source_label(m.source).into(),
                m.provider.clone().unwrap_or_default(),
                yes_no(m.excluded),
            ]
        }),
    ))
}

/// Entrega mensual al contador: solo lo contabilizable, del más antiguo al más nuevo.
pub fn accountant_csv(db: &Db, period: Period) -> Result<String> {
    let cats: HashMap<_, _> = categories::list(db)?.into_iter().map(|c| (c.id.clone(), c)).collect();
    let mut st = db.conn.prepare("select distinct movement_id from attachments")?;
    let with_file = st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<std::collections::HashSet<String>>>()?;
    let mut items = movements::list(db, &movements::Filter::month(period).counted())?;
    items.reverse();
    Ok(csv(
        &[
            "Fecha", "Tipo", "Monto", "Moneda", "Tipo de cambio", "Equivalente (S/)", "Categoría", "Concepto deducible",
            "Proveedor", "Contraparte", "Nota", "Comprobante adjunto", "Origen",
        ],
        rows(items, None).into_iter().map(|row| {
            let m = &row.m;
            let category = row.category.as_ref().and_then(|id| cats.get(id));
            vec![
                lima_date(m.occurred_at).to_string(),
                kind_label(m.kind),
                row.amount.to_string(),
                m.currency.code().into(),
                rate(m),
                row.in_pen().map(|a| a.to_string()).unwrap_or_default(),
                category.map(|c| c.name.clone()).unwrap_or_default(),
                category.and_then(|c| c.deduction_concept).map(|c| c.as_str().to_owned()).unwrap_or_default(),
                m.provider.clone().unwrap_or_default(),
                m.counterparty.clone().unwrap_or_default(),
                row.note(),
                yes_no(with_file.contains(&m.id)),
                source_label(m.source).into(),
            ]
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dates::from_iso;
    use crate::money::{Cents, FxRate};
    use crate::services::movements::{create, NewMovement};

    #[test]
    fn escapa_comillas_comas_y_formulas() {
        assert_eq!(field("a,\"b\""), "\"a,\"\"b\"\"\"");
        assert_eq!(field("=HYPERLINK(1)"), "'=HYPERLINK(1)");
        assert_eq!(field("-12.50"), "-12.50");
        assert_eq!(field("simple"), "simple");
    }

    #[test]
    fn exporta_con_fecha_de_lima_y_equivalente() {
        let db = Db::in_memory().unwrap();
        create(&db, NewMovement {
            currency: Currency::Usd,
            fx_rate: Some(FxRate(37_500)),
            counterparty: Some("Café, S.A.".into()),
            occurred_at: from_iso("2026-08-01T03:30:00Z"),
            ..NewMovement::expense(Cents(1_000))
        })
        .unwrap();
        let out = movements_csv(&db, &movements::Filter::default()).unwrap();
        assert!(out.starts_with("\u{feff}Fecha,Tipo,"));
        assert!(out.ends_with("2026-07-31 22:30,Gasto,10.00,USD,3.7500,37.50,,\"Café, S.A.\",,Manual,,No\r\n"), "{out}");
        let accountant = accountant_csv(&db, Period::parse("2026-07").unwrap()).unwrap();
        assert!(accountant.ends_with("2026-07-31,Gasto,10.00,USD,3.7500,37.50,,,,\"Café, S.A.\",,No,Manual\r\n"));
        assert_eq!(accountant_csv(&db, Period::parse("2026-08").unwrap()).unwrap().lines().count(), 1);
    }
}
