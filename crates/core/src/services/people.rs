//! Personas: a quién le envía plata el usuario y quién le envía a él.
//!
//! Los bancos escriben a la misma persona de muchas formas:
//!
//!   "Rosa Elena Montalvo Arrieta"   (constancia, completo)
//!   "ROSA MONTALVO ARRIETA"         (sin segundo nombre)
//!   "MONTALVO AR*** RO*** EL***"    (Yape y Plin, enmascarado)
//!   "PLIN-MARIO ANDRES TORR"        (estado de cuenta, cortado)
//!
//! Se agrupan de forma conservadora: unir mal pone la plata de una persona a
//! nombre de otra; no unir solo muestra dos filas, y el usuario puede juntarlas.

use crate::dates::{lima_date, Period};
use crate::db::new_id;
use crate::error::{Error, Result};
use crate::models::{text_enum, Movement, MovementKind};
use crate::money::{Cents, Currency};
use crate::services::exclusion::name_tokens;
use crate::services::movements::{self, Filter};
use crate::services::receivables::{self, Receivable};
use crate::services::reports;
use crate::text::fold;
use crate::Db;
use chrono::{Datelike, NaiveDate};
use regex::Regex;
use rusqlite::params;
use serde::Serialize;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

// Comparar nombres -------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
struct Word {
    /// De una palabra enmascarada ("AR***"), solo lo que se ve.
    text: String,
    masked: bool,
}

fn words(name: &str) -> Vec<Word> {
    name_tokens(name)
        .into_iter()
        .map(|t| match t.split_once('*') {
            Some((seen, _)) => Word { text: seen.to_owned(), masked: true },
            None => Word { text: t, masked: false },
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fit {
    /// Iguales, sin máscara y de 3 letras o más: lo que ancla la coincidencia.
    Full,
    /// Enmascarada, cortada o una inicial.
    Partial,
}

/// ¿La palabra `i` de `a` puede ser la palabra `j` de `b`?
fn fit(a: &[Word], i: usize, b: &[Word], j: usize) -> Option<Fit> {
    let (x, y) = (&a[i], &b[j]);
    if !x.masked && !y.masked && x.text == y.text {
        return Some(if x.text.len() >= 3 { Fit::Full } else { Fit::Partial });
    }
    // De una enmascarada bastan 2 letras; una visible solo puede estar cortada si
    // es la última de su nombre.
    let starts = |short: &Word, long: &Word, min: usize| short.text.len() >= min && long.text.starts_with(&short.text);
    let partial = match (x.masked, y.masked) {
        (true, true) => starts(x, y, 2) || starts(y, x, 2),
        (true, false) => starts(x, y, 2),
        (false, true) => starts(y, x, 2),
        (false, false) => (i + 1 == a.len() && starts(x, y, 3)) || (j + 1 == b.len() && starts(y, x, 3)),
    };
    partial.then_some(Fit::Partial)
}

/// Busca pareja en `big` para la palabra `i`, moviendo a las ya ubicadas si hace falta.
fn place(small: &[Word], i: usize, big: &[Word], taken: &mut [Option<usize>], tried: &mut [bool]) -> bool {
    for j in 0..big.len() {
        if tried[j] || fit(small, i, big, j).is_none() {
            continue;
        }
        tried[j] = true;
        if taken[j].is_none_or(|other| place(small, other, big, taken, tried)) {
            taken[j] = Some(i);
            return true;
        }
    }
    false
}

/// Cada palabra del nombre corto calza con una distinta del largo, y al menos
/// una calza completa. Así "Ana L Campos R" nunca es "Ana L Campos D".
fn same_words(a: &[Word], b: &[Word]) -> bool {
    if a == b {
        return !a.is_empty();
    }
    let (small, big) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    if small.len() < 2 {
        return false;
    }
    let anchors = (0..small.len()).flat_map(|i| (0..big.len()).map(move |j| (i, j)));
    anchors.filter(|&(i, j)| fit(small, i, big, j) == Some(Fit::Full)).any(|(anchor, spot)| {
        let mut taken = vec![None; big.len()];
        (0..small.len()).filter(|&i| i != anchor).all(|i| {
            let mut tried = vec![false; big.len()];
            tried[spot] = true;
            place(small, i, big, &mut taken, &mut tried)
        })
    })
}

/// ¿Los dos nombres son, con seguridad razonable, la misma persona?
pub fn same_name(a: &str, b: &str) -> bool {
    same_words(&words(a), &words(b))
}

/// Forma normalizada de un nombre: su identidad en los enlaces manuales.
pub fn name_key(name: &str) -> String {
    name_tokens(name).join(" ")
}

// Agrupar -------------------------------------------------------------------------------

/// Lo que el usuario corrigió a mano. Todo son claves de `name_key`.
#[derive(Debug, Clone, Default)]
pub struct Overrides {
    /// "No es la misma persona": esta forma nunca se une sola a otra.
    pub split: Vec<String>,
    /// "Juntar con…": estas dos formas, y lo que cada una agrupe, son una persona.
    pub merge: Vec<(String, String)>,
}

/// Otra forma en que un banco escribió el nombre.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Alias {
    pub key: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cluster {
    pub key: String,
    pub name: String,
    pub aliases: Vec<Alias>,
    /// Todos los textos originales del grupo.
    pub members: Vec<String>,
}

static BANK_PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^\s*(?:plin|yape|transferencia|transf\.?)[\s:-]+(?:(?:a|para)\s+)?").expect("regex")
});
static ACCOUNT_SUFFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:\s+[0-9]{4,})+\s*$").expect("regex"));

