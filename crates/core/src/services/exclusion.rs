//! Movimientos importados que no son gasto ni ingreso real: pagar una tarjeta
//! (las compras ya se contaron) y moverse plata entre cuentas propias.
//!
//! Es conservador a propósito: un falso positivo esconde un gasto real de todos
//! los totales; un fallo solo lo deja contado, y se corrige con un clic.

use crate::db::new_id;
use crate::error::{Error, Result};
use crate::models::{ExclusionReason, Movement, MovementKind, MovementSource};
use crate::services::{accounts, movements};
use crate::text::{fold, join_present, strip_accents};
use crate::Db;
use regex::Regex;
use rusqlite::params;
use std::collections::BTreeMap;
use std::sync::LazyLock;

static CARD_PAYMENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\bpago\s+(?:de\s+)?(?:la\s+|mi\s+)?(?:tarjeta|tc)\b").expect("regex"));
static OWN_TRANSFER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\bentre\s+mis\s+cuentas\b|\bcuentas?\s+propias?\b|\btransf(?:erencia|\.)?\s+propia\b|\ba\s+mi\s+cuenta\b")
        .expect("regex")
});

pub fn detect(counterparty: Option<&str>, note: Option<&str>, own_names: &[String]) -> Option<ExclusionReason> {
    let text = strip_accents(&join_present(&[counterparty, note])?);
    if CARD_PAYMENT.is_match(&text) {
        return Some(ExclusionReason::CardPayment);
    }
    if OWN_TRANSFER.is_match(&text) || counterparty.is_some_and(|c| matches_own_name(c, own_names)) {
        return Some(ExclusionReason::OwnTransfer);
    }
    None
}

// Tus nombres -----------------------------------------------------------------

const MAX_NAMES: usize = 10;
/// Palabras que los bancos pegan antes del destinatario: "PLIN-ANA", "Transf. a ANA".
const LEADING_NOISE: [&str; 6] = ["plin", "yape", "transf", "transferencia", "a", "para"];

/// Palabras de un nombre sin tildes, prefijos de banco ni números de cuenta.
/// Conserva `*`: los bancos enmascaran ("TORRES QU*** AN**").
pub(crate) fn name_tokens(text: &str) -> Vec<String> {
    let folded = fold(text);
    let tokens: Vec<&str> =
        folded.split(|c: char| !(c.is_ascii_alphanumeric() || c == '*')).filter(|t| !t.is_empty()).collect();
    let noise = tokens.iter().take_while(|t| LEADING_NOISE.contains(t)).count().min(tokens.len().saturating_sub(1));
    tokens[noise..]
        .iter()
        .filter(|t| !(t.len() >= 4 && t.bytes().all(|b| b.is_ascii_digit())))
        .map(|t| (*t).to_owned())
        .collect()
}

fn masked_matches(masked: &str, saved: &str) -> bool {
    match masked.split_once('*') {
        None => masked == saved,
        Some((prefix, _)) => prefix.len() >= 2 && saved.starts_with(prefix),
    }
}

/// Cada palabra enmascarada debe corresponder a una palabra distinta del nombre.
fn assign_all(masked: &[String], saved: &mut Vec<Option<&str>>) -> bool {
    let Some((first, rest)) = masked.split_first() else { return true };
    for i in 0..saved.len() {
        let Some(word) = saved[i] else { continue };
        if masked_matches(first, word) {
            saved[i] = None;
            if assign_all(rest, saved) {
                return true;
            }
            saved[i] = Some(word);
        }
    }
    false
}

/// La contraparte es uno de los nombres guardados: empieza con él completo, o,
/// si viene enmascarada, cada palabra calza con una distinta del nombre.
pub fn matches_own_name(counterparty: &str, own_names: &[String]) -> bool {
    let tokens = name_tokens(counterparty);
    if tokens.is_empty() {
        return false;
    }
    let masked = tokens.iter().any(|t| t.contains('*'));
    own_names.iter().map(|n| name_tokens(n)).filter(|saved| saved.len() >= 2).any(|saved| {
        if masked {
            tokens.len() >= 3
                && tokens.len() <= saved.len()
                && assign_all(&tokens, &mut saved.iter().map(|s| Some(s.as_str())).collect())
        } else {
            tokens.starts_with(&saved)
        }
    })
}

pub fn own_names(db: &Db) -> Result<Vec<String>> {
    Ok(db.setting("own_names")?.unwrap_or_default())
}

