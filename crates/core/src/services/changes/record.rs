//! Anota las filas que cambia una operación, para poder deshacerla después.
//!
//! Mientras dura, unos disparadores temporales copian cada fila antes y después.
//! Así sirve para cualquier operación, también las que arrastran otras tablas,
//! sin escribir a mano lo contrario de cada una.

use crate::error::{Error, Result};
use crate::Db;
use rusqlite::types::Value as Sql;
use rusqlite::{params_from_iter, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

type Row = Map<String, Value>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RowChange {
    table: String,
    /// `None` = la fila no existía.
    before: Option<Row>,
    /// `None` = la fila se borró.
    after: Option<Row>,
}

/// Las tablas que se anotan. La propia lista de cambios no se deshace.
fn tables(db: &Db) -> Result<Vec<String>> {
    let mut st = db.conn.prepare(
        "select name from main.sqlite_schema
          where type = 'table' and name not like 'sqlite_%' and name <> 'chat_changes' order by name",
    )?;
    let names = st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    Ok(names)
}

fn columns(db: &Db, table: &str) -> Result<Vec<String>> {
    let mut st = db.conn.prepare_cached("select name from pragma_table_info(?1, 'main')")?;
    let names = st.query_map([table], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    Ok(names)
}

/// Anota hasta que se cierra. Usarlo dentro de una transacción: si algo falla,
/// al revertirla también desaparecen los disparadores.
pub struct Recorder<'a> {
    db: &'a Db,
    tables: Vec<String>,
}

const EVENTS: [&str; 3] = ["insert", "update", "delete"];

impl<'a> Recorder<'a> {
    pub fn start(db: &'a Db) -> Result<Self> {
        let tables = tables(db)?;
        // Sin esto, "insert or replace" borra la fila vieja sin avisar.
        let mut sql = String::from(
            "pragma recursive_triggers = on;
             create temp table row_changes (n integer primary key, tbl text, before text, after text);",
        );
        for table in &tables {
            let row = |which: &str| {
                let pairs: Vec<_> = columns(db, table)?.iter().map(|c| format!("'{c}', {which}.\"{c}\"")).collect();
                Ok::<_, Error>(format!("json_object({})", pairs.join(", ")))
            };
            for event in EVENTS {
                let before = if event == "insert" { "null".into() } else { row("old")? };
                let after = if event == "delete" { "null".into() } else { row("new")? };
                sql += &format!(
                    "create temp trigger record_{event}_{table} after {event} on main.\"{table}\" begin
                       insert into row_changes (tbl, before, after) values ('{table}', {before}, {after});
                     end;"
                );
            }
        }
        db.conn.execute_batch(&sql)?;
        Ok(Self { db, tables })
    }

    /// Lo anotado desde la última vez.
    pub fn take(&self) -> Result<Vec<RowChange>> {
        let mut st = self.db.conn.prepare("select tbl, before, after from row_changes order by n")?;
        let rows = st
            .query_map([], |r| Ok((r.get(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<String>>(2)?)))?
            .collect::<rusqlite::Result<Vec<(String, _, _)>>>()?;
        self.db.conn.execute("delete from row_changes", [])?;
        let parse = |s: Option<String>| s.map(|s| serde_json::from_str(&s)).transpose();
        rows.into_iter()
            .map(|(table, before, after)| Ok(RowChange { table, before: parse(before)?, after: parse(after)? }))
            .filter(|c: &Result<RowChange>| !c.as_ref().is_ok_and(|c| c.before == c.after))
            .collect()
    }

    pub fn finish(self) -> Result<()> {
        let mut sql = String::new();
        for table in &self.tables {
            for event in EVENTS {
                sql += &format!("drop trigger temp.record_{event}_{table};");
            }
        }
        Ok(self.db.conn.execute_batch(&(sql + "drop table temp.row_changes; pragma recursive_triggers = off;"))?)
    }
}

fn bind(v: &Value) -> Sql {
    match v {
        Value::Null => Sql::Null,
        Value::Bool(b) => Sql::Integer(i64::from(*b)),
        Value::Number(n) => n.as_i64().map_or_else(|| Sql::Real(n.as_f64().unwrap_or_default()), Sql::Integer),
        Value::String(s) => Sql::Text(s.clone()),
        other => Sql::Text(other.to_string()),
    }
}

/// Lo que se guardó son datos, no órdenes: solo se aceptan tablas y columnas
/// que existan en esta base.
fn check(db: &Db, c: &RowChange) -> Result<()> {
    let known = columns(db, &c.table)?;
    let ok = [&c.before, &c.after].into_iter().flatten().all(|row| {
        !row.is_empty() && row.keys().all(|k| known.contains(k))
    });
    if !ok || !tables(db)?.contains(&c.table) {
        return Err(Error::invalid("Ese cambio es de otra versión de Caudal y ya no se puede deshacer"));
    }
    Ok(())
}

/// Deja las filas como estaban, de la última a la primera. Si alguna ya no está
/// como la dejó el cambio, no toca nada: alguien la corrigió después.
pub fn revert(db: &Db, changes: &[RowChange]) -> Result<()> {
    db.tx(|| {
        db.conn.pragma_update(None, "defer_foreign_keys", true)?;
        for c in changes.iter().rev() {
            check(db, c)?;
            let table = &c.table;
            let names = |row: &Row, sep: &str, op: &str| {
                row.keys().map(|k| format!("\"{k}\"{op}")).collect::<Vec<_>>().join(sep)
            };
            let values = |row: &Row| row.values().map(bind).collect::<Vec<_>>();
            let (sql, params) = match (&c.before, &c.after) {
                (Some(before), None) => {
                    let marks = vec!["?"; before.len()].join(", ");
                    (format!("insert into main.\"{table}\" ({}) values ({marks})", names(before, ", ", "")), values(before))
                }
                (None, Some(after)) => {
                    (format!("delete from main.\"{table}\" where {}", names(after, " and ", " is ?")), values(after))
                }
                (Some(before), Some(after)) => (
                    format!(
                        "update main.\"{table}\" set {} where {}",
                        names(before, ", ", " = ?"),
                        names(after, " and ", " is ?")
                    ),
                    [values(before), values(after)].concat(),
                ),
                (None, None) => continue,
            };
            if db.conn.execute(&sql, params_from_iter(params))? != 1 {
                return Err(Error::invalid(
                    "No se puede deshacer: algo de esto cambió después. Corrígelo en su pantalla.",
                ));
            }
        }
        // Las relaciones se comprueban aquí, no al cerrar una transacción que quizá sea de otro.
        let broken: Option<String> =
            db.conn.query_row("select \"table\" from pragma_foreign_key_check limit 1", [], |r| r.get(0)).optional()?;
        if broken.is_some() {
            return Err(Error::invalid("No se puede deshacer: otra cosa que dependía de esto ya no existe."));
        }
        Ok(())
    })
}
