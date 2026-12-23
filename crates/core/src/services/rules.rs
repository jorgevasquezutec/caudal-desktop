//! Reglas de categorización: "si dice X, es Y (y lleva estas etiquetas)".
//!
//! Para la categoría gana la regla más antigua que coincida; las etiquetas de
//! todas las que coincidan se acumulan.

use crate::db::new_id;
use crate::error::{Error, Result};
use crate::models::{json_column, Movement, MovementKind};
use crate::services::{categories, movements, tags};
use crate::text::{fold, join_present};
use crate::Db;
use regex::Regex;
use rusqlite::{params, OptionalExtension, Row};
use serde::Serialize;
use std::collections::HashMap;
use std::sync::LazyLock;

const MIN_KEYWORD: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Rule {
    pub id: String,
    pub keyword: String,
    /// `None` = solo pone etiquetas.
    pub category_id: Option<String>,
    pub tag_ids: Vec<String>,
}

fn from_row(r: &Row<'_>) -> rusqlite::Result<Rule> {
    Ok(Rule {
        id: r.get("id")?,
        keyword: r.get("keyword")?,
        category_id: r.get("category_id")?,
        tag_ids: json_column(r, "tag_ids")?,
    })
}

/// En orden de creación, que es también el de prioridad.
pub fn list(db: &Db) -> Result<Vec<Rule>> {
    let mut st = db.conn.prepare_cached("select * from rules order by created_at, rowid")?;
    let rows = st.query_map([], from_row)?.collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

pub fn get(db: &Db, id: &str) -> Result<Rule> {
    db.conn
        .query_row("select * from rules where id = ?1", [id], from_row)
        .optional()?
        .ok_or_else(|| Error::not_found("La regla ya no existe"))
}

/// El texto donde se busca la palabra clave: contraparte y nota.
pub fn searchable(m: &Movement) -> Option<String> {
    join_present(&[m.counterparty.as_deref(), m.note.as_deref()])
}

/// De qué tipo es cada categoría.
type Kinds = HashMap<String, MovementKind>;

fn kinds(db: &Db) -> Result<Kinds> {
    Ok(categories::list(db)?.into_iter().map(|c| (c.id, c.kind)).collect())
}

/// La regla de gastos «Yape» no puede categorizar un ingreso, ni taparle el paso a
/// la regla de ingresos que dice lo mismo.
fn match_category(rules: &[Rule], kinds: &Kinds, kind: MovementKind, text: Option<&str>) -> Option<String> {
    let text = fold(text?);
    let fits = |r: &&Rule| r.category_id.as_ref().is_some_and(|id| kinds.get(id) == Some(&kind));
    rules.iter().filter(fits).find(|r| text.contains(&fold(&r.keyword)))?.category_id.clone()
}

pub fn match_tags(rules: &[Rule], text: Option<&str>) -> Vec<String> {
    let Some(text) = text.map(fold) else { return vec![] };
    let mut out: Vec<String> = vec![];
    for r in rules.iter().filter(|r| !r.tag_ids.is_empty() && text.contains(&fold(&r.keyword))) {
        for id in &r.tag_ids {
            if !out.contains(id) {
                out.push(id.clone());
            }
        }
    }
    out
}

static SUNAT_PAYMENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\bpago\s+de\s+(?:impuestos\s+)?sunat\b").expect("regex"));

/// Categoría que le toca a un texto según las reglas. Un pago a SUNAT cae en la
/// categoría "Impuestos" del usuario si la tiene (nunca se crea sola).
pub fn categorize(db: &Db, kind: MovementKind, text: Option<&str>) -> Result<Option<String>> {
    if let Some(id) = match_category(&list(db)?, &kinds(db)?, kind, text) {
        return Ok(Some(id));
    }
    if kind != MovementKind::Expense || !text.is_some_and(|t| SUNAT_PAYMENT.is_match(t)) {
        return Ok(None);
    }
    Ok(db
        .conn
        .query_row(
            "select id from categories where kind = 'expense' and fold(name) like 'impuesto%'
              order by is_default, created_at limit 1",
            [],
            |r| r.get(0),
        )
        .optional()?)
}

/// Pone a un movimiento las etiquetas de todas las reglas que coincidan.
pub fn auto_tag(db: &Db, movement_id: &str, text: Option<&str>) -> Result<()> {
    tags::attach(db, movement_id, &match_tags(&list(db)?, text))?;
    Ok(())
}

fn validate(db: &Db, keyword: &str, category_id: Option<&str>, tag_ids: &[String]) -> Result<String> {
    let keyword = keyword.trim();
    // Con 1 o 2 letras coincidiría con casi cualquier movimiento.
    if keyword.chars().count() < MIN_KEYWORD {
        return Err(Error::invalid(format!("La palabra clave debe tener al menos {MIN_KEYWORD} caracteres")));
    }
    if category_id.is_none() && tag_ids.is_empty() {
        return Err(Error::invalid("La regla necesita una categoría o al menos una etiqueta"));
    }
    if let Some(id) = category_id {
        categories::get(db, id)?;
    }
    tags::require_all(db, tag_ids)?;
    Ok(keyword.to_owned())
}

pub fn create(db: &Db, keyword: &str, category_id: Option<&str>, tag_ids: &[String]) -> Result<Rule> {
    let keyword = validate(db, keyword, category_id, tag_ids)?;
    let id = new_id();
    db.conn.execute(
        "insert into rules (id, keyword, category_id, tag_ids, created_at) values (?1, ?2, ?3, ?4, ?5)",
        params![id, keyword, category_id, serde_json::to_string(tag_ids)?, db.now_iso()],
    )?;
    get(db, &id)
}

pub fn update(db: &Db, id: &str, keyword: &str, category_id: Option<&str>, tag_ids: &[String]) -> Result<Rule> {
    get(db, id)?;
    let keyword = validate(db, keyword, category_id, tag_ids)?;
    db.conn.execute(
        "update rules set keyword = ?1, category_id = ?2, tag_ids = ?3 where id = ?4",
        params![keyword, category_id, serde_json::to_string(tag_ids)?, id],
    )?;
    get(db, id)
}

pub fn delete(db: &Db, id: &str) -> Result<()> {
    if db.conn.execute("delete from rules where id = ?1", [id])? == 0 {
        return Err(Error::not_found("La regla ya no existe"));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Preview {
    pub total: usize,
    pub uncategorized: usize,
    pub examples: Vec<String>,
}

/// Qué atraparía una palabra clave antes de crear la regla.
pub fn preview(db: &Db, keyword: &str) -> Result<Preview> {
    let mut out = Preview { total: 0, uncategorized: 0, examples: vec![] };
    let keyword = keyword.trim();
    if keyword.chars().count() < MIN_KEYWORD {
        return Ok(out);
    }
    // Busca la base: corre con cada letra y puede haber decenas de miles.
    let found = movements::Filter { query: Some(keyword.to_owned()), ..Default::default() };
    out.total = movements::count(db, &found)?;
    out.uncategorized = movements::count(db, &movements::Filter { category: Some(movements::Pick::None), ..found.clone() })?;
    for m in movements::list(db, &movements::Filter { limit: Some(3), ..found })? {
        out.examples.push([m.counterparty, m.note].into_iter().flatten().collect::<Vec<_>>().join(" · "));
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct Applied {
    pub categorized: usize,
    pub tagged: usize,
}

/// Pasa las reglas (todas, o una sola) por lo que ya está guardado. Nunca
/// cambia una categoría que ya estaba puesta; las etiquetas solo se añaden.
pub fn apply(db: &Db, only: Option<&str>) -> Result<Applied> {
    let rules = match only {
        Some(id) => vec![get(db, id)?],
        None => list(db)?,
    };
    let kinds = kinds(db)?;
    db.tx(|| {
        let mut applied = Applied::default();
        for m in movements::list(db, &movements::Filter::default())? {
            let text = searchable(&m);
            if m.category_id.is_none() {
                if let Some(id) = match_category(&rules, &kinds, m.kind, text.as_deref()) {
                    db.conn.execute("update movements set category_id = ?1 where id = ?2", [&id, &m.id])?;
                    applied.categorized += 1;
                }
            }
            applied.tagged += tags::attach(db, &m.id, &match_tags(&rules, text.as_deref()))?;
        }
        Ok(applied)
    })
}

static TRANSFER_PREFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(?:plin|yape)[\s\-:]+").expect("regex"));
static MASKED_NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*[*#]+\s*[0-9]+\s*$").expect("regex"));
static TRAILING_PLACE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\s+(?:lima|lim|pe|per[uú])$").expect("regex"));

/// La parte estable del nombre del comercio, sin tarjetas ni ciudades al final.
pub fn keyword_from_counterparty(counterparty: Option<&str>) -> Option<String> {
    let original = counterparty?;
    let mut keyword = TRANSFER_PREFIX.replace(original.trim(), "").into_owned();
    for _ in 0..4 {
        let next = MASKED_NUMBER.replace(&keyword, "");
        let next = TRAILING_PLACE.replace(&next, "").trim().to_owned();
        if next == keyword {
            break;
        }
        keyword = next;
    }
    // "YAPE" a secas atraparía todas las transferencias.
    let bare = matches!(fold(&keyword).as_str(), "yape" | "plin");
    (keyword.chars().count() >= MIN_KEYWORD && !bare).then_some(keyword)
}

/// Regla que se ofrece tras recategorizar un movimiento.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Suggestion {
    pub keyword: String,
    /// Otros movimientos sin categoría que cambiarían.
    pub would_change: Vec<String>,
}

/// `None` cuando no hay un comercio estable o ya existe una regla que lo cubre.
pub fn suggest(db: &Db, movement_id: &str, category_id: &str) -> Result<Option<Suggestion>> {
    let m = movements::get(db, movement_id)?;
    categories::require_kind(db, category_id, m.kind)?;
    let (rules, kinds) = (list(db)?, kinds(db)?);
    if match_category(&rules, &kinds, m.kind, searchable(&m).as_deref()).is_some() {
        return Ok(None);
    }
    let Some(keyword) = keyword_from_counterparty(m.counterparty.as_deref()) else { return Ok(None) };
    let needle = fold(&keyword);
    let filter = movements::Filter {
        kind: Some(m.kind),
        category: Some(movements::Pick::None),
        ..Default::default()
    };
    let would_change = movements::list(db, &filter)?
        .into_iter()
        .filter(|o| o.id != m.id)
        .filter(|o| {
            let text = searchable(o);
            text.as_deref().is_some_and(|t| fold(t).contains(&needle))
                && match_category(&rules, &kinds, o.kind, text.as_deref()).is_none()
        })
        .map(|o| o.id)
        .collect();
    Ok(Some(Suggestion { keyword, would_change }))
}

/// "Siempre categorizar X como Y": crea la regla y la aplica a los que estaban
/// sin categoría. Devuelve la regla y los movimientos cambiados, para deshacer.
pub fn from_movement(db: &Db, movement_id: &str, category_id: &str, tag_ids: &[String]) -> Result<(Rule, Vec<String>)> {
    db.tx(|| {
        let s = suggest(db, movement_id, category_id)?
            .ok_or_else(|| Error::invalid("No hay una regla que proponer para este movimiento"))?;
        let rule = create(db, &s.keyword, Some(category_id), tag_ids)?;
        for id in &s.would_change {
            db.conn.execute("update movements set category_id = ?1 where id = ?2", [category_id, id])?;
            tags::attach(db, id, tag_ids)?;
        }
        Ok((rule, s.would_change))
    })
}

/// Deshace `from_movement`. Lo que el usuario recategorizó después se respeta.
pub fn undo(db: &Db, rule_id: &str, movement_ids: &[String]) -> Result<usize> {
    db.tx(|| {
        let rule = get(db, rule_id)?;
        delete(db, rule_id)?;
        movement_ids.iter().try_fold(0, |n, id| {
            Ok(n + db.conn.execute(
                "update movements set category_id = null where id = ?1 and category_id = ?2",
                params![id, rule.category_id],
            )?)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::money::Cents;
    use crate::services::movements::{create as add, NewMovement};

    fn category(db: &Db, name: &str) -> String {
        categories::list(db).unwrap().into_iter().find(|c| c.name == name).unwrap().id
    }
    fn expense(db: &Db, who: &str) -> Movement {
        add(db, NewMovement { counterparty: Some(who.into()), ..NewMovement::expense(Cents(1_000)) }).unwrap()
    }

    #[test]
    fn gana_la_regla_mas_antigua_y_no_importan_tildes_ni_mayusculas() {
        let db = Db::in_memory().unwrap();
        let (food, fun) = (category(&db, "Comida"), category(&db, "Entretenimiento"));
        create(&db, "café", Some(&food), &[]).unwrap();
        create(&db, "CAFE TEATRO", Some(&fun), &[]).unwrap();
        assert_eq!(expense(&db, "Cafe Teatro Lima").category_id, Some(food));
    }

    #[test]
    fn una_regla_solo_de_etiquetas_no_tapa_a_otra_con_categoria() {
        let db = Db::in_memory().unwrap();
        let tag = tags::create(&db, "viaje").unwrap();
        create(&db, "uber", None, std::slice::from_ref(&tag.id)).unwrap();
        let transport = category(&db, "Transporte");
        create(&db, "uber", Some(&transport), &[]).unwrap();
        let m = expense(&db, "UBER *TRIP");
        assert_eq!(m.category_id, Some(transport));
        assert_eq!(m.tags, vec![tag]);
    }

    #[test]
    fn no_categoriza_un_ingreso_con_una_regla_de_gastos() {
        let db = Db::in_memory().unwrap();
        create(&db, "acme", Some(&category(&db, "Comida")), &[]).unwrap();
        let m = add(&db, NewMovement { counterparty: Some("ACME".into()), ..NewMovement::income(Cents(100)) }).unwrap();
        assert_eq!(m.category_id, None);
        assert_eq!(apply(&db, None).unwrap().categorized, 0);
    }

    #[test]
    fn una_regla_de_gastos_no_tapa_a_la_de_ingresos_con_la_misma_palabra() {
        let db = Db::in_memory().unwrap();
        let (food, fees) = (category(&db, "Comida"), categories::create(&db, "Clases", MovementKind::Income).unwrap().id);
        create(&db, "norte", Some(&food), &[]).unwrap();
        create(&db, "norte", Some(&fees), &[]).unwrap();
        let earned = NewMovement { counterparty: Some("Taller Norte".into()), ..NewMovement::income(Cents(1_000)) };
        let earned = add(&db, earned).unwrap();
        assert_eq!((expense(&db, "Taller Norte").category_id, earned.category_id), (Some(food), Some(fees.clone())));
        db.conn.execute("update movements set category_id = null", []).unwrap();
        assert_eq!(apply(&db, None).unwrap().categorized, 2);
        assert_eq!(movements::get(&db, &earned.id).unwrap().category_id, Some(fees));
    }

    #[test]
    fn extrae_la_palabra_clave_estable() {
        for (input, expected) in [
            ("PLIN-ANA TORRES", Some("ANA TORRES")),
            ("Tambo ****1234 Lima Pe", Some("Tambo")),
            ("Metro Lima Pe", Some("Metro")),
            ("Pago Tarjeta ****1234", Some("Pago Tarjeta")),
            ("YAPE", None),
            ("ab", None),
        ] {
            assert_eq!(keyword_from_counterparty(Some(input)).as_deref(), expected, "{input}");
        }
        assert_eq!(keyword_from_counterparty(None), None);
    }

    #[test]
    fn crea_desde_un_movimiento_y_se_puede_deshacer() {
        let db = Db::in_memory().unwrap();
        let food = category(&db, "Comida");
        let (a, b, _other) = (expense(&db, "Tambo Lima"), expense(&db, "TAMBO 22"), expense(&db, "Metro"));
        let s = suggest(&db, &a.id, &food).unwrap().unwrap();
        assert_eq!((s.keyword.as_str(), &s.would_change), ("Tambo", &vec![b.id.clone()]));
        let (rule, changed) = from_movement(&db, &a.id, &food, &[]).unwrap();
        assert_eq!(movements::get(&db, &b.id).unwrap().category_id.as_deref(), Some(food.as_str()));
        assert_eq!(undo(&db, &rule.id, &changed).unwrap(), 1);
        assert_eq!(movements::get(&db, &b.id).unwrap().category_id, None);
        assert!(list(&db).unwrap().is_empty());
    }

    #[test]
    fn no_sugiere_si_ya_hay_una_regla_que_lo_cubre() {
        let db = Db::in_memory().unwrap();
        let food = category(&db, "Comida");
        create(&db, "tambo", Some(&food), &[]).unwrap();
        let m = expense(&db, "Tambo");
        assert_eq!(suggest(&db, &m.id, &food).unwrap(), None);
    }

    #[test]
    fn aplicar_respeta_lo_ya_categorizado() {
        let db = Db::in_memory().unwrap();
        let (food, health) = (category(&db, "Comida"), category(&db, "Salud"));
        let m = add(&db, NewMovement {
            counterparty: Some("Tambo".into()),
            category_id: Some(health.clone()),
            ..NewMovement::expense(Cents(100))
        })
        .unwrap();
        expense(&db, "Tambo 2");
        create(&db, "tambo", Some(&food), &[]).unwrap();
        assert_eq!(apply(&db, None).unwrap(), Applied { categorized: 1, tagged: 0 });
        assert_eq!(movements::get(&db, &m.id).unwrap().category_id, Some(health));
    }

    #[test]
    fn previsualiza_y_valida() {
        let db = Db::in_memory().unwrap();
        expense(&db, "Tambo");
        let p = preview(&db, "tam").unwrap();
        assert_eq!((p.total, p.uncategorized, p.examples), (1, 1, vec!["Tambo".to_owned()]));
        assert_eq!(preview(&db, "ta").unwrap().total, 0);
        assert!(create(&db, "ta", Some(&category(&db, "Comida")), &[]).is_err());
        assert!(create(&db, "tambo", None, &[]).is_err());
    }

    #[test]
    fn un_pago_a_sunat_cae_en_impuestos_si_existe() {
        let db = Db::in_memory().unwrap();
        assert_eq!(expense(&db, "Pago de Impuestos SUNAT").category_id, None);
        let taxes = categories::create(&db, "Impuestos", MovementKind::Expense).unwrap();
        assert_eq!(expense(&db, "Pago de SUNAT").category_id, Some(taxes.id));
    }

    #[test]
    fn borrar_una_etiqueta_limpia_las_reglas() {
        let db = Db::in_memory().unwrap();
        let (a, b) = (tags::create(&db, "a1").unwrap(), tags::create(&db, "b1").unwrap());
        create(&db, "solo a", None, std::slice::from_ref(&a.id)).unwrap();
        let both = create(&db, "ambas", None, &[a.id.clone(), b.id.clone()]).unwrap();
        tags::delete(&db, &a.id).unwrap();
        let left = list(&db).unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!((&left[0].id, &left[0].tag_ids), (&both.id, &vec![b.id]));
    }
}
