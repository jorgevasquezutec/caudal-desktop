//! Lo que un agente propone. Nada cuenta hasta que el usuario lo aprueba.
//!
//! El agente lee correos y archivos escritos por terceros, que podrían traer
//! instrucciones ocultas. Por eso solo puede escribir aquí: lo peor que puede
//! pasar es una propuesta absurda, que se rechaza con un clic.

use crate::dates::{lima_noon, parse_date, to_iso};
use crate::db::new_id;
use crate::error::{Error, Result};
use crate::models::{json_column, text_enum, MovementKind, MovementSource};
use crate::money::{Cents, Currency, FxRate};
use crate::services::documents::{self, DocumentStatus};
use crate::services::movements::{self, NewMovement, Patch};
use crate::services::{categories, rules, tags};
use crate::text::{clean, fold};
use crate::Db;
use chrono::NaiveDate;
use rusqlite::{params, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

const MAX_BATCH: usize = 300;

text_enum!(ProposalStatus { Pending = "pending", Approved = "approved", Rejected = "rejected" });

/// Un movimiento propuesto. Los nombres van en lenguaje llano porque los
/// escribe un modelo; se validan al proponer y otra vez al aprobar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MovementDraft {
    pub kind: MovementKind,
    pub amount: Cents,
    pub currency: Currency,
    pub date: NaiveDate,
    #[serde(default)]
    pub counterparty: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    /// Banco, tarjeta o billetera.
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub category_id: Option<String>,
    #[serde(default)]
    pub fx_rate: Option<FxRate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Payload {
    Movement(MovementDraft),
    Categorize { movement_id: String, category_id: String },
    Rule { keyword: String, category_id: String },
}

impl Payload {
    fn kind(&self) -> &'static str {
        match self {
            Self::Movement(_) => "movement",
            Self::Categorize { .. } => "categorize",
            Self::Rule { .. } => "rule",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Proposal {
    pub id: String,
    pub batch_id: String,
    pub payload: Payload,
    pub reason: Option<String>,
    pub agent: Option<String>,
    pub document_id: Option<String>,
    pub status: ProposalStatus,
    pub result_id: Option<String>,
}

fn from_row(r: &Row<'_>) -> rusqlite::Result<Proposal> {
    Ok(Proposal {
        id: r.get("id")?,
        batch_id: r.get("batch_id")?,
        payload: json_column(r, "payload")?,
        reason: r.get("reason")?,
        agent: r.get("agent")?,
        document_id: r.get("document_id")?,
        status: r.get("status")?,
        result_id: r.get("result_id")?,
    })
}

pub fn pending(db: &Db) -> Result<Vec<Proposal>> {
    let mut st =
        db.conn.prepare_cached("select * from proposals where status = 'pending' order by created_at, rowid")?;
    let rows = st.query_map([], from_row)?.collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

pub fn count_pending(db: &Db) -> Result<i64> {
    Ok(db.conn.query_row("select count(*) from proposals where status = 'pending'", [], |r| r.get(0))?)
}

pub fn get(db: &Db, id: &str) -> Result<Proposal> {
    db.conn
        .query_row("select * from proposals where id = ?1", [id], from_row)
        .optional()?
        .ok_or_else(|| Error::not_found("La propuesta ya no existe"))
}

/// Lo que hay que saber del correo del que salió, antes de creerle.
pub fn warning(db: &Db, p: &Proposal) -> Result<Option<&'static str>> {
    p.document_id.as_ref().map_or(Ok(None), |id| Ok(documents::get(db, id)?.warning()))
}

fn validate(db: &Db, payload: &Payload) -> Result<()> {
    match payload {
        Payload::Movement(d) => {
            if !d.amount.is_positive() {
                return Err(Error::invalid("El monto debe ser mayor que cero"));
            }
            if d.fx_rate.is_some() && d.currency != Currency::Usd {
                return Err(Error::invalid("El tipo de cambio solo aplica a movimientos en dólares"));
            }
            // Un año mal leído (2062 por 2026) es el error típico de un modelo.
            if d.date > db.today() + chrono::Duration::days(366) || d.date.format("%Y").to_string() < "2000".into() {
                return Err(Error::invalid(format!("La fecha {} no parece correcta", d.date)));
            }
            match &d.category_id {
                Some(id) => categories::require_kind(db, id, d.kind),
                None => Ok(()),
            }
        }
        Payload::Categorize { movement_id, category_id } => {
            categories::require_kind(db, category_id, movements::get(db, movement_id)?.kind)
        }
        Payload::Rule { keyword, category_id } => {
            if keyword.trim().chars().count() < 3 {
                return Err(Error::invalid("La palabra clave debe tener al menos 3 caracteres"));
            }
            categories::get(db, category_id).map(drop)
        }
    }
}

/// Quién propone y de dónde sale.
#[derive(Debug, Clone, Copy, Default)]
pub struct Batch<'a> {
    pub agent: Option<&'a str>,
    pub document_id: Option<&'a str>,
    /// Sigue al lote anterior del documento en vez de reemplazarlo.
    pub more: bool,
    /// Reemplaza solo este lote, y deja los demás del documento.
    pub replaces: Option<&'a str>,
}

impl<'a> Batch<'a> {
    pub fn by(agent: Option<&'a str>) -> Self {
        Self { agent, ..Default::default() }
    }
}

/// Guarda un lote de propuestas, todo o nada. Si algo no vale, el error dice
/// cuál y por qué, para que el agente lo corrija y vuelva a intentar. Devuelve
/// también cuántas del mismo documento reemplazó.
pub fn propose(db: &Db, batch: Batch<'_>, items: Vec<(Payload, Option<String>)>) -> Result<(Vec<Proposal>, usize)> {
    let Batch { agent, document_id, more, replaces } = batch;
    if items.is_empty() || items.len() > MAX_BATCH {
        return Err(Error::invalid(format!("Envía entre 1 y {MAX_BATCH} propuestas por vez")));
    }
    db.tx(|| {
        let mut replaced = 0;
        if let Some(old) = replaces {
            replaced = db.conn.execute(
                "delete from proposals where batch_id = ?1 and document_id is ?2 and status = 'pending'",
                params![old, document_id],
            )?;
            if replaced == 0 {
                return Err(Error::invalid("De esa tanda ya no queda nada pendiente: la persona ya decidió"));
            }
        }
        if let Some(id) = document_id {
            let doc = documents::get(db, id)?;
            if !matches!(doc.status, DocumentStatus::NeedsAgent | DocumentStatus::Failed | DocumentStatus::Proposed) {
                return Err(Error::invalid("Ese documento ya se procesó"));
            }
            // Un segundo intento reemplaza lo pendiente en vez de duplicarlo.
            if !more && replaces.is_none() {
                replaced = db.conn.execute("delete from proposals where document_id = ?1 and status = 'pending'", [id])?;
            }
        }
        let batch_id = new_id();
        let mut out = vec![];
        for (i, (payload, reason)) in items.into_iter().enumerate() {
            validate(db, &payload).map_err(|e| Error::invalid(format!("Propuesta {}: {e}", i + 1)))?;
            let id = new_id();
            db.conn.execute(
                "insert into proposals (id, batch_id, kind, payload, reason, agent, document_id, created_at)
                 values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    id,
                    batch_id,
                    payload.kind(),
                    serde_json::to_string(&payload)?,
                    clean(reason.as_deref()).map(|r| r.chars().take(300).collect::<String>()),
                    agent,
                    document_id,
                    db.now_iso()
                ],
            )?;
            out.push(get(db, &id)?);
        }
        if let Some(id) = document_id {
            documents::set_status(db, id, DocumentStatus::Proposed, None)?;
        }
        Ok((out, replaced))
    })
}

/// El agente leyó el documento y dice que no hay ningún movimiento en él, o que lo
/// que propuso ya existía: eso se retira. Lo que la persona ya decidió no se toca.
pub fn dismiss_document(db: &Db, document_id: &str, reason: &str) -> Result<()> {
    db.tx(|| {
        let doc = documents::get(db, document_id)?;
        if !matches!(doc.status, DocumentStatus::NeedsAgent | DocumentStatus::Failed | DocumentStatus::Proposed) {
            return Err(Error::invalid("Ese documento ya se procesó"));
        }
        db.conn.execute("delete from proposals where document_id = ?1 and status = 'pending'", [document_id])?;
        let decided = "select 1 from proposals where document_id = ?1";
        if db.conn.prepare_cached(decided)?.exists([document_id])? {
            return documents::set_status(db, document_id, DocumentStatus::Done, None);
        }
        let reason: String = reason.trim().chars().take(300).collect();
        documents::set_status(db, document_id, DocumentStatus::Ignored, Some(&format!("Según el agente: {reason}")))
    })
}

/// Corrige una propuesta pendiente antes de aprobarla.
pub fn edit(db: &Db, id: &str, draft: MovementDraft) -> Result<Proposal> {
    let p = get(db, id)?;
    if p.status != ProposalStatus::Pending || !matches!(p.payload, Payload::Movement(_)) {
        return Err(Error::invalid("Esta propuesta ya no se puede editar"));
    }
    let payload = Payload::Movement(draft);
    validate(db, &payload)?;
    db.conn.execute("update proposals set payload = ?1 where id = ?2", [&serde_json::to_string(&payload)?, id])?;
    get(db, id)
}

fn apply(db: &Db, p: &Proposal) -> Result<String> {
    validate(db, &p.payload)?;
    match &p.payload {
        Payload::Movement(d) => {
            let row: i64 = match &p.document_id {
                Some(doc) => db.conn.query_row(
                    "select coalesce(max(document_row) + 1, 0) from movements where document_id = ?1",
                    [doc],
                    |r| r.get(0),
                )?,
                None => 0,
            };
            let m = movements::create(db, NewMovement {
                currency: d.currency,
                source: MovementSource::Agent,
                provider: d.provider.clone(),
                counterparty: d.counterparty.clone(),
                note: d.note.clone(),
                category_id: d.category_id.clone(),
                occurred_at: Some(lima_noon(d.date)),
                fx_rate: d.fx_rate,
                document: p.document_id.clone().map(|doc| (doc, row)),
                ..NewMovement::new(d.kind, d.amount)
            })?;
            // Aprobarlo ya fue revisarlo.
            movements::set_reviewed(db, std::slice::from_ref(&m.id), true)?;
            Ok(m.id)
        }
        Payload::Categorize { movement_id, category_id } => {
            let patch = Patch { category_id: Some(Some(category_id.clone())), ..Default::default() };
            Ok(movements::update(db, movement_id, patch)?.id)
        }
        Payload::Rule { keyword, category_id } => Ok(rules::create(db, keyword, Some(category_id), &[])?.id),
    }
}

/// Cuando ya no queda nada pendiente de un documento, está terminado. Uno largo se
/// lee por partes: aunque la persona ya haya aprobado las primeras, puede que el
/// agente siga con las demás, así que se espera un rato antes de olvidar el texto.
pub fn close_documents(db: &Db) -> Result<()> {
    db.conn.execute(
        "update documents set status = 'done', body = '' where status = 'proposed'
            and not exists (select 1 from proposals p where p.document_id = documents.id and p.status = 'pending')
            and (length(body) <= ?1
                 or not exists (select 1 from proposals p where p.document_id = documents.id and p.created_at > ?2))",
        params![documents::PAGE_CHARS as i64, to_iso(db.now() - chrono::Duration::hours(1))],
    )?;
    Ok(())
}

fn decide(db: &Db, ids: &[String], approve: bool) -> Result<usize> {
    db.tx(|| {
        let mut n = 0;
        for id in ids {
            let p = get(db, id)?;
            // Dos clics seguidos no crean el movimiento dos veces.
            if p.status != ProposalStatus::Pending {
                continue;
            }
            let result = if approve { Some(apply(db, &p)?) } else { None };
            let status = if approve { ProposalStatus::Approved } else { ProposalStatus::Rejected };
            db.conn.execute(
                "update proposals set status = ?1, result_id = ?2, decided_at = ?3 where id = ?4",
                params![status, result, db.now_iso(), id],
            )?;
            n += 1;
        }
        close_documents(db)?;
        Ok(n)
    })
}

/// Aprueba todo o nada: si una falla, no se guarda ninguna.
pub fn approve(db: &Db, ids: &[String]) -> Result<usize> {
    decide(db, ids, true)
}
pub fn reject(db: &Db, ids: &[String]) -> Result<usize> {
    decide(db, ids, false)
}

/// Busca una categoría por su nombre, como la escribiría un modelo.
pub fn category_by_name(db: &Db, name: &str, kind: MovementKind) -> Result<String> {
    let all = categories::list(db)?;
    let wanted = fold(name.trim());
    if let Some(c) = all.iter().find(|c| c.kind == kind && fold(&c.name) == wanted) {
        return Ok(c.id.clone());
    }
    let options: Vec<_> = all.iter().filter(|c| c.kind == kind).map(|c| c.name.as_str()).collect();
    Err(Error::invalid(format!("No existe la categoría «{name}». Opciones: {}", options.join(", "))))
}

/// Etiquetas disponibles, para que el agente no invente.
pub fn tag_names(db: &Db) -> Result<Vec<String>> {
    Ok(tags::list(db)?.into_iter().map(|t| t.tag.name).collect())
}

/// Fecha "AAAA-MM-DD" con un error que el agente entienda.
pub fn agent_date(s: &str) -> Result<NaiveDate> {
    parse_date(s).ok_or_else(|| Error::invalid(format!("Fecha inválida «{s}»: usa AAAA-MM-DD")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dates::from_iso;
    use crate::services::movements::Filter;

    fn db() -> Db {
        Db::in_memory().unwrap().with_clock(|| from_iso("2026-07-15T17:00:00Z").unwrap())
    }
    fn draft(cents: i64) -> MovementDraft {
        MovementDraft {
            kind: MovementKind::Expense,
            amount: Cents(cents),
            currency: Currency::Pen,
            date: parse_date("2026-07-10").unwrap(),
            counterparty: Some("Tambo".into()),
            note: None,
            provider: Some("Caja Sullana".into()),
            category_id: None,
            fx_rate: None,
        }
    }
    fn document(db: &Db) -> String {
        db.conn
            .execute(
                "insert into documents (id, source, external_id, content_type, received_at, body, status, created_at)
                 values ('doc', 'email', 'x', 'text/html', '2026-07-10T17:00:00.000Z', 'texto', 'needs_agent', '')",
                [],
            )
            .unwrap();
        "doc".into()
    }
    fn count(db: &Db) -> usize {
        movements::count(db, &Filter::default()).unwrap()
    }

    #[test]
    fn proponer_no_crea_nada_hasta_aprobar() {
        let db = db();
        let doc = document(&db);
        let items = vec![(Payload::Movement(draft(100)), Some("dice consumo".into())), (Payload::Movement(draft(200)), None)];
        let p = propose(&db, Batch { document_id: Some(&doc), ..Batch::by(Some("claude")) }, items).unwrap().0;
        assert_eq!((count(&db), count_pending(&db).unwrap()), (0, 2));
        assert_eq!(documents::get(&db, &doc).unwrap().status, DocumentStatus::Proposed);
        approve(&db, std::slice::from_ref(&p[0].id)).unwrap();
        approve(&db, std::slice::from_ref(&p[0].id)).unwrap();
        assert_eq!(count(&db), 1, "aprobar dos veces no duplica");
        reject(&db, std::slice::from_ref(&p[1].id)).unwrap();
        let d = documents::get(&db, &doc).unwrap();
        assert_eq!((d.status, d.body.as_str()), (DocumentStatus::Done, ""), "terminado: ya no se guarda el texto");
        let m = movements::list(&db, &Filter::default()).unwrap().remove(0);
        assert_eq!((m.source, m.reviewed), (MovementSource::Agent, true));
    }

    #[test]
    fn un_segundo_intento_reemplaza_lo_pendiente() {
        let db = db();
        let doc = document(&db);
        let send = |cents, more| {
            let batch = Batch { document_id: Some(&doc), more, ..Default::default() };
            propose(&db, batch, vec![(Payload::Movement(draft(cents)), None)]).unwrap().1
        };
        assert_eq!((send(100, false), send(150, false)), (0, 1), "dice cuántas reemplazó");
        assert_eq!(count_pending(&db).unwrap(), 1);
        // Un documento largo llega en varias llamadas.
        assert_eq!((send(200, true), count_pending(&db).unwrap()), (0, 2));
    }

    #[test]
    fn corregir_una_tanda_no_borra_las_demas() {
        let db = db();
        let doc = document(&db);
        let send = |cents, more, replaces: Option<&str>| {
            let batch = Batch { document_id: Some(&doc), more, replaces, ..Default::default() };
            propose(&db, batch, vec![(Payload::Movement(draft(cents)), None), (Payload::Movement(draft(cents + 1)), None)])
        };
        let first = send(100, false, None).unwrap().0;
        let second = send(200, true, None).unwrap().0;
        assert_eq!(send(300, false, Some(&second[0].batch_id)).unwrap().1, 2);
        assert_eq!(count_pending(&db).unwrap(), 4, "la primera tanda sigue");
        assert!(send(400, false, Some(&second[0].batch_id)).is_err(), "esa ya no existe");

        // Si todo ya estaba registrado, se retira; lo decidido por la persona queda.
        approve(&db, std::slice::from_ref(&first[0].id)).unwrap();
        dismiss_document(&db, &doc, "ya estaban").unwrap();
        assert_eq!((count_pending(&db).unwrap(), documents::get(&db, &doc).unwrap().status), (0, DocumentStatus::Done));
        assert_eq!(movements::count(&db, &Filter::default()).unwrap(), 1);
    }

    #[test]
    fn aprobar_el_comienzo_de_uno_largo_no_corta_el_resto() {
        let db = db();
        let doc = document(&db);
        db.conn.execute("update documents set body = ?1 where id = ?2", ["x".repeat(documents::PAGE_CHARS + 1), doc.clone()]).unwrap();
        let send = |cents| {
            let batch = Batch { document_id: Some(&doc), more: true, ..Default::default() };
            propose(&db, batch, vec![(Payload::Movement(draft(cents)), None)]).unwrap().0.remove(0).id
        };
        approve(&db, &[send(100)]).unwrap();
        assert!(!documents::get(&db, &doc).unwrap().body.is_empty(), "el agente puede seguir leyendo");
        approve(&db, &[send(200)]).unwrap();
        assert_eq!(movements::count(&db, &Filter::default()).unwrap(), 2);
        // Pasado un rato, se da por terminado.
        db.conn.execute("update proposals set created_at = '2020-01-01T00:00:00.000Z'", []).unwrap();
        close_documents(&db).unwrap();
        let d = documents::get(&db, &doc).unwrap();
        assert_eq!((d.status, d.body.as_str()), (DocumentStatus::Done, ""));
    }

    #[test]
    fn rechaza_el_lote_completo_si_algo_no_vale() {
        let db = db();
        let income = categories::list(&db).unwrap().into_iter().find(|c| c.kind == MovementKind::Income).unwrap().id;
        for bad in [
            draft(0),
            MovementDraft { date: parse_date("2062-07-10").unwrap(), ..draft(1) },
            MovementDraft { category_id: Some(income), ..draft(1) },
        ] {
            let e = propose(&db, Batch::default(), vec![(Payload::Movement(draft(1)), None), (Payload::Movement(bad), None)]);
            assert!(e.unwrap_err().to_string().starts_with("Propuesta 2:"));
        }
        assert_eq!(count_pending(&db).unwrap(), 0);
    }

    #[test]
    fn categoriza_y_crea_reglas_al_aprobar() {
        let db = db();
        let food = category_by_name(&db, "comida", MovementKind::Expense).unwrap();
        let m = movements::create(&db, NewMovement::expense(Cents(1))).unwrap();
        let p = propose(&db, Batch::default(), vec![
            (Payload::Categorize { movement_id: m.id.clone(), category_id: food.clone() }, None),
            (Payload::Rule { keyword: "tambo".into(), category_id: food.clone() }, None),
        ])
        .unwrap().0;
        assert_eq!(movements::get(&db, &m.id).unwrap().category_id, None);
        approve(&db, &p.iter().map(|p| p.id.clone()).collect::<Vec<_>>()).unwrap();
        assert_eq!(movements::get(&db, &m.id).unwrap().category_id, Some(food));
        assert_eq!(rules::list(&db).unwrap().len(), 1);
    }

    #[test]
    fn si_una_falla_al_aprobar_no_se_guarda_ninguna() {
        let db = db();
        let food = category_by_name(&db, "Comida", MovementKind::Expense).unwrap();
        let p = propose(&db, Batch::default(), vec![
            (Payload::Movement(draft(1)), None),
            (Payload::Rule { keyword: "tambo".into(), category_id: food.clone() }, None),
        ])
        .unwrap().0;
        categories::delete(&db, &food).unwrap();
        assert!(approve(&db, &p.iter().map(|p| p.id.clone()).collect::<Vec<_>>()).is_err());
        assert_eq!((count(&db), count_pending(&db).unwrap()), (0, 2));
    }

    #[test]
    fn se_puede_corregir_antes_de_aprobar() {
        let db = db();
        let p = propose(&db, Batch::default(), vec![(Payload::Movement(draft(1)), None)]).unwrap().0.remove(0);
        edit(&db, &p.id, draft(999)).unwrap();
        approve(&db, std::slice::from_ref(&p.id)).unwrap();
        assert_eq!(movements::list(&db, &Filter::default()).unwrap()[0].amount, Cents(999));
        assert!(edit(&db, &p.id, draft(1)).is_err());
    }

    #[test]
    fn descartar_un_documento_queda_a_la_vista_con_su_motivo() {
        let db = db();
        let doc = document(&db);
        dismiss_document(&db, &doc, "Es publicidad").unwrap();
        let d = documents::get(&db, &doc).unwrap();
        assert_eq!((d.status, d.error.as_deref()), (DocumentStatus::Ignored, Some("Según el agente: Es publicidad")));
        assert!(dismiss_document(&db, &doc, "otra vez").is_err());
    }

    #[test]
    fn una_categoria_inexistente_dice_las_opciones() {
        let e = category_by_name(&db(), "Mascotas", MovementKind::Income).unwrap_err().to_string();
        assert!(e.contains("Otros, Sueldo"), "{e}");
    }
}
