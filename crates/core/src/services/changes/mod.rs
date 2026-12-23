//! Cambios pedidos desde el chat.
//!
//! El agente nunca toca las cuentas: deja aquí lo que se le pidió, ya ensayado.
//! La persona ve en una tarjeta exactamente qué va a pasar, confirma, y solo
//! entonces la app lo aplica. Todo lo aplicado se puede deshacer.

mod ops;
mod record;

pub use ops::*;

use crate::db::new_id;
use crate::error::{Error, Result};
use crate::models::{json_column, text_enum};
use crate::Db;
use record::{Recorder, RowChange};
use rusqlite::{params, Row};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;

/// Una respuesta no puede dejar más que esto por confirmar.
const MAX_PENDING: usize = 100;
/// Pasado este tiempo ya no se guarda cómo deshacerlo.
const KEEP_DAYS: i64 = 90;

text_enum!(ChangeStatus { Pending = "pending", Done = "done", Canceled = "canceled", Undone = "undone" });

/// Qué hace un cambio, en palabras. Sale de ensayarlo, no de lo que diga el agente.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Effect {
    pub title: String,
    pub lines: Vec<String>,
    /// Algo que conviene mirar antes de confirmar.
    pub warning: Option<String>,
    /// Borra, o toca muchas cosas a la vez: siempre se pregunta.
    pub careful: bool,
}

impl Effect {
    fn new(title: impl Into<String>, lines: Vec<String>) -> Self {
        Self { title: title.into(), lines, warning: None, careful: false }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub id: String,
    pub change: Change,
    pub effect: Effect,
    pub status: ChangeStatus,
}

impl Entry {
    /// Sus datos, sin lo que quedó vacío.
    pub fn args(&self) -> serde_json::Value {
        let mut args = serde_json::to_value(&self.change).map(|mut v| v["args"].take()).unwrap_or_default();
        if let Some(map) = args.as_object_mut() {
            map.retain(|_, v| !v.is_null() && v.as_array().is_none_or(|a| !a.is_empty()));
        }
        args
    }
}

fn from_row(r: &Row<'_>) -> rusqlite::Result<Entry> {
    Ok(Entry {
        id: r.get("id")?,
        change: json_column(r, "change")?,
        effect: json_column(r, "effect")?,
        status: r.get("status")?,
    })
}

/// Los cambios de una respuesta, en el orden en que se pidieron.
pub fn of_turn(db: &Db, turn: &str) -> Result<Vec<Entry>> {
    let mut st = db.conn.prepare_cached("select * from chat_changes where turn = ?1 order by rowid")?;
    let rows = st.query_map([turn], from_row)?.collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

/// Otro cambio por confirmar que parece el mismo, pedido antes que este.
pub fn twin<'a>(list: &'a [Entry], entry: &Entry) -> Option<&'a Entry> {
    let waiting = |e: &&Entry| e.status == ChangeStatus::Pending;
    list.iter().take_while(|e| e.id != entry.id).filter(waiting).find(|e| waiting(&entry) && entry.change.resembles(&e.change))
}

fn pending(db: &Db, turn: &str) -> Result<Vec<Entry>> {
    let mut all = of_turn(db, turn)?;
    all.retain(|e| e.status == ChangeStatus::Pending);
    Ok(all)
}

/// Lo hace de verdad y lo revierte: así se sabe si se puede y qué cambiaría.
fn rehearse(db: &Db, before: &[Entry], change: &Change) -> Result<Effect> {
    let effect = RefCell::new(None);
    let result: Result<()> = db.tx(|| {
        // Puede apoyarse en algo que se pidió antes en la misma respuesta.
        for e in before {
            e.change.apply(db)?;
        }
        *effect.borrow_mut() = Some(change.apply(db)?);
        Err(Error::invalid("ensayo"))
    });
    effect.into_inner().ok_or_else(|| result.expect_err("sin efecto, hubo un error"))
}

/// Deja un cambio por confirmar. Si no se puede hacer, dice por qué.
pub fn propose(db: &Db, turn: &str, mut change: Change) -> Result<Entry> {
    change.pin(db)?;
    let before = pending(db, turn)?;
    if before.len() >= MAX_PENDING {
        return Err(Error::invalid(format!("Ya hay {MAX_PENDING} cambios por confirmar: confírmalos primero")));
    }
    if before.iter().any(|e| e.change == change) {
        return Err(Error::invalid("Ese mismo cambio ya está por confirmar"));
    }
    let effect = rehearse(db, &before, &change)?;
    let id = new_id();
    db.conn.execute(
        "insert into chat_changes (id, turn, change, effect, created_at) values (?1, ?2, ?3, ?4, ?5)",
        params![id, turn, serde_json::to_string(&change)?, serde_json::to_string(&effect)?, db.now_iso()],
    )?;
    Ok(Entry { id, change, effect, status: ChangeStatus::Pending })
}

/// Corrige uno por confirmar: `fields` trae solo lo que cambia. Sin `id`, el único que hay.
pub fn amend(db: &Db, turn: &str, id: Option<&str>, fields: serde_json::Map<String, serde_json::Value>) -> Result<Entry> {
    let mut before = pending(db, turn)?;
    let at = match id {
        Some(id) => before.iter().position(|e| e.id == id),
        None if before.len() == 1 => Some(0),
        None => return Err(Error::invalid("Hay varios cambios por confirmar, o ninguno: di cuál con «pendingId»")),
    };
    let at = at.ok_or_else(|| Error::not_found("Ese cambio ya no está por confirmar"))?;
    let entry = before.swap_remove(at);
    before.truncate(at);
    let mut json = serde_json::to_value(&entry.change)?;
    if let Some(args) = json["args"].as_object_mut() {
        args.extend(fields);
    }
    let mut change: Change = serde_json::from_value(json).map_err(|e| Error::invalid(e.to_string()))?;
    change.pin(db)?;
    let effect = rehearse(db, &before, &change)?;
    db.conn.execute(
        "update chat_changes set change = ?1, effect = ?2 where id = ?3",
        params![serde_json::to_string(&change)?, serde_json::to_string(&effect)?, entry.id],
    )?;
    Ok(Entry { change, effect, ..entry })
}