pub fn set_own_names(db: &Db, names: &[String]) -> Result<Vec<String>> {
    let mut seen: Vec<Vec<String>> = vec![];
    let mut clean = vec![];
    for raw in names {
        let name = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        if !(3..=80).contains(&name.chars().count()) {
            return Err(Error::invalid("Cada nombre debe tener entre 3 y 80 caracteres"));
        }
        let key = name_tokens(&name);
        if !seen.contains(&key) {
            seen.push(key);
            clean.push(name);
        }
    }
    if clean.len() > MAX_NAMES {
        return Err(Error::invalid(format!("Máximo {MAX_NAMES} nombres")));
    }
    db.set_setting("own_names", &clean)?;
    Ok(clean)
}

/// Importados y contados que, según los nombres guardados, son transferencias
/// propias. Lo escrito a mano y lo que el usuario volvió a contar no se toca.
pub fn own_transfer_candidates(db: &Db) -> Result<Vec<Movement>> {
    let names = own_names(db)?;
    if names.is_empty() {
        return Ok(vec![]);
    }
    let filter = movements::Filter { excluded: Some(false), ..Default::default() };
    let reincluded = reincluded_ids(db)?;
    Ok(movements::list(db, &filter)?
        .into_iter()
        .filter(|m| m.source != MovementSource::Manual && !reincluded.contains(&m.id))
        .filter(|m| detect(m.counterparty.as_deref(), None, &names) == Some(ExclusionReason::OwnTransfer))
        .collect())
}

/// Pagos de tarjeta antiguos que todavía suman en los totales.
pub fn card_payment_candidates(db: &Db) -> Result<Vec<Movement>> {
    let filter = movements::Filter { excluded: Some(false), ..Default::default() };
    let reincluded = reincluded_ids(db)?;
    Ok(movements::list(db, &filter)?
        .into_iter()
        .filter(|m| !reincluded.contains(&m.id))
        .filter(|m| detect(m.counterparty.as_deref(), m.note.as_deref(), &[]) == Some(ExclusionReason::CardPayment))
        .collect())
}

fn reincluded_ids(db: &Db) -> Result<std::collections::HashSet<String>> {
    let mut st = db.conn.prepare_cached("select id from movements where reincluded_at is not null")?;
    let ids = st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    Ok(ids)
}

/// Saca de los totales los candidatos dados, con su motivo automático.
pub fn exclude(db: &Db, ids: &[String], reason: ExclusionReason) -> Result<usize> {
    db.tx(|| {
        let mut n = 0;
        for id in ids {
            n += db.conn.execute(
                "update movements set excluded_at = ?1, excluded_reason = ?2 where id = ?3 and excluded_at is null",
                params![db.now_iso(), reason, id],
            )?;
        }
        if reason == ExclusionReason::OwnTransfer {
            create_mirrors(db, Some(ids))?;
        } else {
            ids.iter().try_for_each(|id| accounts::place(db, Some(id)))?;
        }
        Ok(n)
    })
}

/// Vuelve a contar lo que se excluyó solo. Nunca toca lo excluido a mano.
pub fn include(db: &Db, ids: &[String]) -> Result<usize> {
    db.tx(|| {
        let mut n = 0;
        for id in ids {
            let changed = db.conn.execute(
                "update movements set excluded_at = null, excluded_reason = null, reincluded_at = ?1, to_account_id = null
                  where id = ?2 and excluded_reason is not null",
                [&db.now_iso(), id],
            )?;
            if changed > 0 {
                delete_mirror(db, id)?;
            }
            n += changed;
        }
        Ok(n)
    })
}

// Espejos -----------------------------------------------------------------------
//
// La salida hacia una cuenta propia llega por correo, pero el banco de destino
// nunca avisa la entrada. Si el usuario dijo a qué banco llega lo que manda
// desde cada uno, se crea la entrada: fuera de los totales y enlazada a la salida.

pub type Destinations = BTreeMap<String, String>;

pub fn destinations(db: &Db) -> Result<Destinations> {
    Ok(db.setting("own_transfer_destinations")?.unwrap_or_default())
}

