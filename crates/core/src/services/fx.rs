//! Tipo de cambio SUNAT (venta) por movimiento.
//!
//! El núcleo no usa la red: aquí solo se consultan las tasas ya guardadas. La
//! app pide las que falten (`missing_dates`), las guarda (`save`) y completa los
//! movimientos (`fill`). Un movimiento nunca espera a que SUNAT responda.

use crate::dates::{lima_date, parse_date, to_iso, lima_instant};
use crate::error::Result;
use crate::money::{Currency, FxRate};
use crate::Db;
use chrono::{DateTime, Duration, NaiveDate, Utc};
use rusqlite::{params, OptionalExtension};

/// SUNAT solo publica en días hábiles: para un feriado vale la última anterior.
const LOOKBACK_DAYS: i64 = 7;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rate {
    pub rate: FxRate,
    pub date: NaiveDate,
    pub source: String,
}

/// Guarda una tasa publicada; la primera que llega para cada fecha se queda.
pub fn save(db: &Db, date: NaiveDate, buy: FxRate, sell: FxRate) -> Result<()> {
    db.conn.execute(
        "insert or ignore into exchange_rates (rate_date, source, buy, sell, fetched_at) values (?1, 'sunat', ?2, ?3, ?4)",
        params![date.to_string(), buy, sell, db.now_iso()],
    )?;
    Ok(())
}

/// La tasa vigente en una fecha. Si todavía no se ha consultado, la última que se
/// conoce de hasta 7 días antes: es provisional y `fill` la corrige.
pub fn on(db: &Db, date: NaiveDate) -> Result<Option<Rate>> {
    Ok(db
        .conn
        .query_row(
            "select sell, rate_date, source from exchange_rates where rate_date <= ?1 and rate_date >= ?2
              order by rate_date desc limit 1",
            [date.to_string(), (date - Duration::days(LOOKBACK_DAYS)).to_string()],
            |r| Ok((r.get(0)?, r.get::<_, String>(1)?, r.get(2)?)),
        )
        .optional()?
        .and_then(|(rate, d, source)| Some(Rate { rate, date: parse_date(&d)?, source })))
}

/// Tipo de cambio compra vigente en una fecha: con él convierte SUNAT lo que se
/// cobra en dólares.
pub fn buying(db: &Db, date: NaiveDate) -> Result<Option<FxRate>> {
    Ok(db
        .conn
        .query_row(
            "select buy from exchange_rates where rate_date <= ?1 and rate_date >= ?2 order by rate_date desc limit 1",
            [date.to_string(), (date - Duration::days(LOOKBACK_DAYS)).to_string()],
            |r| r.get(0),
        )
        .optional()?)
}

/// La tasa que la persona escribió en un movimiento, si no es la de SUNAT.
pub fn written(db: &Db, movement_id: &str) -> Result<Option<FxRate>> {
    let sql = "select fx_rate from movements where id = ?1 and fx_rate_source = 'manual'";
    Ok(db.conn.query_row(sql, [movement_id], |r| r.get(0)).optional()?.flatten())
}

/// Tasa que se guarda con un movimiento: la que escribió el usuario o la de SUNAT.
pub fn resolve(db: &Db, currency: Currency, at: DateTime<Utc>, manual: Option<FxRate>) -> Result<Option<Rate>> {
    if currency != Currency::Usd {
        return Ok(None);
    }
    let date = lima_date(at);
    match manual {
        Some(rate) => Ok(Some(Rate { rate, date, source: "manual".into() })),
        None => on(db, date),
    }
}

pub fn store_on(db: &Db, movement_id: &str, rate: Option<Rate>) -> Result<()> {
    db.conn.execute(
        "update movements set fx_rate = ?1, fx_rate_date = ?2, fx_rate_source = ?3 where id = ?4",
        params![
            rate.as_ref().map(|r| r.rate),
            rate.as_ref().map(|r| r.date.to_string()),
            rate.as_ref().map(|r| &r.source),
            movement_id
        ],
    )?;
    Ok(())
}

