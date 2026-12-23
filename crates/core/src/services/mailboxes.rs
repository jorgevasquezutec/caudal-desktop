//! Buzones conectados y hasta dónde se leyó cada uno. El permiso para leerlos
//! no está aquí: vive en el llavero del sistema (`caudal-net`).

use crate::dates::to_iso;
use crate::db::new_id;
use crate::error::{Error, Result};
use crate::models::{instant_column, json_column};
use crate::Db;
use chrono::{DateTime, Utc};
use rusqlite::{params, OptionalExtension, Row};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Mailbox {
    pub id: String,
    /// "gmail" u "outlook".
    pub provider: String,
    pub email: String,
    pub last_sync_at: Option<DateTime<Utc>>,
    /// Lo recibido antes de este momento ya se leyó.
    pub synced_through: Option<DateTime<Utc>>,
    /// El permiso caducó: no se reintenta hasta que la persona vuelva a conectar.
    pub needs_reconnect: bool,
    pub last_error: Option<String>,
    /// De quiénes ya se leyó todo el historial. `None` = de antes de que se anotara.
    pub senders: Option<Vec<String>>,
}

impl Mailbox {
    /// ¿Falta traer los correos antiguos de este remitente?
    pub fn needs_history(&self, sender: &str) -> bool {
        self.senders.as_ref().is_some_and(|known| !known.iter().any(|s| s == sender))
    }
    /// Identifica un correo aunque el buzón se desconecte y se vuelva a conectar.
    pub fn external_id(&self, message: &str) -> String {
        format!("{}{message}", self.prefix())
    }
    pub fn prefix(&self) -> String {
        format!("{}:{}:", self.provider, self.email)
    }
}

fn optional_instant(r: &Row<'_>, column: &str) -> rusqlite::Result<Option<DateTime<Utc>>> {
    match r.get_ref(column)? {
        rusqlite::types::ValueRef::Null => Ok(None),
        _ => instant_column(r, column).map(Some),
    }
}

fn from_row(r: &Row<'_>) -> rusqlite::Result<Mailbox> {
    Ok(Mailbox {
        id: r.get("id")?,
        provider: r.get("provider")?,
        email: r.get("email")?,
        last_sync_at: optional_instant(r, "last_sync_at")?,
        synced_through: optional_instant(r, "synced_through")?,
        needs_reconnect: r.get::<_, Option<String>>("needs_reauth_at")?.is_some(),
        last_error: r.get("last_sync_error")?,
        senders: r.get::<_, Option<String>>("senders")?.map(|_| json_column(r, "senders")).transpose()?,
    })
}

pub fn list(db: &Db) -> Result<Vec<Mailbox>> {
    let mut st = db.conn.prepare("select * from mailboxes order by created_at, rowid")?;
    let rows = st.query_map([], from_row)?.collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

pub fn get(db: &Db, id: &str) -> Result<Mailbox> {
    db.conn
        .query_row("select * from mailboxes where id = ?1", [id], from_row)
        .optional()?
        .ok_or_else(|| Error::not_found("Ese buzón ya no está conectado"))
}

/// Agrega el buzón o, si ya estaba, lo da por reconectado sin perder el avance.
pub fn connect(db: &Db, provider: &str, email: &str) -> Result<Mailbox> {
    let email = email.trim().to_lowercase();
    let id: String = db.conn.query_row(
        "insert into mailboxes (id, provider, email, created_at) values (?1, ?2, ?3, ?4)
         on conflict (provider, email) do update set needs_reauth_at = null, last_sync_error = null
         returning id",
        params![new_id(), provider, email, db.now_iso()],
        |r| r.get(0),
    )?;
    get(db, &id)
}

/// Lo ya importado se conserva.
pub fn disconnect(db: &Db, id: &str) -> Result<()> {
    db.conn.execute("delete from mailboxes where id = ?1", [id])?;
    Ok(())
}

/// Se leyó todo lo de `senders` hasta `through`.
pub fn synced(db: &Db, id: &str, through: DateTime<Utc>, senders: &[String]) -> Result<()> {
    db.conn.execute(
        "update mailboxes set last_sync_at = ?1, synced_through = ?2, last_sync_error = null, needs_reauth_at = null, senders = ?3
          where id = ?4",
        params![db.now_iso(), to_iso(through), serde_json::to_string(senders)?, id],
    )?;
    Ok(())
}

/// Se buscó, pero quedó correo sin mirar: no avanza hasta dónde se leyó.
pub fn looked(db: &Db, id: &str) -> Result<()> {
    db.conn.execute(
        "update mailboxes set last_sync_at = ?1, last_sync_error = null, needs_reauth_at = null where id = ?2",
        [&db.now_iso(), id],
    )?;
    Ok(())
}

pub fn failed(db: &Db, id: &str, error: &str, needs_reconnect: bool) -> Result<()> {
    db.conn.execute(
        "update mailboxes set last_sync_error = ?1, needs_reauth_at = case when ?2 then ?3 end where id = ?4",
        params![error, needs_reconnect, db.now_iso(), id],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconectar_conserva_el_avance() {
        let db = Db::in_memory().unwrap();
        let m = connect(&db, "gmail", " Ana@Correo.example ").unwrap();
        assert_eq!((m.email.as_str(), m.synced_through), ("ana@correo.example", None));
        assert!(!m.needs_history("banco.example"), "todavía no se sabe: lo lee la primera búsqueda");
        let through = DateTime::from_timestamp(1_760_000_000, 0).unwrap();
        synced(&db, &m.id, through, &["banco.example".into()]).unwrap();
        failed(&db, &m.id, "permiso vencido", true).unwrap();
        assert!(get(&db, &m.id).unwrap().needs_reconnect);
        let again = connect(&db, "gmail", "ana@correo.example").unwrap();
        assert_eq!((again.id.clone(), again.synced_through, again.needs_reconnect), (m.id.clone(), Some(through), false));
        assert_eq!(again.external_id("7"), "gmail:ana@correo.example:7");
        assert!(!again.needs_history("banco.example") && again.needs_history("nuevo.example"));
        // Una búsqueda incompleta no mueve hasta dónde se leyó.
        looked(&db, &m.id).unwrap();
        assert_eq!(get(&db, &m.id).unwrap().synced_through, Some(through));
        disconnect(&db, &again.id).unwrap();
        assert!(list(&db).unwrap().is_empty() && get(&db, &again.id).is_err());
    }
}