pub fn set_destinations(db: &Db, input: &Destinations) -> Result<Destinations> {
    let mut clean = Destinations::new();
    for (origin, dest) in input {
        let (origin, dest) = (origin.trim(), dest.trim());
        if origin.is_empty() || dest.is_empty() {
            return Err(Error::invalid("Los bancos no pueden estar vacíos"));
        }
        if origin.chars().count() > 40 || dest.chars().count() > 40 {
            return Err(Error::invalid("Cada banco debe tener hasta 40 caracteres"));
        }
        if fold(origin) == fold(dest) {
            return Err(Error::invalid("El banco de destino debe ser distinto al de origen"));
        }
        clean.insert(origin.to_owned(), dest.to_owned());
    }
    db.set_setting("own_transfer_destinations", &clean)?;
    Ok(clean)
}

fn mirror_counterparty(origin: &str, counterparty: &str) -> String {
    let c = fold(counterparty);
    let via = if c.trim_start().starts_with("plin") {
        " (Plin)"
    } else if c.contains("yape") {
        " (Yape)"
    } else {
        ""
    };
    format!("Desde tu {origin}{via}")
}

fn own_name_expenses(db: &Db) -> Result<Vec<Movement>> {
    let names = own_names(db)?;
    if names.is_empty() {
        return Ok(vec![]);
    }
    let filter = movements::Filter { kind: Some(MovementKind::Expense), ..Default::default() };
    Ok(movements::list(db, &filter)?
        .into_iter()
        .filter(|m| m.transfer_of.is_none() && m.provider.is_some())
        .filter(|m| m.counterparty.as_deref().is_some_and(|c| matches_own_name(c, &names)))
        .collect())
}

/// Crea las entradas que falten; con `ids`, solo para esas salidas. Se puede repetir.
pub fn create_mirrors(db: &Db, ids: Option<&[String]>) -> Result<usize> {
    let destinations = destinations(db)?;
    if destinations.is_empty() {
        return Ok(0);
    }
    let mut created = 0;
    for origin in own_name_expenses(db)? {
        if !origin.excluded || ids.is_some_and(|ids| !ids.contains(&origin.id)) {
            continue;
        }
        let provider = origin.provider.as_deref().unwrap_or_default();
        let Some(dest) = destinations.get(provider) else { continue };
        let who = mirror_counterparty(provider, origin.counterparty.as_deref().unwrap_or_default());
        let id = new_id();
        created += db.conn.execute(
            "insert into movements (id, kind, amount, currency, source, provider, counterparty, occurred_at, created_at,
                                    fx_rate, fx_rate_date, fx_rate_source, excluded_at, excluded_reason, reviewed_at, transfer_of)
             select ?1, 'income', amount, currency, source, ?2, ?3, occurred_at, ?4,
                    fx_rate, fx_rate_date, fx_rate_source, ?4, 'own_transfer', ?4, id
               from movements where id = ?5
             on conflict do nothing",
            params![id, dest, who, db.now_iso(), origin.id],
        )?;
        accounts::place(db, Some(&id))?;
    }
    Ok(created)
}

pub fn delete_mirror(db: &Db, origin_id: &str) -> Result<usize> {
    Ok(db.conn.execute("delete from movements where transfer_of = ?1", [origin_id])?)
}