/// El nombre sin lo que agrega el banco.
fn label(raw: &str) -> String {
    let clean = ACCOUNT_SUFFIX.replace(&BANK_PREFIX.replace(raw, ""), "").split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.is_empty() { raw.trim().to_owned() } else { clean }
}

/// Un nombre TODO EN MAYÚSCULAS se muestra "Así"; el que ya las mezcla, igual.
fn display(raw: &str) -> String {
    let label = label(raw);
    if label.chars().any(char::is_lowercase) && label.chars().any(char::is_uppercase) {
        return label;
    }
    let mut start = true;
    let mut out = String::new();
    for c in label.chars() {
        if start { out.extend(c.to_uppercase()) } else { out.extend(c.to_lowercase()) }
        start = !c.is_alphanumeric() && c != '*';
    }
    out
}

/// Primero sin máscara, luego con más palabras y con más letras.
fn fullness(words: &[Word]) -> (bool, usize, usize) {
    let unmasked = words.iter().all(|w| !w.masked);
    (unmasked, words.len(), words.iter().map(|w| w.text.len()).sum())
}

/// Agrupa las formas de escribir cada nombre. El orden de entrada no importa.
pub fn cluster_names<'a>(names: impl IntoIterator<Item = &'a str>, overrides: &Overrides) -> Vec<Cluster> {
    struct Spelling {
        key: String,
        words: Vec<Word>,
        raws: Vec<String>,
    }
    let mut by_key: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for raw in names.into_iter().collect::<BTreeSet<_>>() {
        let key = name_key(raw);
        if !key.is_empty() {
            by_key.entry(key).or_default().push(raw.to_owned());
        }
    }
    // Los nombres más completos primero: los cortos se unen a algo estable.
    let mut all: Vec<Spelling> =
        by_key.into_iter().map(|(key, raws)| Spelling { words: words(&key), key, raws }).collect();
    all.sort_by_key(|s| Reverse(fullness(&s.words)));

    let (alone, free): (Vec<_>, Vec<_>) = all.into_iter().partition(|s| overrides.split.contains(&s.key));
    let mut groups: Vec<Vec<Spelling>> = vec![];
    for s in free {
        let mut fits =
            (0..groups.len()).filter(|&g| groups[g].iter().any(|other| same_words(&s.words, &other.words)));
        match (fits.next(), fits.next()) {
            (Some(only), None) => groups[only].push(s),
            // Nadie, o más de una persona posible: queda aparte.
            _ => groups.push(vec![s]),
        }
    }
    groups.extend(alone.into_iter().map(|s| vec![s]));

    for (a, b) in &overrides.merge {
        let find = |key: &String| groups.iter().position(|g| g.iter().any(|s| s.key == *key));
        if let (Some(a), Some(b)) = (find(a), find(b)) {
            if a != b {
                let moved = std::mem::take(&mut groups[b]);
                groups[a].extend(moved);
                groups.remove(b);
            }
        }
    }

    // De cada forma, el texto que ya mezcla mayúsculas y minúsculas se lee mejor.
    let best_raw = |s: &Spelling| -> String {
        let mixed = s.raws.iter().find(|r| label(r).chars().any(char::is_lowercase));
        mixed.unwrap_or(&s.raws[0]).clone()
    };
    groups
        .into_iter()
        .map(|mut g| {
            g.sort_by_key(|s| Reverse(fullness(&s.words)));
            Cluster {
                key: g[0].key.clone(),
                name: display(&best_raw(&g[0])),
                aliases: g[1..].iter().map(|s| Alias { key: s.key.clone(), name: label(&best_raw(s)) }).collect(),
                members: g.into_iter().flat_map(|s| s.raws).collect(),
            }
        })
        .collect()
}

