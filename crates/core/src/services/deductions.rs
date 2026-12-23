//! Deducción adicional de 3 UIT para renta de 4ta y 5ta (art. 46 de la LIR).
//!
//! SUNAT calcula la cifra final en marzo con sus propios comprobantes; esto solo
//! dice durante el año cuánto se lleva avanzado, y siempre es un estimado. Es
//! conservador a propósito: inflar un número de impuestos es peor que quedarse
//! corto. Solo cuenta lo que el usuario asignó a un concepto, por comercio o por
//! categoría, y nunca lo que sugiere un nombre.

use crate::dates::{to_iso, Period};
use crate::error::{Error, Result};
use crate::models::{Category, DeductionConcept, MovementKind};
use crate::money::{Cents, Currency, Percent};
use crate::services::{categories, movements, people, taxes};
use crate::text::fold;
use crate::Db;
use regex::{Regex, RegexSet};
use rusqlite::params;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::LazyLock;

/// Tope de la deducción, en UIT.
const CAP_UIT: i64 = 3;
/// Desde este monto solo es deducible lo pagado por el sistema financiero. No se
/// ve cómo se pagó, así que se avisa en vez de descontarlo.
pub const BANCARIZATION_THRESHOLD: Cents = Cents(200_000);
/// Preguntar por más de estos comercios a la vez no ayuda a nadie.
const CANDIDATE_LIMIT: usize = 40;

pub struct ConceptRule {
    pub concept: DeductionConcept,
    pub label: &'static str,
    /// Parte del gasto que se puede deducir.
    pub rate: Percent,
    pub note: &'static str,
}

/// Contrastadas en diciembre de 2026: el 30 % y el tope están en el art. 46 de la
/// LIR; el 15 % y el 100 %, en notas de El Peruano que citan a SUNAT.
pub const CONCEPT_RULES: [ConceptRule; 5] = [
    ConceptRule {
        concept: DeductionConcept::RestaurantesHoteles,
        label: "Restaurantes, bares y hoteles",
        rate: Percent(1_500),
        note: "El negocio debe tener esa actividad registrada en SUNAT.",
    },
    ConceptRule {
        concept: DeductionConcept::ServiciosMedicos,
        label: "Servicios médicos y odontológicos",
        rate: Percent(3_000),
        note: "Solo honorarios profesionales: no cubre farmacia ni medicamentos.",
    },
    ConceptRule {
        concept: DeductionConcept::ServiciosProfesionales,
        label: "Servicios profesionales y oficios",
        rate: Percent(3_000),
        note: "Sustentados con recibo por honorarios (renta de 4ta categoría).",
    },
    ConceptRule {
        concept: DeductionConcept::Alquiler,
        label: "Alquiler de inmuebles",
        rate: Percent(3_000),
        note: "Arrendamiento y subarrendamiento.",
    },
    ConceptRule {
        concept: DeductionConcept::EssaludHogar,
        label: "EsSalud de trabajadores del hogar",
        rate: Percent(10_000),
        note: "Aportes efectivamente pagados.",
    },
];

// Qué comercios vale la pena preguntar --------------------------------------------
//
// Lo que llega del banco no es un nombre limpio: viene cortado, abreviado y con la
// sede pegada ("E S LOS PINOS LIMA PE" es un grifo). No se intenta identificar el
// comercio, solo separar lo imposible, lo probable y lo demás.

/// Forma en que se guarda y compara un comercio.
pub fn normalize_merchant(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ").to_uppercase()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// No puede ser deducible: no se pregunta.
    Excluded,
    /// Podría serlo; el concepto es solo una sugerencia.
    Suggested(DeductionConcept),
    /// Se pregunta sin sugerir nada.
    Unknown,
}