/// Bancos desde los que el usuario se manda plata a sí mismo.
pub fn origin_providers(db: &Db) -> Result<Vec<String>> {
    let set: std::collections::BTreeSet<_> = own_name_expenses(db)?.into_iter().filter_map(|m| m.provider).collect();
    Ok(set.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::money::Cents;
    use crate::services::movements::NewMovement;

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }
    fn imported(db: &Db, who: &str) -> Movement {
        movements::create(db, NewMovement {
            counterparty: Some(who.into()),
            provider: Some("BCP".into()),
            source: MovementSource::Email,
            ..NewMovement::expense(Cents(5_000))
        })
        .unwrap()
    }

    #[test]
    fn detecta_pagos_de_tarjeta_sin_confundir_comercios() {
        for t in ["Pago Tarjeta de crédito ****1234", "pago de la tarjeta", "PAGO TC", "Pago mi tarjeta"] {
            assert_eq!(detect(Some(t), None, &[]), Some(ExclusionReason::CardPayment), "{t}");
        }
        for t in ["Culqi *TARJETA*IO", "Pagos Tarjetas SA", "TCHAIKOVSKY", "Tarjeta de regalo"] {
            assert_eq!(detect(Some(t), None, &[]), None, "{t}");
        }
    }

    #[test]
    fn detecta_solo_frases_en_primera_persona() {
        for t in ["Transferencia entre mis cuentas", "A cuenta propia", "Transf. propia", "a mi cuenta BBVA"] {
            assert_eq!(detect(Some(t), None, &[]), Some(ExclusionReason::OwnTransfer), "{t}");
        }
        assert_eq!(detect(Some("Transferencia a terceros"), None, &[]), None);
        assert_eq!(detect(None, None, &[]), None);
    }

    #[test]
    fn reconoce_tus_nombres_con_prefijos_y_mascaras() {
        let own = names(&["Ana Lucía Torres", "Ana L Torres Q"]);
        for hit in [
            "PLIN-ANA LUCIA TORRES",
            "Ana Lucia Torres Quispe",
            "Transf. a Ana Lucia Torres 0450000000000",
            "TORRES LUC** AN*",
        ] {
            assert!(matches_own_name(hit, &own), "{hit}");
        }
        // Menos de dos letras visibles, o menos de tres palabras, no alcanza.
        for miss in ["Ana L Torres R", "Ana Torres", "Luis Torres", "PLIN", "TORRES LUC** A**", "TO** AN**", ""] {
            assert!(!matches_own_name(miss, &own), "{miss}");
        }
        assert!(!matches_own_name("Ana", &names(&["Ana"])), "un solo nombre no basta");
    }

    #[test]
    fn limpia_los_nombres_guardados() {
        let db = Db::in_memory().unwrap();
        assert_eq!(set_own_names(&db, &names(&["  Ana   Torres ", "ANA TORRES"])).unwrap(), names(&["Ana Torres"]));
        assert!(set_own_names(&db, &names(&["ab"])).is_err());
        let many: Vec<_> = (0..11).map(|i| format!("Ana Torres{}", "x".repeat(i))).collect();
        assert!(set_own_names(&db, &many).is_err());
    }

    #[test]
    fn el_espejo_nace_y_muere_con_su_salida() {
        let db = Db::in_memory().unwrap();
        set_own_names(&db, &names(&["Ana Torres"])).unwrap();
        set_destinations(&db, &Destinations::from([("BCP".into(), "Interbank".into())])).unwrap();
        let out = imported(&db, "PLIN-ANA TORRES");
        assert_eq!(out.excluded_reason, Some(ExclusionReason::OwnTransfer));
        let filter = movements::Filter { kind: Some(MovementKind::Income), ..Default::default() };
        let mirror = movements::list(&db, &filter).unwrap().remove(0);
        assert_eq!(mirror.counterparty.as_deref(), Some("Desde tu BCP (Plin)"));
        assert_eq!((mirror.provider.as_deref(), mirror.excluded), (Some("Interbank"), true));
        assert_eq!(create_mirrors(&db, None).unwrap(), 0, "no se duplica");
        assert_eq!(include(&db, std::slice::from_ref(&out.id)).unwrap(), 1);
        assert!(movements::list(&db, &filter).unwrap().is_empty());
        assert!(own_transfer_candidates(&db).unwrap().is_empty(), "lo que se volvió a contar no se propone otra vez");
    }

    #[test]
    fn aplica_los_nombres_al_historial() {
        let db = Db::in_memory().unwrap();
        let m = imported(&db, "Ana Torres Quispe");
        assert!(!m.excluded);
        set_own_names(&db, &names(&["Ana Torres"])).unwrap();
        let ids: Vec<_> = own_transfer_candidates(&db).unwrap().into_iter().map(|m| m.id).collect();
        assert_eq!(ids, vec![m.id.clone()]);
        assert_eq!(exclude(&db, &ids, ExclusionReason::OwnTransfer).unwrap(), 1);
        assert!(movements::get(&db, &m.id).unwrap().excluded);
    }

    #[test]
    fn incluir_no_toca_lo_excluido_a_mano() {
        let db = Db::in_memory().unwrap();
        let m = imported(&db, "Tambo");
        movements::update(&db, &m.id, movements::Patch { excluded: Some(true), ..Default::default() }).unwrap();
        assert_eq!(include(&db, std::slice::from_ref(&m.id)).unwrap(), 0);
        assert!(movements::get(&db, &m.id).unwrap().excluded);
    }

    #[test]
    fn valida_los_destinos() {
        let db = Db::in_memory().unwrap();
        for (a, b) in [("BCP", " bcp "), ("", "BCP"), ("BCP", "")] {
            assert!(set_destinations(&db, &Destinations::from([(a.into(), b.into())])).is_err());
        }
    }
}
