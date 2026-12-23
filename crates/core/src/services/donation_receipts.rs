//! Recibos de donación (los que manda la iglesia por correo).
//!
//! Un recibo no es un gasto: el dinero ya llegó por la notificación del banco.
//! Lo que aporta es el desglose por concepto, así que se enlaza con su pago y
//! nunca crea un movimiento.

use crate::dates::{from_iso, lima_date, Period};
use crate::db::new_id;
use crate::error::{Error, Result};
use crate::models::{date_column, json_column, Movement, MovementKind};
use crate::money::{Cents, Currency};
use crate::parsers::{ParsedReceipt, ReceiptLine};
use crate::services::allocations::{self, PaymentMatcher};
use crate::services::movements::{self, Filter};
use crate::text::fold;
use crate::Db;
use chrono::{Duration, NaiveDate};
use rusqlite::{params, OptionalExtension, Row};
use serde::Serialize;
use std::collections::HashSet;

// El recibo se emite poco después de la transferencia, o el aviso del banco
// llega unos días después del recibo.
const DAYS_BEFORE: i64 = 3;
const DAYS_AFTER: i64 = 10;
const TOLERANCE: Cents = Cents(5);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DonationReceipt {
    pub id: String,
    pub document_id: Option<String>,
    pub issuer: String,
    pub receipt_number: String,
    pub received_on: NaiveDate,
    pub currency: Currency,
    pub total: Cents,
    pub lines: Vec<ReceiptLine>,
    pub linked_movement_id: Option<String>,
    /// Fecha del pago enlazado.
    pub paid_on: Option<NaiveDate>,
}

impl DonationReceipt {
    /// Mes en que cuenta: cuando salió el dinero, si se sabe.
    pub fn period(&self) -> Period {
        Period::of_date(self.paid_on.unwrap_or(self.received_on))
    }
}

fn from_row(r: &Row<'_>) -> rusqlite::Result<DonationReceipt> {
    Ok(DonationReceipt {
        id: r.get("id")?,
        document_id: r.get("document_id")?,
        issuer: r.get("issuer")?,
        receipt_number: r.get("receipt_number")?,
        received_on: date_column(r, "received_on")?,
        currency: r.get("currency")?,
        total: r.get("total")?,
        lines: json_column(r, "lines")?,
        linked_movement_id: r.get("linked_movement_id")?,
        paid_on: r.get::<_, Option<String>>("paid_at")?.as_deref().and_then(from_iso).map(lima_date),
    })
}

/// Del más antiguo al más nuevo.
/// ¿Hay alguno guardado?
pub fn any(db: &Db) -> Result<bool> {
    Ok(db.conn.query_row("select exists(select 1 from donation_receipts)", [], |r| r.get(0))?)
}