macro_rules! patterns {
    ($(#[$doc:meta])* $name:ident: $($p:literal)+) => {
        $(#[$doc])*
        static $name: LazyLock<RegexSet> = LazyLock::new(|| RegexSet::new([$($p),+]).expect("regex"));
    };
}
patterns!(
    /// Ser agresivo aquí es barato: un falso positivo solo obliga a buscar ese
    /// comercio a mano.
    NEVER_DEDUCTIBLE:
    // Combustible, impuestos y peajes
    "^E ?S " "ESTACION" "GRIFO" "PRIMAX" "REPSOL" "PETROPERU" "PECSA"
    "SUNAT" "PAGO DE IMPUESTOS" "PEAJE" "LIMA EXPRESA" "RUTAS DE LIMA" "^COVI"
    // Tarjetas, transferencias entre personas y efectivo
    "PAGO (DE )?TARJETA" "TARJETA DE CR[EÉ]DITO"
    "^PLIN-" "^YAPE" r"^IO\*" "YAPEO" "RETIRO EN CAJERO" "^TRANSFERENCIA"
    // Supermercados y tiendas: compra de bienes, no de servicios
    "WONG" "METRO" "TOTTUS" "PLAZA VEA" "VIVANDA" "MASS" "^MAKRO"
    "RIPLEY" "SAGA" "FALABELLA" "OECHSLE" "PROMART" "SODIMAC" "MAESTRO"
    // Farmacias: es deducible el honorario médico, no el medicamento
    "INKAFARMA" "MIFARMA" "BOTICA" "FARMACIA" "BTL"
    // Servicios y suscripciones
    "NETFLIX" "SPOTIFY" "CLAUDE" "OPENAI" "GOOGLE" "APPLE" "MICROSOFT"
    "AMAZON" "TEMU" "ALIEXPRESS" "UBER" "CABIFY" "DIDI" "RAPPI"
    "CLARO" "MOVISTAR" "ENTEL" "BITEL" "SEDAPAL" "LUZ DEL SUR" "ENEL"
);
patterns!(
    LIKELY_FOOD_OR_HOTEL:
    "HOTEL" "HOSTAL" "HOSPEDAJE" "CASA ANDINA" "COSTA DEL SOL" "LODGE" "RESORT"
    "REST" "CAFE" "POLLER" "CHIFA" "CEVICH" "PIZZ" "BURGER"
    "SANDW" "GRILL" "PARRILL" "BAR " "^BAR$" "CANTINA" "JUGUER" "HELAD"
    "CREMOLAD" "PANADER" "PASTELER" "DELI" "BISTRO" "TAVERN" "MARISQ"
    "ANTICUCH" "BROASTER" "SALCHIPAP" "MENU" "COMEDOR" "LONCHER"
    "BEMBOS" "KFC" "POPEYES" "PAPA JOHN" "DOMINO" "SUBWAY"
    "STARBUCK" "SBUX" "JUAN VALDEZ" "TANTA" "PARDOS" "NORKY" "ROKY"
    "CHILIS" "FRIDAY" "MCDONALD" "DUNKIN" "GRIDO" "FREDDO"
    "LA LUCHA" "PRIMOS" "SEGUNDO MUELLE" "PUNTO AZUL"
);
patterns!(LIKELY_MEDICAL: "CLINIC" "DENTAL" "ODONTO" "MEDIC" "^DR " "^DRA " "CONSULTORIO" "LABORATORIO");

pub fn classify_merchant(raw: &str) -> Verdict {
    let merchant = normalize_merchant(raw);
    // Primero el descarte: una farmacia puede decir "MEDIC" y no es deducible.
    if NEVER_DEDUCTIBLE.is_match(&merchant) {
        Verdict::Excluded
    } else if LIKELY_FOOD_OR_HOTEL.is_match(&merchant) {
        Verdict::Suggested(DeductionConcept::RestaurantesHoteles)
    } else if LIKELY_MEDICAL.is_match(&merchant) {
        Verdict::Suggested(DeductionConcept::ServiciosMedicos)
    } else {
        Verdict::Unknown
    }
}

static NON_DEDUCTIBLE_CATEGORY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("impuesto|tribut|diezmo|ofrenda|donacion|donativo").expect("regex"));

// Gastos del año --------------------------------------------------------------------

/// Un gasto contabilizable con lo necesario para decidir si se deduce.
struct Spend {
    merchant: Option<String>,
    /// Cero si es en dólares y no se conoce la tasa: nunca se inventa una.
    amount: Cents,
    category_concept: Option<DeductionConcept>,
    /// Impuestos, donaciones o una transferencia a una persona.
    not_a_shop: bool,
    /// Falso en las demás partes de un mismo pago: no son otro movimiento.
    first: bool,
}

type Answers = HashMap<String, Option<DeductionConcept>>;

impl Spend {
    /// La respuesta sobre el comercio manda sobre la categoría, también si fue
    /// "no es deducible".
    fn concept(&self, answers: &Answers) -> Option<DeductionConcept> {
        self.merchant.as_ref().and_then(|m| answers.get(m).copied()).unwrap_or(self.category_concept)
    }
}

fn spends(db: &Db, year: i32) -> Result<Vec<Spend>> {
    taxes::check_year(year)?;
    let from = Period { year, month: 1 }.range().0;
    let to = Period { year, month: 12 }.range().1;
    let mut st = db.conn.prepare_cached(
        "select m.id, d.subject from movements m join documents d on d.id = m.document_id
          where m.kind = 'expense' and d.subject is not null and m.occurred_at between ?1 and ?2",
    )?;
    let subjects: HashMap<String, String> =
        st.query_map([to_iso(from), to_iso(to)], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
    let categories: HashMap<String, Category> =
        categories::list(db)?.into_iter().map(|c| (c.id.clone(), c)).collect();
    let filter = movements::Filter { from: Some(from), to: Some(to), kind: Some(MovementKind::Expense), ..Default::default() };
    let mut out = vec![];
    for m in movements::list(db, &filter.counted())? {
        let to_person = m.counterparty.as_deref().is_some_and(people::is_wallet_transfer)
            || subjects.get(&m.id).is_some_and(|s| people::is_transfer_subject(s));
        // De lo repartido, cada parte se deduce según su categoría.
        for (i, (category, amount)) in m.shares().into_iter().enumerate() {
            let category = category.and_then(|id| categories.get(id));
            out.push(Spend {
                merchant: m.counterparty.as_deref().map(normalize_merchant).filter(|m| !m.is_empty()),
                amount: match m.currency {
                    Currency::Pen => amount,
                    Currency::Usd => m.fx_rate.map_or(Cents::ZERO, |r| amount.convert(r)),
                },
                category_concept: category.and_then(|c| c.deduction_concept),
                not_a_shop: to_person || category.is_some_and(|c| NON_DEDUCTIBLE_CATEGORY.is_match(&fold(&c.name))),
                first: i == 0,
            });
        }
    }
    Ok(out)
}

fn answers(db: &Db) -> Result<Answers> {
    let mut st = db.conn.prepare_cached("select merchant, concept from merchant_deductions")?;
    let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

// Avance del año ----------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConceptProgress {
    pub concept: DeductionConcept,
    pub label: &'static str,
    pub rate: Percent,
    pub note: &'static str,
    pub spent_pen: Cents,
    /// Gasto por su porcentaje, antes del tope compartido.
    pub deductible_pen: Cents,
    pub movement_count: usize,
    /// Pagos que solo cuentan si se hicieron por el sistema financiero.
    pub at_risk_count: usize,
    pub at_risk_pen: Cents,
}

/// Por qué el número es el que es: un "S/ 0.00" a secas parece un error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Diagnostics {
    pub total_expenses: usize,
    pub counted_expenses: usize,
    pub pending_merchants: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub year: i32,
    /// `None` = todavía no se conoce la UIT del año, así que tampoco el tope.
    pub uit_value: Option<Cents>,
    pub cap_pen: Option<Cents>,
    /// Suma de todos los conceptos antes del tope.
    pub deductible_pen: Cents,
    /// Lo que de verdad cuenta.
    pub counted_pen: Option<Cents>,
    pub remaining_pen: Option<Cents>,
    /// Entre 0 y 1, para la barra.
    pub cap_used_ratio: Option<f64>,
    pub concepts: Vec<ConceptProgress>,
    /// Falso cuando el usuario aún no asignó ningún comercio ni categoría.
    pub has_mappings: bool,
    pub diagnostics: Diagnostics,
}

pub fn summary(db: &Db, year: i32) -> Result<Summary> {
    let spends = spends(db, year)?;
    let answers = answers(db)?;
    let mut concepts: Vec<ConceptProgress> = CONCEPT_RULES
        .iter()
        .map(|rule| ConceptProgress {
            concept: rule.concept,
            label: rule.label,
            rate: rule.rate,
            note: rule.note,
            spent_pen: Cents::ZERO,
            deductible_pen: Cents::ZERO,
            movement_count: 0,
            at_risk_count: 0,
            at_risk_pen: Cents::ZERO,
        })
        .collect();
    for s in &spends {
        let Some(concept) = s.concept(&answers) else { continue };
        for c in concepts.iter_mut().filter(|c| c.concept == concept) {
            c.spent_pen += s.amount;
            c.movement_count += 1;
            if s.amount >= BANCARIZATION_THRESHOLD {
                c.at_risk_count += 1;
                c.at_risk_pen += s.amount;
            }
        }
    }
    for c in &mut concepts {
        c.deductible_pen = c.spent_pen.percent(c.rate);
    }
    let deductible = concepts.iter().map(|c| c.deductible_pen).sum::<Cents>();
    let uit = taxes::uit(db, year)?;
    let cap = uit.map(|u| Cents(u.0 * CAP_UIT));
    let mapped_category: bool = db.conn.query_row(
        "select exists (select 1 from categories where deduction_concept is not null)",
        [],
        |r| r.get(0),
    )?;
    Ok(Summary {
        year,
        uit_value: uit,
        cap_pen: cap,
        deductible_pen: deductible,
        counted_pen: cap.map(|c| deductible.min(c)),
        remaining_pen: cap.map(|c| (c - deductible).max(Cents::ZERO)),
        cap_used_ratio: cap.map(|c| deductible.ratio(c).min(1.0)),
        has_mappings: mapped_category || !answers.is_empty(),
        diagnostics: Diagnostics {
            total_expenses: spends.iter().filter(|s| s.first).count(),
            counted_expenses: concepts.iter().map(|c| c.movement_count).sum(),
            pending_merchants: review(&spends, &answers).0.len(),
        },
        concepts,
    })
}

// Comercios por responder ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Candidate {
    pub merchant: String,
    pub movement_count: usize,
    pub spent_pen: Cents,
    /// Pista para responder con un clic, nunca una afirmación.
    pub suggested: Option<DeductionConcept>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AnsweredMerchant {
    pub merchant: String,
    /// `None` = el usuario dijo que no cuenta.
    pub concept: Option<DeductionConcept>,
    pub movement_count: usize,
    pub spent_pen: Cents,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Candidates {
    pub year: i32,
    /// Los de mayor gasto primero: responderlos es lo que más mueve el total.
    pub candidates: Vec<Candidate>,
    /// Descartados sin preguntar: grifos, peajes, transferencias...
    pub auto_excluded: usize,
    pub answered_merchants: Vec<AnsweredMerchant>,
}

/// Separa los comercios del año en por responder, respondidos y descartados.
fn review(spends: &[Spend], answers: &Answers) -> (Vec<Candidate>, Vec<AnsweredMerchant>, usize) {
    #[derive(Default)]
    struct Group {
        count: usize,
        spent: Cents,
        not_a_shop: bool,
    }
    let mut groups: HashMap<&str, Group> = HashMap::new();
    for s in spends {
        let Some(merchant) = &s.merchant else { continue };
        let g = groups.entry(merchant).or_default();
        g.count += usize::from(s.first);
        g.spent += s.amount;
        g.not_a_shop |= s.not_a_shop;
    }
    let mut groups: Vec<_> = groups.into_iter().collect();
    groups.sort_by(|a, b| b.1.spent.cmp(&a.1.spent).then_with(|| a.0.cmp(b.0)));

    let (mut candidates, mut answered, mut excluded) = (vec![], vec![], 0);
    for (name, g) in groups {
        let (merchant, movement_count, spent_pen) = (name.to_owned(), g.count, g.spent);
        if let Some(concept) = answers.get(name).copied() {
            answered.push(AnsweredMerchant { merchant, concept, movement_count, spent_pen });
            continue;
        }
        let suggested = match classify_merchant(name) {
            Verdict::Suggested(concept) if !g.not_a_shop => Some(concept),
            Verdict::Unknown if !g.not_a_shop => None,
            _ => {
                excluded += 1;
                continue;
            }
        };
        candidates.push(Candidate { merchant, movement_count, spent_pen, suggested });
    }
    (candidates, answered, excluded)
}

pub fn candidates(db: &Db, year: i32) -> Result<Candidates> {
    let (mut candidates, answered_merchants, auto_excluded) = review(&spends(db, year)?, &answers(db)?);
    candidates.truncate(CANDIDATE_LIMIT);
    Ok(Candidates { year, candidates, auto_excluded, answered_merchants })
}

/// Cómo se llama en pantalla.
pub fn label(concept: DeductionConcept) -> &'static str {
    CONCEPT_RULES.iter().find(|c| c.concept == concept).map_or("", |c| c.label)
}

/// Guarda qué es un comercio. `None` también es una respuesta ("no cuenta") y es
/// lo que evita volver a preguntar por él.
pub fn set_merchant(db: &Db, merchant: &str, concept: Option<DeductionConcept>) -> Result<()> {
    let merchant = normalize_merchant(merchant);
    if merchant.is_empty() {
        return Err(Error::invalid("Indica el comercio"));
    }
    db.conn.execute(
        "insert into merchant_deductions (merchant, concept, created_at) values (?1, ?2, ?3)
         on conflict (merchant) do update set concept = excluded.concept",
        params![merchant, concept, db.now_iso()],
    )?;
    Ok(())
}

/// Deshace la respuesta: el comercio vuelve a la lista por responder.
pub fn clear_merchant(db: &Db, merchant: &str) -> Result<()> {
    db.conn.execute("delete from merchant_deductions where merchant = ?1", [normalize_merchant(merchant)])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::money::FxRate;
    use crate::dates::{from_iso, lima_noon, parse_date};
    use crate::models::{MovementKind, MovementSource};
    use crate::services::categories;
    use crate::services::movements::{self, NewMovement, Patch};
    use DeductionConcept::*;

    fn db() -> Db {
        Db::in_memory().unwrap().with_clock(|| from_iso("2026-07-15T17:00:00Z").unwrap())
    }
    /// Gasto de junio de 2026, en céntimos.
    fn spend(cents: i64) -> NewMovement {
        NewMovement { occurred_at: Some(lima_noon(parse_date("2026-06-15").unwrap())), ..NewMovement::expense(Cents(cents)) }
    }
    fn at(who: &str, cents: i64) -> NewMovement {
        NewMovement { counterparty: Some(who.into()), ..spend(cents) }
    }
    fn add(db: &Db, new: NewMovement) -> crate::models::Movement {
        movements::create(db, new).unwrap()
    }
    fn mapped(db: &Db, name: &str, concept: DeductionConcept) -> Option<String> {
        let c = categories::create(db, name, MovementKind::Expense).unwrap();
        Some(categories::set_deduction(db, &c.id, Some(concept)).unwrap().id)
    }
    fn deductible(db: &Db) -> String {
        summary(db, 2026).unwrap().deductible_pen.to_string()
    }
    fn names(c: &Candidates) -> Vec<&str> {
        c.candidates.iter().map(|c| c.merchant.as_str()).collect()
    }

    // Clasificación

    #[test]
    fn descarta_los_pagos_de_tarjeta() {
        for m in ["PAGO TARJETA DE CREDITO", "Pago de tarjeta VISA", "PAGO TARJETA CRÉDITO BBVA"] {
            assert_eq!(classify_merchant(m), Verdict::Excluded, "{m}");
        }
    }

    #[test]
    fn reconoce_restaurantes_hoteles_y_consultorios() {
        for (m, expected) in [
            ("Restaurante La Mar", Verdict::Suggested(RestaurantesHoteles)),
            ("bar", Verdict::Suggested(RestaurantesHoteles)),
            ("HOTEL SOL Y LUNA", Verdict::Suggested(RestaurantesHoteles)),
            ("DRA  ANA TORRES", Verdict::Suggested(ServiciosMedicos)),
            ("FARMACIA MEDICAL", Verdict::Excluded),
            ("BARRANCO SAC", Verdict::Unknown),
        ] {
            assert_eq!(classify_merchant(m), expected, "{m}");
        }
    }

    // El cálculo

    #[test]
    fn cada_concepto_usa_su_porcentaje() {
        let db = db();
        let (food, health) =
            (mapped(&db, "Restaurantes", RestaurantesHoteles), mapped(&db, "Consultas", ServiciosMedicos));
        add(&db, NewMovement { category_id: food, ..spend(100_000) });
        add(&db, NewMovement { category_id: health, ..spend(100_000) });
        let s = summary(&db, 2026).unwrap();
        let of = |c| s.concepts.iter().find(|p| p.concept == c).unwrap().deductible_pen;
        assert_eq!((of(RestaurantesHoteles), of(ServiciosMedicos)), (Cents(15_000), Cents(30_000)));
        assert_eq!(s.deductible_pen, Cents(45_000));
    }

    #[test]
    fn una_categoria_sin_concepto_no_cuenta() {
        let db = db();
        let c = categories::create(&db, "Supermercado", MovementKind::Expense).unwrap();
        add(&db, NewMovement { category_id: Some(c.id), ..spend(500_000) });
        let s = summary(&db, 2026).unwrap();
        assert_eq!((s.deductible_pen, s.has_mappings), (Cents::ZERO, false));
    }

    #[test]
    fn el_tope_son_tres_uit() {
        let db = db();
        let rent = mapped(&db, "Alquiler", Alquiler);
        add(&db, NewMovement { category_id: rent.clone(), ..spend(1_000_000) });
        let s = summary(&db, 2026).unwrap();
        assert_eq!((s.counted_pen, s.remaining_pen), (Some(Cents(300_000)), Some(Cents(1_350_000))));
        add(&db, NewMovement { category_id: rent, ..spend(9_000_000) });
        let s = summary(&db, 2026).unwrap();
        assert_eq!((s.uit_value, s.cap_pen), (Some(Cents(550_000)), Some(Cents(1_650_000))));
        assert_eq!(s.deductible_pen, Cents(3_000_000));
        assert_eq!((s.counted_pen, s.remaining_pen), (Some(Cents(1_650_000)), Some(Cents::ZERO)));
        assert_eq!(s.cap_used_ratio, Some(1.0));
    }

    #[test]
    fn solo_cuenta_lo_contabilizable_del_anio_en_lima() {
        let db = db();
        let rent = mapped(&db, "Alquiler", Alquiler);
        let on = |at: &str| NewMovement { category_id: rent.clone(), occurred_at: from_iso(at), ..spend(100_000) };
        // 31 de diciembre a las 11 p. m. en Lima ya es 2026 en UTC.
        add(&db, on("2026-01-01T04:00:00Z"));
        let excluded = add(&db, on("2026-03-01T12:00:00Z"));
        movements::update(&db, &excluded.id, Patch { excluded: Some(true), ..Default::default() }).unwrap();
        assert_eq!(deductible(&db), "0.00");
        assert_eq!(summary(&db, 2025).unwrap().deductible_pen, Cents(30_000));
    }

    #[test]
    fn los_dolares_usan_su_tasa_guardada_y_sin_tasa_no_suman() {
        let db = db();
        let rent = mapped(&db, "Alquiler", Alquiler);
        let usd = NewMovement { category_id: rent, currency: Currency::Usd, ..spend(10_000) };
        add(&db, usd.clone());
        assert_eq!(deductible(&db), "0.00");
        add(&db, NewMovement { fx_rate: FxRate::parse("3.5"), ..usd });
        assert_eq!(deductible(&db), "105.00");
    }

    #[test]
    fn avisa_de_los_pagos_que_exigen_bancarizacion_sin_quitarlos() {
        let db = db();
        let rent = mapped(&db, "Alquiler", Alquiler);
        for cents in [200_000, 199_999] {
            add(&db, NewMovement { category_id: rent.clone(), ..spend(cents) });
        }
        let s = summary(&db, 2026).unwrap();
        let c = s.concepts.iter().find(|c| c.concept == Alquiler).unwrap();
        assert_eq!((c.movement_count, c.at_risk_count, c.at_risk_pen), (2, 1, Cents(200_000)));
        assert_eq!(c.spent_pen, Cents(399_999));
    }

    #[test]
    fn sin_uit_no_hay_tope_ni_numero_inventado() {
        let db = db();
        let s = summary(&db, 2099).unwrap();
        assert_eq!((s.uit_value, s.cap_pen, s.counted_pen, s.cap_used_ratio), (None, None, None, None));
        assert!(summary(&db, 42).is_err());
        taxes::set_uit(&db, 2099, Cents(700_000)).unwrap();
        assert_eq!(summary(&db, 2099).unwrap().cap_pen, Some(Cents(2_100_000)));
    }

    // Por comercio

    #[test]
    fn una_respuesta_cuenta_todos_los_gastos_del_comercio() {
        let db = db();
        for who in ["ALISOS CAFE", "  alisos   cafe ", "Alisos Cafe"] {
            add(&db, at(who, 10_000));
        }
        assert_eq!(deductible(&db), "0.00");
        set_merchant(&db, "Alisos Cafe", Some(RestaurantesHoteles)).unwrap();
        assert_eq!(deductible(&db), "45.00");
        assert!(set_merchant(&db, "  ", None).is_err());
    }

    #[test]
    fn un_no_es_deducible_gana_sobre_la_categoria() {
        let db = db();
        let food = mapped(&db, "Restaurantes", RestaurantesHoteles);
        add(&db, NewMovement { category_id: food, ..at("Bodega Ñandú", 10_000) });
        assert_eq!(deductible(&db), "15.00");
        set_merchant(&db, "BODEGA ÑANDÚ", None).unwrap();
        assert_eq!(deductible(&db), "0.00");
        clear_merchant(&db, "bodega ñandú").unwrap();
        assert_eq!(deductible(&db), "15.00");
    }

    #[test]
    fn no_pregunta_por_lo_que_nunca_es_deducible() {
        let db = db();
        for who in ["E S Los Pinos Lima Pe", "PEAJES GARITA NORTE", "PLIN-ANA TORRES", "WONG SURCO", "Pago de Impuestos SUNAT"] {
            add(&db, at(who, 5_000));
        }
        add(&db, at("ALISOS CAFE", 8_000));
        let c = candidates(&db, 2026).unwrap();
        assert_eq!((names(&c), c.auto_excluded), (vec!["ALISOS CAFE"], 5));
    }

    #[test]
    fn sugiere_y_ordena_por_monto() {
        let db = db();
        for (who, cents) in [("ALGO RARO SAC", 7_000), ("CLINICA DENTAL SUR", 8_000), ("REST LA MAR", 9_000)] {
            add(&db, at(who, cents));
        }
        let c = candidates(&db, 2026).unwrap();
        assert_eq!(names(&c), ["REST LA MAR", "CLINICA DENTAL SUR", "ALGO RARO SAC"]);
        let hints: Vec<_> = c.candidates.iter().map(|c| c.suggested).collect();
        assert_eq!(hints, [Some(RestaurantesHoteles), Some(ServiciosMedicos), None]);
    }

    #[test]
    fn no_pregunta_por_impuestos_diezmos_ni_donaciones() {
        let db = db();
        for (category, who) in [("Impuestos", "ALGO SAC"), ("Diezmos", "IGLESIA CENTRAL"), ("Donación", "FUNDACION AYUDA")] {
            let c = categories::create(&db, category, MovementKind::Expense).unwrap();
            add(&db, NewMovement { category_id: Some(c.id), ..at(who, 10_000) });
        }
        let c = candidates(&db, 2026).unwrap();
        assert_eq!((c.candidates.len(), c.auto_excluded), (0, 3));
    }

    #[test]
    fn no_pregunta_por_transferencias_a_personas() {
        let db = db();
        db.conn
            .execute(
                "insert into documents (id, source, external_id, content_type, subject, received_at, status, created_at)
                 values ('d', 'email', 'x', 'text/html', 'Constancia de transferencia a terceros', '', 'done', '')",
                [],
            )
            .unwrap();
        let email = NewMovement { source: MovementSource::Email, document: Some(("d".into(), 0)), ..at("Ana Torres Quispe", 15_000) };
        add(&db, email);
        let c = candidates(&db, 2026).unwrap();
        assert_eq!((c.candidates.len(), c.auto_excluded), (0, 1));
    }

    #[test]
    fn lo_respondido_sale_de_la_lista_y_se_puede_deshacer() {
        let db = db();
        add(&db, at("ALISOS CAFE", 5_000));
        set_merchant(&db, "ALISOS CAFE", None).unwrap();
        let c = candidates(&db, 2026).unwrap();
        assert!(c.candidates.is_empty());
        let answered = AnsweredMerchant {
            merchant: "ALISOS CAFE".into(),
            concept: None,
            movement_count: 1,
            spent_pen: Cents(5_000),
        };
        assert_eq!(c.answered_merchants, [answered]);
        clear_merchant(&db, "Alisos Cafe").unwrap();
        let c = candidates(&db, 2026).unwrap();
        assert_eq!((names(&c), c.answered_merchants.len()), (vec!["ALISOS CAFE"], 0));
    }

    #[test]
    fn el_diagnostico_explica_el_cero_y_cuenta_todos_los_pendientes() {
        let db = db();
        add(&db, at("E S EL FARO", 10_000));
        for i in 0..45 {
            add(&db, at(&format!("CAFE {i}"), 10_000));
        }
        let d = summary(&db, 2026).unwrap().diagnostics;
        assert_eq!(d, Diagnostics { total_expenses: 46, counted_expenses: 0, pending_merchants: 45 });
        assert_eq!(candidates(&db, 2026).unwrap().candidates.len(), CANDIDATE_LIMIT);
    }
}