// Reporte ---------------------------------------------------------------------------------

/// Los correos no dicen que el destinatario es una persona: se sabe por el asunto.
static TRANSFER_SUBJECT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"constancia de transferencia a terceros|^\s*constancia de transferencia\s*$|constancia de pago (?:en )?plin|constancia de operacion transferencia plin",
    )
    .expect("regex")
});
/// Así los marca el estado de cuenta: "PLIN-ANA TORRES".
static STATEMENT_TRANSFER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^\s*(?:plin|yape)[ :-]").expect("regex"));

/// El asunto del correo es el de una constancia de transferencia a una persona.
pub fn is_transfer_subject(subject: &str) -> bool {
    TRANSFER_SUBJECT.is_match(&fold(subject))
}

/// El estado de cuenta lo marca como Yape o Plin a una persona.
pub fn is_wallet_transfer(counterparty: &str) -> bool {
    STATEMENT_TRANSFER.is_match(counterparty)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonthTotal {
    pub period: Period,
    pub total_pen: Cents,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Person {
    pub key: String,
    pub name: String,
    pub aliases: Vec<Alias>,
    /// Palabra que encuentra sus movimientos en la lista.
    pub query: String,
    pub count: usize,
    pub totals: BTreeMap<Currency, Cents>,
    /// En soles; los dólares sin tipo de cambio no se adivinan.
    pub total_pen: Cents,
    pub first_date: NaiveDate,
    pub last_date: NaiveDate,
    /// La categoría más usada con esta persona.
    pub category_name: Option<String>,
    pub monthly: Vec<MonthTotal>,
    /// Lo que todavía debe según sus por cobrar abiertos (solo en `received`).
    pub owed: BTreeMap<Currency, Cents>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct People {
    /// Gastos que son transferencias a personas; las compras no cuentan.
    pub sent: Vec<Person>,
    /// Todos los ingresos, empresas incluidas.
    pub received: Vec<Person>,
}

/// Del 1 de enero a hoy, en Lima.
pub fn default_range(db: &Db) -> (NaiveDate, NaiveDate) {
    let today = db.today();
    (NaiveDate::from_ymd_opt(today.year(), 1, 1).unwrap_or(today), today)
}

/// Días de Lima, ambos inclusive.
pub fn report(db: &Db, from: NaiveDate, to: NaiveDate) -> Result<People> {
    if from > to {
        return Err(Error::invalid("La fecha inicial no puede ser posterior a la final"));
    }
    let load = |kind| -> Result<Vec<Movement>> {
        let filter = Filter { kind: Some(kind), ..Filter::days(from, to) };
        let mut list = movements::list(db, &filter.counted())?;
        // La descripción de un recurrente ("Gratificación") no es una persona.
        list.retain(|m| m.recurring_id.is_none());
        Ok(list)
    };
    let by_subject = transfers_by_subject(db)?;
    let mut sent = load(MovementKind::Expense)?;
    sent.retain(|m| {
        by_subject.contains(&m.id) || m.counterparty.as_deref().is_some_and(is_wallet_transfer)
    });
    let names = reports::category_names(db)?;
    let overrides = overrides(db)?;
    Ok(People {
        sent: people(&sent, &names, &overrides, &[]),
        received: people(&load(MovementKind::Income)?, &names, &overrides, &receivables::list_open(db)?),
    })
}

/// Movimientos que vinieron de una constancia de transferencia.
fn transfers_by_subject(db: &Db) -> Result<HashSet<String>> {
    let mut st = db.conn.prepare_cached(
        "select m.id, d.subject from movements m join documents d on d.id = m.document_id where d.subject is not null",
    )?;
    let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    let mut ids = HashSet::new();
    for row in rows {
        let (id, subject) = row?;
        if is_transfer_subject(&subject) {
            ids.insert(id);
        }
    }
    Ok(ids)
}

fn people(
    list: &[Movement],
    categories: &HashMap<String, String>,
    overrides: &Overrides,
    debts: &[Receivable],
) -> Vec<Person> {
    let mut by_name: HashMap<&str, Vec<&Movement>> = HashMap::new();
    for m in list {
        if let Some(who) = m.counterparty.as_deref() {
            by_name.entry(who).or_default().push(m);
        }
    }
    let mut out = vec![];
    for c in cluster_names(by_name.keys().copied(), overrides) {
        let found: Vec<&Movement> = c.members.iter().flat_map(|m| &by_name[m.as_str()]).copied().collect();
        let mut totals = BTreeMap::new();
        let mut months: BTreeMap<Period, Cents> = BTreeMap::new();
        let mut uses: BTreeMap<&str, usize> = BTreeMap::new();
        for m in &found {
            *totals.entry(m.currency).or_default() += m.amount;
            *months.entry(Period::of(m.occurred_at)).or_default() += m.amount_pen().unwrap_or_default();
            if let Some(name) = m.category_id.as_ref().and_then(|id| categories.get(id)) {
                *uses.entry(name).or_default() += 1;
            }
        }
        let days = || found.iter().map(|m| lima_date(m.occurred_at));
        let (Some(first_date), Some(last_date)) = (days().min(), days().max()) else { continue };
        let mut owed = BTreeMap::new();
        for d in debts.iter().filter(|d| c.members.iter().any(|m| same_name(m, &d.counterparty))) {
            *owed.entry(d.currency).or_default() += d.remaining;
        }
        out.push(Person {
            query: search_word(&c),
            count: found.len(),
            totals,
            total_pen: months.values().copied().sum(),
            first_date,
            last_date,
            category_name: uses.iter().max_by_key(|(name, n)| (**n, Reverse(**name))).map(|(name, _)| (*name).to_owned()),
            monthly: months.into_iter().map(|(period, total_pen)| MonthTotal { period, total_pen }).collect(),
            owed,
            key: c.key,
            name: c.name,
            aliases: c.aliases,
        });
    }
    out.sort_by(|a, b| (b.total_pen, b.count).cmp(&(a.total_pen, a.count)).then_with(|| a.name.cmp(&b.name)));
    out
}

/// La palabra del nombre que aparece en más formas de escribirlo; si empatan, la más larga.
fn search_word(c: &Cluster) -> String {
    let spellings: Vec<String> = c.members.iter().map(|m| fold(m)).collect();
    let score = |w: &str| (spellings.iter().filter(|s| s.contains(&fold(w))).count(), w.chars().count());
    let mut best: Option<&str> = None;
    for w in c.name.split_whitespace().filter(|w| w.chars().count() >= 3 && !w.contains('*')) {
        if best.is_none_or(|b| score(w) > score(b)) {
            best = Some(w);
        }
    }
    best.unwrap_or(&c.name).to_owned()
}

// Correcciones a mano -----------------------------------------------------------------------

text_enum!(LinkKind { Merge = "merge", Split = "split" });

fn overrides(db: &Db) -> Result<Overrides> {
    let mut st =
        db.conn.prepare_cached("select kind, alias_key, person_key from person_links order by created_at, rowid")?;
    let mut out = Overrides::default();
    let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    for row in rows {
        match row? {
            (LinkKind::Merge, alias, person) => out.merge.push((alias, person)),
            (LinkKind::Split, alias, _) => out.split.push(alias),
        }
    }
    Ok(out)
}

/// Lo que cambió `add_link`: el enlace nuevo y los contrarios que quitó.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkChange {
    id: String,
    replaced: Vec<(LinkKind, String, String)>,
}

/// "Juntar con…" o "No es la misma persona". Las claves son las de `Person` y
/// `Alias`. Lo que devuelve sirve para deshacerlo con `undo_link`.
pub fn add_link(db: &Db, kind: LinkKind, alias_key: &str, person_key: &str) -> Result<LinkChange> {
    let (alias, person) = (alias_key.trim(), person_key.trim());
    let valid = |k: &str| !k.is_empty() && k.chars().count() <= 200;
    if !valid(alias) || !valid(person) || alias == person {
        return Err(Error::invalid("Elige dos nombres distintos"));
    }
    db.tx(|| {
        // Cada decisión quita la contraria.
        let mut st = db.conn.prepare(
            "delete from person_links
              where (?1 = 'split' and kind = 'merge' and ?2 in (alias_key, person_key))
                 or (?1 = 'merge' and kind = 'split' and alias_key in (?2, ?3))
             returning kind, alias_key, person_key",
        )?;
        let replaced = st
            .query_map(params![kind, alias, person], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<std::result::Result<_, _>>()?;
        Ok(LinkChange { id: insert_link(db, kind, alias, person)?, replaced })
    })
}

fn insert_link(db: &Db, kind: LinkKind, alias: &str, person: &str) -> Result<String> {
    Ok(db.conn.query_row(
        "insert into person_links (id, alias_key, person_key, kind, created_at) values (?1, ?2, ?3, ?4, ?5)
         on conflict (alias_key, person_key, kind) do update set kind = excluded.kind
         returning id",
        params![new_id(), alias, person, kind, db.now_iso()],
        |r| r.get(0),
    )?)
}

/// Deja los enlaces como estaban antes de `add_link`.
pub fn undo_link(db: &Db, change: &LinkChange) -> Result<()> {
    db.tx(|| {
        if db.conn.execute("delete from person_links where id = ?1", [&change.id])? == 0 {
            return Err(Error::not_found("Ese cambio ya no existe"));
        }
        for (kind, alias, person) in &change.replaced {
            insert_link(db, *kind, alias, person)?;
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dates::{from_iso, parse_date};
    use crate::money::FxRate;
    use crate::services::categories;
    use crate::services::movements::{NewMovement, Patch};
    use crate::services::recurring;

    const ROSA: &str = "Rosa Elena Montalvo Arrieta";
    const ROSA_SHORT: &str = "ROSA MONTALVO ARRIETA";
    const ROSA_MASKED: &str = "MONTALVO AR*** RO*** EL***";

    fn cluster(names: &[&str], overrides: &Overrides) -> Vec<Cluster> {
        cluster_names(names.iter().copied(), overrides)
    }
    fn auto(names: &[&str]) -> Vec<Cluster> {
        cluster(names, &Overrides::default())
    }

    // Comparar nombres ----------------------------------------------------------------

    #[test]
    fn une_el_nombre_completo_sin_segundo_nombre_y_enmascarado() {
        assert!(same_name(ROSA, ROSA_SHORT));
        assert!(same_name(ROSA, ROSA_MASKED));
        assert!(same_name(ROSA_SHORT, ROSA));
        assert!(same_name("PLIN-ROSA MONTALVO ARRIETA", "Yape a Rosa Montalvo Arrieta"));
        assert!(same_name("Diego Martin Rojas Fuentes", "ROJAS FUE** DIE** MAR**"));
        assert!(same_name("Paredes Salas Vero nica", "PAREDES SAL** VER**"));
        assert!(same_name("Íñigo Núñez Peña", "INIGO NUNEZ PENA"));
    }

    #[test]
    fn un_nombre_cortado_solo_vale_en_su_ultima_palabra() {
        assert!(same_name("PLIN-MARIO ANDRES TORR", "Mario Andres Torres Vega"));
        assert!(!same_name("MARIO AND TORRES", "Mario Andres Torres Vega"));
    }

    #[test]
    fn una_inicial_o_un_nombre_distinto_son_otra_persona() {
        assert!(!same_name("Ana L Campos R", "Ana L Campos D"));
        assert!(!same_name("Eva M Campos D", "Ana L Campos D"));
        assert!(!same_name("Eva M Campos D", "Ana L Campos R"));
    }

    #[test]
    fn hacen_falta_dos_palabras_y_una_completa() {
        assert!(!same_name("Maria", "Maria Lopez"));
        assert!(!same_name("ANA** LUI**", "Anabel Luisa Campos"));
        assert!(!same_name("Maria Lopez", "Maria Garcia"));
        assert!(!same_name("C*** ANA** LUI**", "Anabel Luisa Campos"));
        assert!(!same_name("C*** ANABEL LUI**", "Anabel Luisa Campos"), "una sola letra visible no alcanza");
        assert!(!same_name("", ""));
    }

    #[test]
    fn un_nombre_larguisimo_no_cuelga_la_app() {
        let many = "aa ".repeat(60);
        assert!(!same_name(&format!("{many} campos xyz"), &format!("{many} campos otro mas")));
    }

    // Agrupar ---------------------------------------------------------------------------

    const NAMES: [&str; 12] = [
        ROSA,
        ROSA_SHORT,
        ROSA_MASKED,
        "PLIN-ROSA MONTALVO ARRIETA",
        "Diego Martin Rojas Fuentes",
        "ROJAS FUE** DIE** MAR**",
        "Paredes Salas Vero nica",
        "PAREDES SAL** VER**",
        "PLIN-MARIO ANDRES TORR",
        "Mario Andres Torres Vega",
        "Norteshop",
        "NORTESHOP",
    ];

    #[test]
    fn una_persona_por_grupo_con_su_nombre_mas_completo() {
        let all = auto(&NAMES);
        assert_eq!(all.len(), 5);
        let of = |raw: &str| all.iter().find(|c| c.members.iter().any(|m| m == raw)).unwrap();
        let rosa = of(ROSA_SHORT);
        assert_eq!(rosa.name, ROSA);
        assert_eq!(rosa.members.len(), 4);
        // Una sola vez cada forma, aunque también venga con "PLIN-".
        assert_eq!(rosa.aliases.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), [ROSA_SHORT, ROSA_MASKED]);
        assert_eq!(rosa.aliases[0].key, name_key(ROSA_SHORT));
        assert_eq!(of("ROJAS FUE** DIE** MAR**"), of("Diego Martin Rojas Fuentes"));
        assert_eq!(of("PAREDES SAL** VER**"), of("Paredes Salas Vero nica"));
        assert_eq!(of("PLIN-MARIO ANDRES TORR").name, "Mario Andres Torres Vega");
        assert_eq!((of("NORTESHOP").name.as_str(), of("NORTESHOP").aliases.len()), ("Norteshop", 0));
    }

    #[test]
    fn una_forma_ambigua_queda_aparte() {
        assert_eq!(auto(&["Ana L Campos R", "Ana L Campos D", "Eva M Campos D", "Ana L Campos"]).len(), 4);
    }

    #[test]
    fn el_orden_no_importa() {
        let mut reversed = NAMES;
        reversed.reverse();
        assert_eq!(auto(&NAMES), auto(&reversed));
    }

    #[test]
    fn el_nombre_se_muestra_limpio_y_con_sus_tildes() {
        let name = |raw| auto(&[raw])[0].name.clone();
        assert_eq!(name("PLIN-MARÍA NÚÑEZ PEÑA"), "María Núñez Peña");
        assert_eq!(name("Transf. a ANA TORRES 00219123"), "Ana Torres");
        assert_eq!(name(ROSA_MASKED), "Montalvo Ar*** Ro*** El***");
        assert_eq!(name("TALLERES NORTE S.A.C."), "Talleres Norte S.A.C.");
        assert_eq!(name("Transf. a Ana de la Cruz"), "Ana de la Cruz");
    }

    #[test]
    fn lo_corregido_a_mano_manda() {
        let (full, short) = ("Nadia Beatriz Huaman Mendoza", "Nadia B Huaman M");
        assert_eq!(auto(&[full, short]).len(), 2);
        let merge = |a: &str, b: &str| Overrides { merge: vec![(a.into(), b.into())], ..Default::default() };
        let merged = cluster(&[full, short], &merge(&name_key(short), &name_key(full)));
        assert_eq!((merged.len(), merged[0].name.as_str(), merged[0].members.len()), (1, full, 2));
        assert_eq!(cluster(&[full], &merge("x y", "z w")).len(), 1, "nombres que no están se ignoran");
        let split = Overrides { split: vec![name_key(ROSA_SHORT)], ..Default::default() };
        assert_eq!(cluster(&[ROSA, ROSA_SHORT], &split).len(), 2);
    }

    // Reporte -----------------------------------------------------------------------------

    fn db() -> Db {
        Db::in_memory().unwrap().with_clock(|| from_iso("2026-12-01T17:00:00Z").unwrap())
    }
    fn add(db: &Db, base: NewMovement, who: &str, at: &str) -> String {
        let new = NewMovement { counterparty: Some(who.into()), occurred_at: from_iso(at), ..base };
        movements::create(db, new).unwrap().id
    }
    fn spend(db: &Db, cents: i64, who: &str, at: &str) -> String {
        add(db, NewMovement::expense(Cents(cents)), who, at)
    }
    fn earn(db: &Db, cents: i64, who: &str, at: &str) -> String {
        add(db, NewMovement::income(Cents(cents)), who, at)
    }
    fn spend_by_email(db: &Db, cents: i64, who: &str, at: &str, subject: &str) -> String {
        let doc = new_id();
        db.conn
            .execute(
                "insert into documents (id, source, external_id, content_type, subject, received_at, status, created_at)
                 values (?1, 'email', ?1, 'text/html', ?2, '', 'done', '')",
                [&doc, subject],
            )
            .unwrap();
        add(db, NewMovement { document: Some((doc, 0)), ..NewMovement::expense(Cents(cents)) }, who, at)
    }
    fn year(db: &Db) -> People {
        report(db, parse_date("2026-01-01").unwrap(), parse_date("2026-12-31").unwrap()).unwrap()
    }
    fn names(list: &[Person]) -> Vec<&str> {
        list.iter().map(|p| p.name.as_str()).collect()
    }

    const PLIN: &str = "Constancia de pago en Plin";

    #[test]
    fn suma_las_formas_de_una_persona_y_ordena_por_total() {
        let db = db();
        let family = categories::create(&db, "Familia", MovementKind::Expense).unwrap().id;
        let a = spend_by_email(&db, 10_000, ROSA, "2026-03-10T15:00:00Z", PLIN);
        let b = spend_by_email(&db, 5_000, ROSA_SHORT, "2026-04-02T15:00:00Z", "Constancia de transferencia a terceros");
        for id in [a, b] {
            let patch = Patch { category_id: Some(Some(family.clone())), ..Default::default() };
            movements::update(&db, &id, patch).unwrap();
        }
        spend_by_email(&db, 2_500, ROSA_MASKED, "2026-04-20T15:00:00Z", PLIN);
        spend(&db, 30_000, "PLIN-MARIO ANDRES TORR", "2026-02-01T15:00:00Z");

        let sent = year(&db).sent;
        assert_eq!(names(&sent), ["Mario Andres Torr", ROSA]);
        let rosa = &sent[1];
        assert_eq!((rosa.count, rosa.total_pen), (3, Cents(17_500)));
        assert_eq!(rosa.totals, BTreeMap::from([(Currency::Pen, Cents(17_500))]));
        assert_eq!((rosa.first_date.to_string(), rosa.last_date.to_string()), ("2026-03-10".into(), "2026-04-20".into()));
        assert_eq!(rosa.category_name.as_deref(), Some("Familia"));
        assert_eq!(rosa.query, "Montalvo");
        let monthly: Vec<_> = rosa.monthly.iter().map(|m| (m.period.to_string(), m.total_pen)).collect();
        assert_eq!(monthly, [("2026-03".into(), Cents(10_000)), ("2026-04".into(), Cents(7_500))]);
    }

    #[test]
    fn enviado_son_solo_transferencias_y_recibido_es_todo_ingreso() {
        let db = db();
        spend_by_email(&db, 4_000, "Ana Torres Quispe", "2026-05-01T15:00:00Z", PLIN);
        spend_by_email(&db, 4_500, "Eva Soto Campos", "2026-05-01T15:00:00Z", "Constancia de Operación Transferencia Plin");
        spend(&db, 6_000, "PLIN-HUGO LEON PRADO", "2026-05-02T15:00:00Z");
        spend_by_email(&db, 9_000, "Tottus", "2026-05-03T15:00:00Z", "Consumo con tarjeta");
        spend(&db, 1_500, "Escrito a mano", "2026-05-04T15:00:00Z");
        earn(&db, 200_000, "Talleres Norte", "2026-05-05T15:00:00Z");
        earn(&db, 7_000, "Ana Torres Quispe", "2026-05-06T15:00:00Z");
        movements::create(&db, NewMovement::income(Cents(1_000))).unwrap();
        let r = year(&db);
        assert_eq!(names(&r.sent), ["Hugo Leon Prado", "Eva Soto Campos", "Ana Torres Quispe"]);
        assert_eq!(names(&r.received), ["Talleres Norte", "Ana Torres Quispe"]);
    }

    #[test]
    fn no_cuenta_lo_excluido_ni_lo_recurrente() {
        let db = db();
        for id in [
            spend(&db, 50_000, "PLIN-ANA TORRES QUISPE", "2026-05-01T15:00:00Z"),
            earn(&db, 50_000, "Ana Torres Quispe", "2026-05-01T15:00:00Z"),
        ] {
            movements::update(&db, &id, Patch { excluded: Some(true), ..Default::default() }).unwrap();
        }
        let bonus = recurring::Input {
            kind: MovementKind::Income,
            amount: Cents(10_000),
            currency: Currency::Pen,
            counterparty: Some("Gratificación".into()),
            note: None,
            category_id: None,
            day_of_month: 15,
            start_period: Period::parse("2026-11").unwrap(),
        };
        assert_eq!(recurring::create(&db, &bonus).unwrap().1, 1);
        assert_eq!(year(&db), People { sent: vec![], received: vec![] });
    }

    #[test]
    fn el_rango_son_dias_de_lima_inclusive() {
        let db = db();
        for (cents, at) in [
            (100, "2026-05-01T03:00:00Z"), // todavía 30 de abril en Lima
            (200, "2026-05-01T05:00:00Z"),
            (400, "2026-06-01T04:59:00Z"), // todavía 31 de mayo
            (800, "2026-06-01T05:00:00Z"),
        ] {
            spend(&db, cents, "PLIN-ANA TORRES QUISPE", at);
        }
        let (from, to) = (parse_date("2026-05-01").unwrap(), parse_date("2026-05-31").unwrap());
        let sent = report(&db, from, to).unwrap().sent;
        assert_eq!((sent[0].count, sent[0].total_pen), (2, Cents(600)));
        assert!(report(&db, to, from).is_err());
        assert_eq!(default_range(&db), (parse_date("2026-01-01").unwrap(), parse_date("2026-12-01").unwrap()));
    }

    #[test]
    fn convierte_los_dolares_con_su_tipo_de_cambio() {
        let db = db();
        let who = "PLIN-ANA TORRES QUISPE";
        spend(&db, 10_000, who, "2026-05-01T15:00:00Z");
        let usd = NewMovement { currency: Currency::Usd, ..NewMovement::expense(Cents(1_000)) };
        add(&db, NewMovement { fx_rate: Some(FxRate(35_000)), ..usd.clone() }, who, "2026-05-02T15:00:00Z");
        add(&db, usd, who, "2026-05-03T15:00:00Z");
        let sent = year(&db).sent;
        assert_eq!(sent[0].totals, BTreeMap::from([(Currency::Pen, Cents(10_000)), (Currency::Usd, Cents(2_000))]));
        assert_eq!((sent[0].total_pen, sent[0].count), (Cents(13_500), 3));
    }

    #[test]
    fn junta_a_mano_y_se_puede_deshacer() {
        let db = db();
        earn(&db, 10_000, "Nadia Beatriz Huaman Mendoza", "2026-05-05T15:00:00Z");
        earn(&db, 5_000, "Nadia B Huaman M", "2026-05-06T15:00:00Z");
        let before = year(&db).received;
        assert_eq!(before.len(), 2);
        let link = add_link(&db, LinkKind::Merge, &before[1].key, &before[0].key).unwrap();
        assert_eq!(add_link(&db, LinkKind::Merge, &before[1].key, &before[0].key).unwrap(), link, "repetir no duplica");
        let merged = year(&db).received;
        assert_eq!((merged.len(), merged[0].count, merged[0].total_pen), (1, 2, Cents(15_000)));
        undo_link(&db, &link).unwrap();
        assert_eq!(year(&db).received.len(), 2);
        assert!(matches!(undo_link(&db, &link), Err(Error::NotFound(_))));
    }

    #[test]
    fn deshacer_una_separacion_devuelve_lo_que_se_junto_a_mano() {
        let db = db();
        earn(&db, 10_000, "Ana Torres", "2026-05-05T15:00:00Z");
        earn(&db, 5_000, "Bodega Lucha", "2026-05-06T15:00:00Z");
        let before = year(&db).received;
        add_link(&db, LinkKind::Merge, &before[1].key, &before[0].key).unwrap();
        let split = add_link(&db, LinkKind::Split, &before[1].key, &before[0].key).unwrap();
        assert_eq!(year(&db).received.len(), 2);
        undo_link(&db, &split).unwrap();
        assert_eq!(year(&db).received.len(), 1);
    }

    #[test]
    fn separa_a_mano_una_forma_mal_agrupada() {
        let db = db();
        earn(&db, 10_000, ROSA, "2026-05-05T15:00:00Z");
        earn(&db, 2_500, ROSA_SHORT, "2026-05-06T15:00:00Z");
        let rosa = year(&db).received.remove(0);
        assert_eq!(rosa.count, 2);
        let alias = &rosa.aliases[0].key;
        add_link(&db, LinkKind::Split, alias, &rosa.key).unwrap();
        assert_eq!(year(&db).received.len(), 2);
        // Juntarlas de nuevo deshace la separación.
        add_link(&db, LinkKind::Merge, alias, &rosa.key).unwrap();
        assert_eq!(year(&db).received.len(), 1);
        assert_eq!(overrides(&db).unwrap().split.len(), 0);
        for (a, b) in [("a", "a"), ("", "b"), ("a", " ")] {
            assert!(add_link(&db, LinkKind::Merge, a, b).is_err());
        }
    }

    #[test]
    fn muestra_lo_que_aun_debe() {
        let db = db();
        earn(&db, 10_000, "Ana Torres Quispe", "2026-05-05T15:00:00Z");
        earn(&db, 10_000, "Otra Persona Lopez", "2026-05-05T15:00:00Z");
        spend(&db, 10_000, "PLIN-ANA TORRES QUISPE", "2026-05-05T15:00:00Z");
        let due = vec![(parse_date("2026-06-01").unwrap(), Cents(30_000))];
        receivables::create(&db, &receivables::Input::new("ANA TORRES QUISPE", due)).unwrap();
        let r = year(&db);
        let owed = |name: &str| r.received.iter().find(|p| p.name == name).unwrap().owed.clone();
        assert_eq!(owed("Ana Torres Quispe"), BTreeMap::from([(Currency::Pen, Cents(30_000))]));
        assert!(owed("Otra Persona Lopez").is_empty());
        assert!(r.sent[0].owed.is_empty());
    }
}