pub fn list(db: &Db) -> Result<Vec<DonationReceipt>> {
    let mut st = db.conn.prepare_cached(
        "select d.*, m.occurred_at as paid_at from donation_receipts d
           left join movements m on m.id = d.linked_movement_id
          order by d.received_on, d.created_at, d.rowid",
    )?;
    let rows = st.query_map([], from_row)?.collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

/// Guarda lo leído de un documento y devuelve el id del recibo. Volver a leer el
/// documento lo actualiza, y el mismo recibo en otro documento no se duplica.
pub fn save(db: &Db, document_id: &str, r: &ParsedReceipt) -> Result<String> {
    if !r.total.is_positive() {
        return Err(Error::invalid("El recibo no tiene un total válido"));
    }
    db.tx(|| {
        let find = |sql: &str, args: &[&str]| -> Result<Option<String>> {
            Ok(db.conn.query_row(sql, rusqlite::params_from_iter(args), |r| r.get(0)).optional()?)
        };
        let by_number = find(
            "select id from donation_receipts where issuer = ?1 and receipt_number = ?2",
            &[&r.issuer, &r.receipt_number],
        )?;
        let by_document = find("select id from donation_receipts where document_id = ?1", &[document_id])?;
        if let (Some(kept), Some(repeated)) = (&by_number, &by_document) {
            // Releído, este documento resultó ser un recibo que ya estaba.
            if kept != repeated {
                db.conn.execute("delete from donation_receipts where id = ?1", [repeated])?;
            }
        }
        let id = match by_number.or(by_document) {
            Some(id) => id,
            None => {
                let id = new_id();
                db.conn.execute(
                    "insert into donation_receipts (id, issuer, receipt_number, received_on, total, lines, created_at)
                     values (?1, ?2, ?3, ?4, ?5, '[]', ?6)",
                    params![id, r.issuer, r.receipt_number, r.received_on.to_string(), r.total, db.now_iso()],
                )?;
                id
            }
        };
        // Si el monto cambió, el pago enlazado ya no es seguro: se vuelve a buscar.
        db.conn.execute(
            "update donation_receipts
                set document_id = coalesce(document_id, ?2), issuer = ?3, receipt_number = ?4, received_on = ?5,
                    linked_movement_id = case when total = ?7 and currency = ?6 then linked_movement_id end,
                    currency = ?6, total = ?7, lines = ?8
              where id = ?1",
            params![
                id,
                document_id,
                r.issuer,
                r.receipt_number,
                r.received_on.to_string(),
                r.currency,
                r.total,
                serde_json::to_string(&r.lines)?
            ],
        )?;
        Ok(id)
    })
}

/// Monto y fecha no bastan: los montos redondos chicos abundan. El pago además
/// debe parecer una donación, por su nombre o porque un apartado ya lo cuenta.
fn looks_like_donation(m: &Movement, matchers: &[PaymentMatcher<'_>]) -> bool {
    let who = fold(m.counterparty.as_deref().unwrap_or_default());
    who.contains("iglesia") || who.contains("adventist") || matchers.iter().any(|x| x.find(m).is_some())
}

/// Enlaza cada recibo suelto con el gasto más cercano en fecha del mismo monto.
/// Revisa todos, no solo el último: el aviso del banco puede llegar después que
/// el recibo. Devuelve cuántos enlazó.
pub fn link_pending(db: &Db) -> Result<usize> {
    db.tx(|| {
        let receipts = list(db)?;
        let allocations = allocations::list(db)?;
        let matchers: Vec<_> = allocations.iter().map(PaymentMatcher::new).collect();
        let mut taken: HashSet<String> = receipts.iter().filter_map(|r| r.linked_movement_id.clone()).collect();
        let mut linked = 0;
        for r in receipts.iter().filter(|r| r.linked_movement_id.is_none()) {
            let window = Filter {
                kind: Some(MovementKind::Expense),
                currency: Some(r.currency),
                ..Filter::days(r.received_on - Duration::days(DAYS_BEFORE), r.received_on + Duration::days(DAYS_AFTER))
            };
            let best = movements::list(db, &window.counted())?
                .into_iter()
                .filter(|m| (m.amount - r.total).abs() <= TOLERANCE && !taken.contains(&m.id))
                .filter(|m| looks_like_donation(m, &matchers))
                .min_by_key(|m| ((lima_date(m.occurred_at) - r.received_on).num_days().abs(), m.occurred_at));
            let Some(payment) = best else { continue };
            db.conn.execute(
                "update donation_receipts set linked_movement_id = ?1 where id = ?2",
                [&payment.id, &r.id],
            )?;
            taken.insert(payment.id);
            linked += 1;
        }
        Ok(linked)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dates::parse_date;
    use crate::money::Percent;
    use crate::services::allocations::Allocation;
    use crate::services::categories;
    use crate::services::movements::{NewMovement, Patch};

    const CHURCH: &str = "IGLESIA CENTRAL DEL N";

    fn d(s: &str) -> NaiveDate {
        parse_date(s).unwrap()
    }
    fn p(s: &str) -> Period {
        Period::parse(s).unwrap()
    }
    fn db() -> Db {
        Db::in_memory().unwrap().with_clock(|| from_iso("2026-12-15T17:00:00Z").unwrap())
    }
    fn document(db: &Db, id: &str) {
        db.conn
            .execute(
                "insert into documents (id, source, external_id, content_type, received_at, status, created_at)
                 values (?1, 'email', ?1, 'text/html', '', 'done', '')",
                [id],
            )
            .unwrap();
    }
    fn parsed(number: &str, date: &str, lines: &[(&str, i64)]) -> ParsedReceipt {
        ParsedReceipt {
            issuer: "Iglesia Central".into(),
            receipt_number: number.into(),
            received_on: d(date),
            currency: Currency::Pen,
            total: lines.iter().map(|(_, n)| Cents(*n)).sum(),
            lines: lines.iter().map(|(c, n)| ReceiptLine { concept: (*c).into(), amount: Cents(*n) }).collect(),
        }
    }
    /// El número hace también de id de documento.
    fn receipt(db: &Db, number: &str, date: &str, lines: &[(&str, i64)]) -> String {
        document(db, number);
        save(db, number, &parsed(number, date, lines)).unwrap()
    }
    fn expense(db: &Db, cents: i64, date: &str, who: &str) -> String {
        let new = NewMovement {
            counterparty: Some(who.into()),
            occurred_at: Some(crate::dates::lima_noon(d(date))),
            ..NewMovement::expense(Cents(cents))
        };
        movements::create(db, new).unwrap().id
    }
    fn allocation(db: &Db, name: &str, concepts: &[&str], patterns: &[&str]) -> Allocation {
        let draft = Allocation {
            percent: Percent(1_000),
            receipt_concepts: concepts.iter().map(|s| (*s).into()).collect(),
            payment_counterparty_patterns: patterns.iter().map(|s| (*s).into()).collect(),
            ..Allocation::draft(name, p("2026-01"))
        };
        allocations::create(db, &draft).unwrap()
    }
    fn paid_in_november(db: &Db, a: &Allocation) -> i64 {
        allocations::year(db, &a.id, 2026).unwrap().months[10].by_currency[&Currency::Pen].paid.0
    }
    fn links(db: &Db) -> Vec<Option<String>> {
        list(db).unwrap().into_iter().map(|r| r.linked_movement_id).collect()
    }

    // Apartados con recibos ----------------------------------------------------

    #[test]
    fn reparte_una_transferencia_entre_apartados_sin_contarla_dos_veces() {
        let db = db();
        let transfer = expense(&db, 50_000, "2026-11-10", CHURCH);
        receipt(&db, "R-1", "2026-11-11", &[("Diezmo", 45_000), ("Ofrendas Voluntárias/Pacto", 5_000)]);
        assert_eq!(link_pending(&db).unwrap(), 1);
        let tithe = allocation(&db, "Diezmo", &["DIEZMO"], &["iglesia central"]);
        let gifts = allocation(&db, "Ofrendas", &["OFRENDA"], &[]);
        assert_eq!((paid_in_november(&db, &tithe), paid_in_november(&db, &gifts)), (45_000, 5_000));

        let detail = allocations::month(&db, &tithe.id, p("2026-11")).unwrap();
        assert_eq!((detail.payments[0].amount, detail.payments[0].counted), (Cents(50_000), Cents(45_000)));
        let r = &detail.receipts[0];
        assert_eq!((r.total, r.counted, r.linked_movement_id.as_ref()), (Cents(50_000), Cents(45_000), Some(&transfer)));
        assert_eq!(r.lines.iter().map(|l| l.counted).collect::<Vec<_>>(), [true, false]);
    }

    #[test]
    fn un_apartado_sin_conceptos_cuenta_el_pago_completo() {
        let db = db();
        expense(&db, 50_000, "2026-11-10", CHURCH);
        receipt(&db, "R-1", "2026-11-11", &[("Diezmo", 45_000), ("Ofrenda", 5_000)]);
        link_pending(&db).unwrap();
        assert_eq!(paid_in_november(&db, &allocation(&db, "Diezmo", &[], &["iglesia"])), 50_000);
    }

    #[test]
    fn un_recibo_en_efectivo_cuenta_en_su_propio_mes() {
        let db = db();
        receipt(&db, "R-1", "2026-11-20", &[("Diezmo", 12_000), ("Ofrenda caja", 3_000)]);
        assert_eq!(paid_in_november(&db, &allocation(&db, "Diezmo", &["diezmo"], &[])), 12_000);
        assert_eq!(paid_in_november(&db, &allocation(&db, "Ofrendas", &["OFRENDA"], &[])), 3_000);
    }

    #[test]
    fn un_recibo_enlazado_cuenta_en_el_mes_del_pago() {
        let db = db();
        expense(&db, 20_000, "2026-11-29", CHURCH);
        receipt(&db, "R-1", "2026-12-02", &[("Diezmo", 20_000)]);
        let a = allocation(&db, "Diezmo", &["DIEZMO"], &[]);
        assert_eq!(paid_in_november(&db, &a), 0);
        link_pending(&db).unwrap();
        assert_eq!(paid_in_november(&db, &a), 20_000);
    }

    #[test]
    fn los_conceptos_ignoran_tildes_y_mayusculas() {
        let db = db();
        receipt(&db, "R-1", "2026-11-20", &[("Ofrendas Voluntárias/Pacto", 2_000)]);
        assert_eq!(paid_in_november(&db, &allocation(&db, "Ofrendas", &["voluntarias"], &[])), 2_000);
        assert_eq!(paid_in_november(&db, &allocation(&db, "Otro", &["misiones"], &[])), 0);
    }

    // Enlazar ------------------------------------------------------------------

    #[test]
    fn no_enlaza_un_gasto_del_mismo_monto_que_no_es_una_donacion() {
        let db = db();
        expense(&db, 1_000, "2026-01-24", "FERIA DE VERANO");
        receipt(&db, "R-1", "2026-01-24", &[("Ofrenda", 1_000)]);
        assert_eq!(link_pending(&db).unwrap(), 0);
        expense(&db, 1_000, "2026-01-25", CHURCH);
        assert_eq!(link_pending(&db).unwrap(), 1);
    }

    #[test]
    fn acepta_los_gastos_que_un_apartado_ya_cuenta_como_pago() {
        let db = db();
        let m = expense(&db, 1_000, "2026-01-24", "Tesorería Distrital");
        let gifts = categories::create(&db, "Donaciones", MovementKind::Expense).unwrap().id;
        receipt(&db, "R-1", "2026-01-24", &[("Ofrenda", 1_000)]);
        let a = allocation(&db, "Ofrendas", &[], &[]);
        assert_eq!(link_pending(&db).unwrap(), 0);
        allocations::update(&db, &Allocation { payment_category_ids: vec![gifts.clone()], ..a }).unwrap();
        movements::update(&db, &m, Patch { category_id: Some(Some(gifts)), ..Default::default() }).unwrap();
        assert_eq!(link_pending(&db).unwrap(), 1);
    }

    #[test]
    fn elige_el_mas_cercano_dentro_de_la_ventana_y_salta_los_excluidos() {
        let db = db();
        expense(&db, 15_000, "2026-11-01", CHURCH); // 9 días antes
        let excluded = expense(&db, 15_000, "2026-11-10", CHURCH);
        movements::update(&db, &excluded, Patch { excluded: Some(true), ..Default::default() }).unwrap();
        let near = expense(&db, 15_003, "2026-11-11", CHURCH);
        expense(&db, 15_000, "2026-11-17", CHURCH);
        receipt(&db, "R-1", "2026-11-10", &[("Diezmo", 15_000)]);
        assert_eq!(link_pending(&db).unwrap(), 1);
        assert_eq!(links(&db), [Some(near)]);
    }

    #[test]
    fn un_pago_solo_se_enlaza_a_un_recibo() {
        let db = db();
        let only = expense(&db, 10_000, "2026-11-10", CHURCH);
        receipt(&db, "R-1", "2026-11-10", &[("Diezmo", 10_000)]);
        receipt(&db, "R-2", "2026-11-10", &[("Diezmo", 10_000)]);
        assert_eq!(link_pending(&db).unwrap(), 1);
        assert_eq!(links(&db), [Some(only), None]);
    }

    #[test]
    fn queda_suelto_hasta_que_aparece_su_pago() {
        let db = db();
        expense(&db, 9_900, "2026-11-10", CHURCH);
        expense(&db, 10_000, "2026-11-21", CHURCH); // 11 días después
        receipt(&db, "R-1", "2026-11-10", &[("Diezmo", 10_000)]);
        assert_eq!(link_pending(&db).unwrap(), 0);
        let payment = expense(&db, 10_000, "2026-11-20", CHURCH);
        assert_eq!(link_pending(&db).unwrap(), 1);
        // Si se borra el movimiento, el recibo se conserva y vuelve a estar suelto.
        movements::delete(&db, &payment).unwrap();
        assert_eq!(links(&db), [None]);
    }

    // Guardar ------------------------------------------------------------------

    #[test]
    fn releer_un_documento_actualiza_sin_duplicar_ni_crear_movimientos() {
        let db = db();
        let payment = expense(&db, 15_000, "2026-11-09", CHURCH);
        let id = receipt(&db, "R-1", "2026-11-10", &[("Diezmo", 15_000)]);
        link_pending(&db).unwrap();
        let again = parsed("R-1", "2026-11-10", &[("Diezmo", 14_000), ("Ofrenda", 1_000)]);
        assert_eq!(save(&db, "R-1", &again).unwrap(), id);
        let all = list(&db).unwrap();
        assert_eq!((all.len(), all[0].lines.len()), (1, 2));
        assert_eq!(all[0].linked_movement_id.as_ref(), Some(&payment), "mismo total: sigue siendo su pago");
        assert_eq!(movements::count(&db, &Filter::default()).unwrap(), 1);

        save(&db, "R-1", &parsed("R-1", "2026-11-10", &[("Diezmo", 20_000)])).unwrap();
        assert_eq!(links(&db), [None], "otro total: el enlace ya no vale");
    }

    #[test]
    fn el_mismo_recibo_en_dos_documentos_es_uno_solo() {
        let db = db();
        let id = receipt(&db, "R-1", "2026-11-10", &[("Diezmo", 15_000)]);
        document(&db, "otro");
        // Primero se leyó mal el número; al corregirlo resulta ser el R-1.
        save(&db, "otro", &parsed("R-7", "2026-11-10", &[("Diezmo", 15_000)])).unwrap();
        assert_eq!(list(&db).unwrap().len(), 2);
        assert_eq!(save(&db, "otro", &parsed("R-1", "2026-11-10", &[("Diezmo", 15_000)])).unwrap(), id);
        assert_eq!(list(&db).unwrap().len(), 1);
        assert!(save(&db, "otro", &parsed("R-9", "2026-11-10", &[])).is_err());
    }
}