/// Sin tasa, o con la de otro día. La que escribió la persona no se toca.
const UNSETTLED: &str = "currency = 'USD'
    and (fx_rate is null or (fx_rate_source = 'sunat' and fx_rate_date is not date(occurred_at, '-5 hours')))";

fn unsettled_dates(db: &Db) -> Result<Vec<NaiveDate>> {
    let mut st = db.conn.prepare_cached(&format!(
        "select distinct date(occurred_at, '-5 hours') from movements where {UNSETTLED} order by 1 desc"
    ))?;
    let rows = st.query_map([], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    let today = db.today();
    // Una fecha futura todavía no tiene tasa publicada.
    Ok(rows.iter().filter_map(|d| parse_date(d)).filter(|d| *d <= today).collect())
}

fn is_known(db: &Db, date: NaiveDate) -> Result<bool> {
    let sql = "select exists (select 1 from exchange_rates where rate_date = ?1)";
    Ok(db.conn.query_row(sql, [date.to_string()], |r| r.get(0))?)
}

/// Fechas con dólares cuya tasa falta consultar, de la más reciente a la más
/// antigua. Lo que se responda va con `save` bajo la misma fecha que se preguntó,
/// aunque SUNAT no publique ese día: es la que estaba vigente.
pub fn missing_dates(db: &Db) -> Result<Vec<NaiveDate>> {
    let mut dates = unsettled_dates(db)?;
    let mut known = Ok(());
    dates.retain(|d| match is_known(db, *d) {
        Ok(yes) => !yes,
        Err(e) => {
            known = Err(e);
            false
        }
    });
    known.map(|()| dates)
}

/// Pone la tasa de su día a los movimientos en dólares, si ya se conoce; mientras
/// tanto, una provisional a los que no tienen ninguna. Devuelve cuántos cambió.
pub fn fill(db: &Db) -> Result<usize> {
    db.tx(|| {
        let mut filled = 0;
        for date in unsettled_dates(db)? {
            let Some(rate) = on(db, date)? else { continue };
            let which = if rate.date == date { UNSETTLED } else { "currency = 'USD' and fx_rate is null" };
            let (Some(start), Some(end)) =
                (lima_instant(date, 0, 0), lima_instant(date + Duration::days(1), 0, 0))
            else {
                continue;
            };
            filled += db.conn.execute(
                &format!(
                    "update movements set fx_rate = ?1, fx_rate_date = ?2, fx_rate_source = ?3
                      where {which} and occurred_at >= ?4 and occurred_at < ?5"
                ),
                params![rate.rate, rate.date.to_string(), rate.source, to_iso(start), to_iso(end)],
            )?;
        }
        Ok(filled)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dates::{from_iso, lima_noon};
    use crate::money::Cents;
    use crate::services::movements::{self, NewMovement, Patch};

    fn d(s: &str) -> NaiveDate {
        parse_date(s).unwrap()
    }
    fn db() -> Db {
        Db::in_memory().unwrap().with_clock(|| from_iso("2026-07-20T17:00:00Z").unwrap())
    }
    fn usd(date: &str) -> NewMovement {
        NewMovement {
            currency: Currency::Usd,
            occurred_at: Some(lima_noon(d(date))),
            ..NewMovement::expense(Cents(10_000))
        }
    }

    #[test]
    fn el_fin_de_semana_usa_la_ultima_publicada_pero_no_una_muy_vieja() {
        let db = db();
        save(&db, d("2026-07-10"), FxRate(37_000), FxRate(37_200)).unwrap();
        assert_eq!(on(&db, d("2026-07-12")).unwrap().unwrap().rate, FxRate(37_200));
        assert_eq!(on(&db, d("2026-07-18")).unwrap(), None);
        assert_eq!(on(&db, d("2026-07-09")).unwrap(), None);
    }

    #[test]
    fn se_completa_despues_y_la_manual_manda() {
        let db = db();
        let a = movements::create(&db, usd("2026-07-10")).unwrap();
        let b = movements::create(&db, NewMovement { fx_rate: Some(FxRate(36_000)), ..usd("2026-07-10") }).unwrap();
        assert_eq!((a.fx_rate, a.amount_pen()), (None, None));
        assert_eq!(missing_dates(&db).unwrap(), [d("2026-07-10")]);
        save(&db, d("2026-07-10"), FxRate(37_000), FxRate(37_200)).unwrap();
        assert_eq!(fill(&db).unwrap(), 1);
        assert_eq!(movements::get(&db, &a.id).unwrap().amount_pen(), Some(Cents(37_200)));
        assert_eq!(movements::get(&db, &b.id).unwrap().amount_pen(), Some(Cents(36_000)));
        assert!(missing_dates(&db).unwrap().is_empty());
    }

    #[test]
    fn la_tasa_de_otro_dia_es_provisional() {
        let db = db();
        save(&db, d("2026-07-06"), FxRate(37_000), FxRate(37_200)).unwrap();
        let friday = movements::create(&db, usd("2026-07-10")).unwrap();
        let sunday = movements::create(&db, usd("2026-07-12")).unwrap();
        let mine = movements::create(&db, NewMovement { fx_rate: Some(FxRate(36_000)), ..usd("2026-07-10") }).unwrap();
        assert_eq!(friday.fx_rate, Some(FxRate(37_200)), "mientras no se consulte, la última conocida");
        assert_eq!(missing_dates(&db).unwrap(), [d("2026-07-12"), d("2026-07-10")]);
        // Se guarda bajo la fecha que se preguntó, aunque el domingo no haya publicación.
        save(&db, d("2026-07-10"), FxRate(37_800), FxRate(38_000)).unwrap();
        save(&db, d("2026-07-12"), FxRate(37_800), FxRate(38_000)).unwrap();
        assert_eq!((fill(&db).unwrap(), fill(&db).unwrap()), (2, 0));
        let rate = |id: &str| movements::get(&db, id).unwrap().fx_rate;
        assert_eq!((rate(&friday.id), rate(&sunday.id), rate(&mine.id)), (Some(FxRate(38_000)), Some(FxRate(38_000)), Some(FxRate(36_000))));
        assert!(missing_dates(&db).unwrap().is_empty());
    }

    #[test]
    fn al_cambiar_la_fecha_se_busca_la_tasa_de_ese_dia() {
        let db = db();
        save(&db, d("2026-07-10"), FxRate(37_000), FxRate(37_200)).unwrap();
        save(&db, d("2026-07-14"), FxRate(37_000), FxRate(37_500)).unwrap();
        let m = movements::create(&db, usd("2026-07-10")).unwrap();
        let m = movements::update(&db, &m.id, Patch { occurred_at: Some(lima_noon(d("2026-07-14"))), ..Default::default() })
            .unwrap();
        assert_eq!((m.fx_rate, m.fx_rate_date), (Some(FxRate(37_500)), Some(d("2026-07-14"))));
    }

    #[test]
    fn la_tasa_escrita_se_conserva_al_mover_la_fecha_y_se_puede_quitar() {
        let db = db();
        save(&db, d("2026-07-14"), FxRate(37_000), FxRate(37_500)).unwrap();
        let m = movements::create(&db, usd("2026-07-10")).unwrap();
        let change = |patch: Patch| movements::update(&db, &m.id, patch).unwrap().fx_rate;
        assert_eq!(change(Patch { fx_rate: Some(Some(FxRate(36_000))), ..Default::default() }), Some(FxRate(36_000)));
        let moved = Patch { occurred_at: Some(lima_noon(d("2026-07-14"))), ..Default::default() };
        assert_eq!(change(moved), Some(FxRate(36_000)), "la escribió la persona");
        assert_eq!(change(Patch { fx_rate: Some(None), ..Default::default() }), Some(FxRate(37_500)), "vuelve la de SUNAT");
        assert_eq!(buying(&db, d("2026-07-16")).unwrap(), Some(FxRate(37_000)));
        assert_eq!(buying(&db, d("2026-07-13")).unwrap(), None);
    }
}
