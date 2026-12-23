//! Categorías. Las iniciales vienen con la app, pero son del usuario: también
//! se pueden renombrar o borrar.

use crate::db::new_id;
use crate::error::{Error, Result};
use crate::models::{Category, DeductionConcept, MovementKind};
use crate::Db;
use rusqlite::{params, OptionalExtension, Row};
use serde::Serialize;

const COLUMNS: &str = "id, name, kind, is_default, deduction_concept";

fn from_row(r: &Row<'_>) -> rusqlite::Result<Category> {
    Ok(Category {
        id: r.get("id")?,
        name: r.get("name")?,
        kind: r.get("kind")?,
        is_default: r.get("is_default")?,
        deduction_concept: r.get("deduction_concept")?,
    })
}

/// Por tipo y nombre. El orden importa: el color de cada categoría es su posición.
pub fn list(db: &Db) -> Result<Vec<Category>> {
    let mut st = db.conn.prepare_cached(&format!("select {COLUMNS} from categories order by kind, fold(name), id"))?;
    let rows = st.query_map([], from_row)?.collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

pub fn get(db: &Db, id: &str) -> Result<Category> {
    db.conn
        .query_row(&format!("select {COLUMNS} from categories where id = ?1"), [id], from_row)
        .optional()?
        .ok_or_else(|| Error::not_found("La categoría ya no existe"))
}

/// Falla si la categoría no existe o es del otro tipo.
pub fn require_kind(db: &Db, id: &str, kind: MovementKind) -> Result<()> {
    if get(db, id)?.kind != kind {
        return Err(Error::invalid("La categoría no corresponde al tipo de movimiento"));
    }
    Ok(())
}

/// Cuántos movimientos usaron cada categoría en los últimos 180 días: para
/// ofrecer primero las que el usuario de verdad elige.
pub fn recent_usage(db: &Db) -> Result<std::collections::HashMap<String, i64>> {
    let since = crate::dates::to_iso(db.now() - chrono::Duration::days(180));
    let mut st = db.conn.prepare_cached(
        "select category_id, count(*) from movements where category_id is not null and occurred_at > ?1 group by 1",
    )?;
    let rows = st.query_map([since], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

fn clean_name(name: &str) -> Result<String> {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() || name.chars().count() > 60 {
        return Err(Error::invalid("El nombre debe tener entre 1 y 60 caracteres"));
    }
    Ok(name)
}

fn check_free(db: &Db, name: &str, kind: MovementKind, except: Option<&str>) -> Result<()> {
    let taken: bool = db.conn.query_row(
        "select exists (select 1 from categories where kind = ?1 and fold(name) = fold(?2) and id is not ?3)",
        params![kind, name, except],
        |r| r.get(0),
    )?;
    if taken {
        return Err(Error::invalid(format!("Ya existe la categoría «{name}»")));
    }
    Ok(())
}

pub fn create(db: &Db, name: &str, kind: MovementKind) -> Result<Category> {
    let name = clean_name(name)?;
    check_free(db, &name, kind, None)?;
    let id = new_id();
    db.conn.execute(
        "insert into categories (id, name, kind, created_at) values (?1, ?2, ?3, ?4)",
        params![id, name, kind, db.now_iso()],
    )?;
    get(db, &id)
}

/// El tipo no se puede cambiar: los movimientos y reglas ya dependen de él.
pub fn rename(db: &Db, id: &str, name: &str) -> Result<Category> {
    let current = get(db, id)?;
    let name = clean_name(name)?;
    check_free(db, &name, current.kind, Some(id))?;
    db.conn.execute("update categories set name = ?1 where id = ?2", [name.as_str(), id])?;
    get(db, id)
}

pub fn set_deduction(db: &Db, id: &str, concept: Option<DeductionConcept>) -> Result<Category> {
    if concept.is_some() && get(db, id)?.kind != MovementKind::Expense {
        return Err(Error::invalid("Solo una categoría de gasto puede ser deducible"));
    }
    db.conn.execute("update categories set deduction_concept = ?1 where id = ?2", params![concept, id])?;
    get(db, id)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Deleted {
    pub movements_unassigned: usize,
    pub recurring_unassigned: usize,
    pub rules_deleted: usize,
}

/// Borrar una categoría nunca toca los movimientos: vuelven a quedar sin categoría.
pub fn delete(db: &Db, id: &str) -> Result<Deleted> {
    db.tx(|| {
        get(db, id)?;
        let c = &db.conn;
        let deleted = Deleted {
            movements_unassigned: c.execute("update movements set category_id = null where category_id = ?1", [id])?,
            recurring_unassigned: c.execute("update recurring set category_id = null where category_id = ?1", [id])?,
            rules_deleted: {
                // Una regla que además pone etiquetas sigue sirviendo sin categoría.
                c.execute("update rules set category_id = null where category_id = ?1 and tag_ids <> '[]'", [id])?;
                c.execute("delete from rules where category_id = ?1", [id])?
            },
        };
        c.execute("delete from categories where id = ?1", [id])?;
        Ok(deleted)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_admite_dos_con_el_mismo_nombre_y_tipo() {
        let db = Db::in_memory().unwrap();
        assert!(create(&db, " comida ", MovementKind::Expense).is_err());
        assert_eq!(create(&db, "Comida", MovementKind::Income).unwrap().name, "Comida");
        assert!(create(&db, "  ", MovementKind::Income).is_err());
    }

    #[test]
    fn renombrar_a_si_misma_con_otra_mayuscula_funciona() {
        let db = Db::in_memory().unwrap();
        let c = create(&db, "Mascotas", MovementKind::Expense).unwrap();
        assert_eq!(rename(&db, &c.id, "mascotas").unwrap().name, "mascotas");
        assert!(rename(&db, &c.id, "Salud").is_err());
    }

    #[test]
    fn solo_los_gastos_son_deducibles() {
        let db = Db::in_memory().unwrap();
        let income = create(&db, "Clases", MovementKind::Income).unwrap();
        assert!(set_deduction(&db, &income.id, Some(DeductionConcept::Alquiler)).is_err());
        let expense = create(&db, "Casa", MovementKind::Expense).unwrap();
        let c = set_deduction(&db, &expense.id, Some(DeductionConcept::Alquiler)).unwrap();
        assert_eq!(c.deduction_concept, Some(DeductionConcept::Alquiler));
        assert_eq!(set_deduction(&db, &expense.id, None).unwrap().deduction_concept, None);
    }
}
