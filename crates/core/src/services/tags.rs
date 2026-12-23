//! Etiquetas.

use crate::db::new_id;
use crate::error::{Error, Result};
use crate::models::Tag;
use crate::Db;
use rusqlite::{params, OptionalExtension};
use serde::Serialize;
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TagUsage {
    #[serde(flatten)]
    pub tag: Tag,
    pub usage_count: i64,
}

pub fn list(db: &Db) -> Result<Vec<TagUsage>> {
    let mut st = db.conn.prepare_cached(
        "select t.id, t.name, count(mt.movement_id) from tags t
           left join movement_tags mt on mt.tag_id = t.id
          group by t.id order by fold(t.name)",
    )?;
    let rows = st
        .query_map([], |r| Ok(TagUsage { tag: Tag { id: r.get(0)?, name: r.get(1)? }, usage_count: r.get(2)? }))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

fn clean_name(name: &str) -> Result<String> {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() || name.chars().count() > 40 {
        return Err(Error::invalid("La etiqueta debe tener entre 1 y 40 caracteres"));
    }
    Ok(name)
}

fn find(db: &Db, name: &str) -> Result<Option<Tag>> {
    Ok(db
        .conn
        .query_row("select id, name from tags where fold(name) = fold(?1)", [name], |r| {
            Ok(Tag { id: r.get(0)?, name: r.get(1)? })
        })
        .optional()?)
}

/// Crea la etiqueta, o devuelve la que ya existe con ese nombre.
pub fn create(db: &Db, name: &str) -> Result<Tag> {
    let name = clean_name(name)?;
    if let Some(existing) = find(db, &name)? {
        return Ok(existing);
    }
    let tag = Tag { id: new_id(), name };
    db.conn.execute(
        "insert into tags (id, name, created_at) values (?1, ?2, ?3)",
        params![tag.id, tag.name, db.now_iso()],
    )?;
    Ok(tag)
}

pub fn rename(db: &Db, id: &str, name: &str) -> Result<Tag> {
    let name = clean_name(name)?;
    if find(db, &name)?.is_some_and(|t| t.id != id) {
        return Err(Error::invalid(format!("Ya existe la etiqueta «{name}»")));
    }
    if db.conn.execute("update tags set name = ?1 where id = ?2", [name.as_str(), id])? == 0 {
        return Err(Error::not_found("La etiqueta ya no existe"));
    }
    Ok(Tag { id: id.to_owned(), name })
}

pub fn delete(db: &Db, id: &str) -> Result<()> {
    db.tx(|| {
        if db.conn.execute("delete from tags where id = ?1", [id])? == 0 {
            return Err(Error::not_found("La etiqueta ya no existe"));
        }
        // Las reglas guardan sus etiquetas en una lista: se quita de ahí, y la
        // regla que se quede sin nada que hacer se borra.
        for rule in super::rules::list(db)? {
            if !rule.tag_ids.iter().any(|t| t == id) {
                continue;
            }
            let rest: Vec<_> = rule.tag_ids.iter().filter(|t| *t != id).collect();
            if rest.is_empty() && rule.category_id.is_none() {
                db.conn.execute("delete from rules where id = ?1", [&rule.id])?;
            } else {
                db.conn.execute(
                    "update rules set tag_ids = ?1 where id = ?2",
                    params![serde_json::to_string(&rest)?, rule.id],
                )?;
            }
        }
        Ok(())
    })
}

pub fn require_all(db: &Db, ids: &[String]) -> Result<()> {
    let mut st = db.conn.prepare_cached("select exists (select 1 from tags where id = ?1)")?;
    for id in ids {
        if !st.query_row([id], |r| r.get::<_, bool>(0))? {
            return Err(Error::invalid("Una de las etiquetas ya no existe"));
        }
    }
    Ok(())
}

/// Añade etiquetas a un movimiento; las que no existan se ignoran. Devuelve cuántas añadió.
pub fn attach(db: &Db, movement_id: &str, ids: &[String]) -> Result<usize> {
    let mut st = db.conn.prepare_cached(
        "insert or ignore into movement_tags (movement_id, tag_id) select ?1, id from tags where id = ?2",
    )?;
    ids.iter().try_fold(0, |n, id| Ok(n + st.execute([movement_id, id])?))
}

pub fn detach(db: &Db, movement_id: &str, ids: &[String]) -> Result<usize> {
    let mut st = db.conn.prepare_cached("delete from movement_tags where movement_id = ?1 and tag_id = ?2")?;
    ids.iter().try_fold(0, |n, id| Ok(n + st.execute([movement_id, id])?))
}

pub fn replace(db: &Db, movement_id: &str, ids: &[String]) -> Result<()> {
    db.conn.execute("delete from movement_tags where movement_id = ?1", [movement_id])?;
    attach(db, movement_id, ids)?;
    Ok(())
}

/// Etiquetas de varios movimientos en una sola consulta.
pub fn of_movements(db: &Db, movement_ids: &[&str]) -> Result<HashMap<String, Vec<Tag>>> {
    let mut st = db.conn.prepare_cached(
        "select mt.movement_id, t.id, t.name from movement_tags mt join tags t on t.id = mt.tag_id
          where mt.movement_id in (select value from json_each(?1)) order by fold(t.name)",
    )?;
    let mut out: HashMap<String, Vec<Tag>> = HashMap::new();
    let mut rows = st.query([serde_json::to_string(movement_ids)?])?;
    while let Some(r) = rows.next()? {
        out.entry(r.get(0)?).or_default().push(Tag { id: r.get(1)?, name: r.get(2)? });
    }
    Ok(out)
}