/// Pasa lo pendiente a la respuesta siguiente, para decidirlo todo en un solo lugar.
pub fn carry(db: &Db, from: &str, to: &str) -> Result<usize> {
    Ok(db.conn.execute("update chat_changes set turn = ?1 where turn = ?2 and status = 'pending'", [to, from])?)
}

/// Hace todo lo pendiente de una respuesta, o nada. Se hace lo que se mostró: si
/// entretanto cambió algo y saldría distinto, la tarjeta se actualiza y se vuelve a
/// preguntar.
pub fn confirm(db: &Db, turn: &str) -> Result<usize> {
    let mut stale = false;
    let done = db.tx(|| {
        let list = pending(db, turn)?;
        let recorder = Recorder::start(db)?;
        for e in &list {
            let effect = e.change.apply(db)?;
            if effect != e.effect {
                stale = true;
                return Err(Error::invalid("Algo cambió desde que lo viste. Mira otra vez la tarjeta y confirma si sigue bien."));
            }
            db.conn.execute(
                "update chat_changes set status = 'done', effect = ?1, undo = ?2, decided_at = ?3 where id = ?4",
                params![
                    serde_json::to_string(&effect)?,
                    serde_json::to_string(&recorder.take()?)?,
                    db.now_iso(),
                    e.id
                ],
            )?;
        }
        recorder.finish()?;
        Ok(list.len())
    });
    if stale {
        rehearse_again(db, turn)?;
    }
    done
}

/// Pone en cada tarjeta lo que pasaría ahora.
fn rehearse_again(db: &Db, turn: &str) -> Result<()> {
    let list = pending(db, turn)?;
    for (i, e) in list.iter().enumerate() {
        // El que ya no se puede hacer se queda como estaba, y al confirmar dirá por qué.
        if let Ok(effect) = rehearse(db, &list[..i], &e.change) {
            db.conn.execute("update chat_changes set effect = ?1 where id = ?2", [&serde_json::to_string(&effect)?, &e.id])?;
        }
    }
    Ok(())
}

/// Descarta uno, o todos los pendientes de una respuesta.
pub fn cancel(db: &Db, turn: &str, only: Option<&str>) -> Result<usize> {
    Ok(db.conn.execute(
        "update chat_changes set status = 'canceled', decided_at = ?1
          where turn = ?2 and status = 'pending' and (?3 is null or id = ?3)",
        params![db.now_iso(), turn, only],
    )?)
}

/// Deja todo como estaba antes de confirmar esa respuesta.
pub fn undo(db: &Db, turn: &str) -> Result<usize> {
    db.tx(|| {
        let mut st = db.conn.prepare(
            "select id, undo from chat_changes where turn = ?1 and status = 'done' and undo is not null
              order by rowid desc",
        )?;
        let rows = st
            .query_map([turn], |r| Ok((r.get::<_, String>(0)?, json_column::<Vec<RowChange>>(r, "undo")?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if rows.is_empty() {
            return Err(Error::invalid("Eso ya no se puede deshacer"));
        }
        for (id, changes) in &rows {
            record::revert(db, changes)?;
            db.conn.execute(
                "update chat_changes set status = 'undone', undo = null, decided_at = ?1 where id = ?2",
                [&db.now_iso(), id],
            )?;
        }
        Ok(rows.len())
    })
}

/// Cómo dejar todo como estaba después de algo que se hizo en una pantalla.
#[derive(Debug, Clone)]
pub struct Undo(Vec<RowChange>);

/// Hace `f` anotando lo que cambia, o nada si falla.
pub fn undoable<T>(db: &Db, f: impl FnOnce() -> Result<T>) -> Result<(T, Undo)> {
    db.tx(|| {
        let recorder = Recorder::start(db)?;
        let value = f()?;
        let undo = Undo(recorder.take()?);
        recorder.finish()?;
        Ok((value, undo))
    })
}

impl Undo {
    pub fn apply(&self, db: &Db) -> Result<()> {
        record::revert(db, &self.0)
    }
}

/// Al abrir la app: lo que quedó sin confirmar en otra sesión ya no vale, y lo
/// antiguo no se guarda para siempre.
pub fn tidy(db: &Db) -> Result<()> {
    db.tx(|| {
        db.conn.execute(
            "update chat_changes set status = 'canceled', decided_at = ?1 where status = 'pending'",
            [db.now_iso()],
        )?;
        let limit = crate::dates::to_iso(db.now() - chrono::Duration::days(KEEP_DAYS));
        db.conn.execute("delete from chat_changes where created_at < ?1", [limit])?;
        Ok(())
    })
}

/// Las últimas respuestas que cambiaron algo, de la más nueva a la más antigua.
pub fn recent(db: &Db, limit: usize) -> Result<Vec<String>> {
    let mut st = db.conn.prepare_cached(
        "select turn from chat_changes where status in ('done', 'undone')
          group by turn order by max(decided_at) desc, max(rowid) desc limit ?1",
    )?;
    let turns = st.query_map([limit as i64], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    Ok(turns)
}

#[cfg(test)]
mod tests;
