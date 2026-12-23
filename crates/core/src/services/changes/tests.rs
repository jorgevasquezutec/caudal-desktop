use super::*;
use crate::dates::{from_iso, parse_date, Period};
use crate::models::MovementKind::Expense;
use crate::money::{Cents, Percent};
use crate::services::movements::{self, Filter, NewMovement};
use crate::services::{allocations, categories, documents, names, proposals, receivables, recurring, rhe, rules, tags, taxes};
use crate::services::rhe_table::tests::{pasted, row};
use serde_json::{json, Value};

fn db() -> Db {
    Db::in_memory().unwrap().with_clock(|| from_iso("2026-07-15T17:00:00Z").unwrap())
}

/// Como llega del agente: el nombre de la operación y sus argumentos en JSON.
fn change(op: &str, args: Value) -> Change {
    serde_json::from_value(json!({"op": op, "args": args})).unwrap_or_else(|e| panic!("{op}: {e}"))
}

/// Todo lo guardado, salvo la lista de cambios.
fn dump(db: &Db) -> Vec<String> {
    let mut st = db
        .conn
        .prepare("select name from sqlite_schema where type = 'table' and name <> 'chat_changes' order by name")
        .unwrap();
    let tables: Vec<String> = st.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
    let mut out = vec![];
    for t in tables {
        let mut st = db.conn.prepare(&format!("select * from {t}")).unwrap();
        let n = st.column_count();
        let rows = st
            .query_map([], |r| Ok((0..n).map(|i| format!("{:?}", r.get_ref_unwrap(i))).collect::<Vec<_>>().join("|")))
            .unwrap();
        let mut rows: Vec<String> = rows.map(|r| format!("{t}: {}", r.unwrap())).collect();
        rows.sort();
        out.extend(rows);
    }
    out
}

/// Pide, confirma y deshace: ensayar no cambia nada, y deshacer lo deja idéntico.
fn round_trip(db: &Db, op: &str, args: Value) -> Effect {
    let turn = crate::db::new_id();
    let before = dump(db);
    let entry = propose(db, &turn, change(op, args.clone())).unwrap_or_else(|e| panic!("{op} {args}: {e}"));
    assert_eq!(dump(db), before, "ensayar {op} no debe cambiar nada");
    assert_eq!(confirm(db, &turn).unwrap(), 1);
    assert_ne!(dump(db), before, "{op} {args} no cambió nada");
    let done = of_turn(db, &turn).unwrap().remove(0);
    assert_eq!((done.status, &done.effect), (ChangeStatus::Done, &entry.effect), "se hizo lo que se mostró");
    undo(db, &turn).unwrap_or_else(|e| panic!("deshacer {op} {args}: {e}"));
    assert_eq!(dump(db), before, "deshacer {op} {args}");
    entry.effect
}

fn category(db: &Db, name: &str, kind: crate::models::MovementKind) -> String {
    names::category_id(db, name, Some(kind)).unwrap()
}

/// Una base con algo de todo.
fn full() -> (Db, String, String) {
    let db = db();
    let food = category(&db, "Comida", Expense);
    let trip = tags::create(&db, "Viaje").unwrap().id;
    rules::create(&db, "tambo", Some(&food), &[]).unwrap();
    let taxi = movements::create(&db, NewMovement {
        counterparty: Some("Taxi Nube".into()),
        tag_ids: vec![trip],
        ..NewMovement::expense(Cents(2_000))
    })
    .unwrap();
    let paid = movements::create(&db, NewMovement { counterparty: Some("Juan Pérez".into()), ..NewMovement::income(Cents(30_000)) }).unwrap();
    let day = parse_date("2026-07-30").unwrap();
    let owed = receivables::create(&db, &receivables::Input::new("Juan Pérez", vec![(day, Cents(50_000)), (day, Cents(50_000))])).unwrap();
    receivables::link_payment(&db, &owed.id, &paid.id, None).unwrap();
    receivables::create(&db, &receivables::Input::new("Rosa Díaz", vec![(day, Cents(20_000))])).unwrap();
    recurring::create(&db, &recurring::Input {
        kind: Expense,
        amount: Cents(150_000),
        currency: crate::money::Currency::Pen,
        counterparty: Some("Alquiler".into()),
        note: None,
        category_id: None,
        day_of_month: 5,
        start_period: Period::parse("2026-05").unwrap(),
    })
    .unwrap();
    let mut saving = allocations::Allocation::draft("Ahorro", Period::parse("2026-01").unwrap());
    saving.percent = Percent(1_000);
    allocations::create(&db, &saving).unwrap();
    allocations::create(&db, &allocations::Allocation::draft("Diezmo", Period::parse("2026-01").unwrap())).unwrap();
    rhe::create_draft(&db, &rhe::NewDraft {
        client_doc_type: rhe::DocType::SinDocumento,
        client_doc_number: None,
        client_name: "Talleres Norte".into(),
        description: "Diseño web".into(),
        gross_amount: Cents(200_000),
        withholding: false,
        occurred_at: Some(db.now()),
        category_id: None,
        paid: true,
    })
    .unwrap();
    proposals::propose(&db, Default::default(), vec![(
        proposals::Payload::Rule { keyword: "uber".into(), category_id: category(&db, "Transporte", Expense) },
        None,
    )])
    .unwrap();
    (db, taxi.id, paid.id)
}

#[test]
fn cada_operacion_se_ensaya_se_hace_y_se_deshace_sin_dejar_rastro() {
    let (db, taxi, paid) = full();
    let t = |op: &str, args: Value| round_trip(&db, op, args);

    let e = t("create_movement", json!({"kind": "expense", "amount": 25.5, "counterparty": "Tambo", "provider": "Yape", "tags": ["viaje"]}));
    assert_eq!(e.title, "Registrar gasto de S/ 25.50");
    assert!(e.lines.contains(&"Categoría: Comida".to_owned()), "la regla ya se aplicó en el ensayo: {e:?}");
    let e = t("create_movement", json!({"kind": "income", "amount": "1,500.00", "currency": "USD", "date": "2026-07-01", "fxRate": 3.7}));
    assert_eq!(e.title, "Registrar ingreso de US$ 1,500.00");
    let e = t("edit_movements", json!({"ids": [taxi], "amount": 30, "category": "transporte", "note": "Aeropuerto", "removeTags": ["viaje"], "date": "2026-07-14"}));
    assert_eq!(e.title, "Cambiar S/ 20.00 · Taxi Nube · 15 jul 2026");
    assert!(e.lines.contains(&"Monto: S/ 20.00 → S/ 30.00".to_owned()), "{e:?}");
    t("edit_movements", json!({"ids": [taxi, paid], "excluded": true, "addTags": ["Viaje"], "reviewed": false}));
    let e = t("edit_movements", json!({"ids": [paid], "excluded": true}));
    assert!(e.warning.unwrap().contains("volverá a figurar como pendiente"));
    let e = t("edit_movements", json!({"ids": [taxi], "kind": "income", "currency": "USD", "fxRate": 3.8}));
    assert!(e.lines.contains(&"Tipo: gasto → ingreso".to_owned()), "{e:?}");
    let e = t("delete_movements", json!({"ids": [taxi, paid]}));
    assert!(e.careful && e.warning.unwrap().contains("por cobrar"));
    t("inbox", json!({"action": "aprobar_propuestas"}));
    t("inbox", json!({"action": "rechazar_propuestas"}));

    t("category", json!({"action": "crear", "name": "Mascotas", "kind": "expense", "deduction": "alquiler"}));
    t("category", json!({"action": "editar", "name": "Comida", "newName": "Alimentación", "deduction": "restaurantes_hoteles"}));
    let e = t("category", json!({"action": "eliminar", "name": "Comida"}));
    assert!(e.careful && e.lines[0].contains("1 regla"), "{e:?}");
    t("tag", json!({"action": "crear", "name": "Casa"}));
    t("tag", json!({"action": "editar", "name": "Viaje", "newName": "Viajes"}));
    t("tag", json!({"action": "eliminar", "name": "Viaje"}));
    let e = t("rule", json!({"action": "crear", "keyword": "taxi", "category": "Transporte", "applyToExisting": true}));
    assert!(e.lines.iter().any(|l| l.contains("1 movimiento")), "{e:?}");
    t("rule", json!({"action": "editar", "keyword": "tambo", "category": "Otros", "kind": "expense"}));
    t("rule", json!({"action": "eliminar", "keyword": "tambo"}));

    let e = t("recurring", json!({"action": "crear", "kind": "expense", "amount": 40, "counterparty": "Netflix", "dayOfMonth": 1, "startPeriod": "2026-06"}));
    assert!(e.lines.contains(&"Crea ya 2 movimientos desde junio 2026".to_owned()), "{e:?}");
    t("recurring", json!({"action": "editar", "which": "alquiler", "amount": 1600}));
    t("recurring", json!({"action": "terminar", "which": "alquiler"}));
    t("recurring", json!({"action": "eliminar", "which": "alquiler"}));

    let e = t("receivable", json!({"action": "crear", "counterparty": "Luis", "amount": 100, "date": "2026-08-01"}));
    assert_eq!(e.title, "Anotar que Luis te debe S/ 100.00");
    t("receivable", json!({"action": "editar", "which": "rosa", "amount": 250}));
    let e = t("receivable", json!({"action": "registrar_cobro", "which": "juan", "amount": 200, "provider": "Yape"}));
    assert!(e.lines.contains(&"Falta cobrar: S/ 500.00".to_owned()), "{e:?}");
    t("receivable", json!({"action": "desvincular_cobro", "which": "juan"}));
    t("receivable", json!({"action": "posponer_cuota", "which": "juan", "date": "2026-08-20"}));
    t("receivable", json!({"action": "cerrar", "which": "rosa"}));
    t("receivable", json!({"action": "eliminar", "which": "juan"}));

    t("allocation", json!({"action": "crear", "name": "Viajes", "percent": 5, "paymentCategories": ["Entretenimiento"]}));
    let e = t("allocation", json!({"action": "editar", "name": "ahorro", "percent": 15, "position": 2}));
    assert_eq!(e.lines, ["Porcentaje: 10 % → 15 %", "Lugar en la lista: 2"]);
    t("allocation", json!({"action": "marcar", "name": "Ahorro", "amount": 80}));
    t("allocation", json!({"action": "eliminar", "name": "Ahorro"}));

    t("tax", json!({"action": "marcar_pagado", "period": "2026-06", "amount": 160}));
    t("tax", json!({"action": "ruc", "ruc": "10123456789"}));
    t("tax", json!({"action": "suspension", "date": "2026-02-01"}));
    t("tax", json!({"action": "uit", "year": 2027, "amount": 5600}));
    t("tax", json!({"action": "comercio_deducible", "merchant": "La Mar", "concept": "restaurantes_hoteles"}));

    t("receipt", json!({"action": "crear", "clientName": "Imprenta", "description": "Soporte", "grossAmount": 1000, "withholding": true}));
    t("receipt", json!({"action": "marcar_emitido", "which": "talleres", "number": "E001-9"}));
    t("receipt", json!({"action": "descartar", "which": "talleres"}));
    t("person", json!({"action": "juntar", "name": "Juan Pérez", "other": "Talleres Norte"}));
    t("own_accounts", json!({"ownNames": ["Ana María Pérez"], "destinations": [{"from": "BCP", "to": "Interbank"}]}));
}

#[test]
fn dice_que_paso_con_los_recibos_antiguos() {
    let db = db();
    let old = |n: &str, day: &str| row(&[(0, day), (2, n), (10, "900.00"), (11, "0.00"), (16, "900.00")]);
    rhe::import(&db, &pasted(&[old("E001-1", "10/02/2026"), old("E001-2", "10/03/2026")])).unwrap();
    for (action, title) in [
        ("antiguos_pagados", "Registrar como cobrados 2 recibos antiguos"),
        ("antiguos_por_cobrar", "Pasar a Por cobrar 2 recibos antiguos"),
        ("antiguos_omitir", "No registrar 2 recibos antiguos"),
    ] {
        let e = round_trip(&db, "receipt", json!({"action": action}));
        assert_eq!((e.title.as_str(), e.lines.len()), (title, 2));
    }
    // «Todos» son los que había al pedirlo.
    propose(&db, "t", change("receipt", json!({"action": "antiguos_omitir"}))).unwrap();
    rhe::import(&db, &pasted(&[old("E001-3", "10/04/2026")])).unwrap();
    confirm(&db, "t").unwrap();
    assert_eq!(rhe::unsettled(&db).unwrap().len(), 1);
}

#[test]
fn un_pago_de_impuestos_que_ya_estaba_vuelve_a_como_estaba() {
    let db = db();
    let june = Period::parse("2026-06").unwrap();
    taxes::mark_paid(&db, june, Some(Cents(100)), None).unwrap();
    round_trip(&db, "tax", json!({"action": "marcar_pagado", "period": "2026-06", "amount": 160}));
    round_trip(&db, "tax", json!({"action": "desmarcar_pagado", "period": "2026-06"}));
}

#[test]
fn varios_cambios_de_una_respuesta_van_juntos_y_en_orden() {
    let db = db();
    let ask = |op: &str, args: Value| propose(&db, "t", change(op, args));
    // El segundo se apoya en el primero, que todavía no existe.
    ask("category", json!({"action": "crear", "name": "Mascotas", "kind": "expense"})).unwrap();
    let e = ask("create_movement", json!({"kind": "expense", "amount": 40, "category": "Mascotas"})).unwrap();
    assert!(e.effect.lines.contains(&"Categoría: Mascotas".to_owned()));
    assert!(ask("create_movement", json!({"kind": "expense", "amount": 40, "category": "Mascotas"})).is_err(), "repetido");
    let extra = ask("create_movement", json!({"kind": "expense", "amount": 99})).unwrap();
    cancel(&db, "t", Some(&extra.id)).unwrap();
    assert_eq!(movements::count(&db, &Filter::default()).unwrap(), 0);
    assert_eq!(confirm(&db, "t").unwrap(), 2);
    assert_eq!(confirm(&db, "t").unwrap(), 0, "confirmar dos veces no repite");
    assert_eq!(movements::list(&db, &Filter::default()).unwrap()[0].amount, Cents(4_000));
    assert_eq!(recent(&db, 5).unwrap(), ["t"]);
    assert_eq!(undo(&db, "t").unwrap(), 2);
    assert!(undo(&db, "t").is_err());
    assert_eq!((movements::count(&db, &Filter::default()).unwrap(), categories::list(&db).unwrap().len()), (0, 8));
}

#[test]
fn lo_que_sigue_pendiente_pasa_a_la_respuesta_siguiente() {
    let db = db();
    let ask = |turn: &str, amount: i64| propose(&db, turn, change("create_movement", json!({"kind": "expense", "amount": amount}))).unwrap();
    ask("a", 1);
    confirm(&db, "a").unwrap();
    ask("a", 2);
    assert_eq!(carry(&db, "a", "b").unwrap(), 1);
    ask("b", 3);
    assert_eq!((confirm(&db, "b").unwrap(), of_turn(&db, "a").unwrap().len()), (2, 1));
}

#[test]
fn corrige_uno_que_sigue_por_confirmar() {
    let db = db();
    let fields = |v: Value| v.as_object().unwrap().clone();
    let first = propose(&db, "t", change("create_movement", json!({"kind": "expense", "amount": 25, "counterparty": "Taxi"}))).unwrap();
    assert_eq!(first.args(), json!({"kind": "expense", "amount": "25.00", "counterparty": "Taxi", "date": "2026-07-15"}));
    let fixed = amend(&db, "t", None, fields(json!({"amount": 32, "date": "2026-07-14"}))).unwrap();
    assert_eq!((fixed.id, fixed.effect.title.as_str()), (first.id.clone(), "Registrar gasto de S/ 32.00"));
    assert!(fixed.effect.lines.contains(&"Comercio o persona: Taxi".to_owned()), "{:?}", fixed.effect.lines);
    // Un dato que no existe, o que no vale, no cambia nada.
    assert!(amend(&db, "t", None, fields(json!({"monto": 1}))).is_err());
    assert!(amend(&db, "t", None, fields(json!({"amount": -1}))).is_err());
    propose(&db, "t", change("tag", json!({"action": "crear", "name": "Viaje"}))).unwrap();
    assert!(amend(&db, "t", None, fields(json!({"amount": 1}))).is_err(), "no se sabe cuál");
    amend(&db, "t", Some(&first.id), fields(json!({"note": "aeropuerto"}))).unwrap();
    confirm(&db, "t").unwrap();
    let saved = &movements::list(&db, &Filter::default()).unwrap()[0];
    assert_eq!((saved.amount, saved.note.as_deref()), (Cents(3_200), Some("aeropuerto")));
}

#[test]
fn lo_hecho_en_una_pantalla_tambien_se_deshace() {
    let db = db();
    let m = movements::create(&db, NewMovement::expense(Cents(1_000))).unwrap();
    let before = dump(&db);
    assert!(undoable(&db, || movements::delete(&db, "otro")).is_err());
    assert_eq!(dump(&db), before);
    let ((), undo) = undoable(&db, || movements::delete(&db, &m.id)).unwrap();
    assert!(movements::get(&db, &m.id).is_err());
    undo.apply(&db).unwrap();
    assert_eq!(dump(&db), before);
    assert!(undo.apply(&db).is_err(), "una sola vez");
}

#[test]
fn avisa_si_dos_por_confirmar_parecen_el_mismo() {
    let db = db();
    let spend = |amount: i64, who: &str| {
        propose(&db, "t", change("create_movement", json!({"kind": "expense", "amount": amount, "counterparty": who}))).unwrap()
    };
    let (first, bread, second) = (spend(25, "Taxi"), spend(5, "Pan"), spend(32, "TAXI "));
    let list = of_turn(&db, "t").unwrap();
    assert_eq!(twin(&list, &second).map(|e| &e.id), Some(&first.id));
    assert!(twin(&list, &first).is_none() && twin(&list, &bread).is_none());
    cancel(&db, "t", Some(&first.id)).unwrap();
    assert!(twin(&of_turn(&db, "t").unwrap(), &second).is_none());
}

#[test]
fn si_uno_falla_al_confirmar_no_se_hace_ninguno() {
    let db = db();
    let m = movements::create(&db, NewMovement::expense(Cents(1))).unwrap();
    propose(&db, "t", change("create_movement", json!({"kind": "expense", "amount": 5}))).unwrap();
    propose(&db, "t", change("delete_movements", json!({"ids": [m.id]}))).unwrap();
    movements::delete(&db, &m.id).unwrap();
    assert!(confirm(&db, "t").is_err());
    assert_eq!(movements::count(&db, &Filter::default()).unwrap(), 0);
    assert_eq!(pending(&db, "t").unwrap().len(), 2, "sigue ahí para corregirlo o cancelarlo");
    // Tras el fallo no quedan disparadores: se puede volver a confirmar otra cosa.
    round_trip(&db, "tag", json!({"action": "crear", "name": "Casa"}));
}

#[test]
fn no_deshace_encima_de_una_correccion_posterior() {
    let db = db();
    propose(&db, "t", change("create_movement", json!({"kind": "expense", "amount": 5}))).unwrap();
    confirm(&db, "t").unwrap();
    let m = movements::list(&db, &Filter::default()).unwrap().remove(0);
    movements::update(&db, &m.id, movements::Patch { amount: Some(Cents(900)), ..Default::default() }).unwrap();
    assert!(undo(&db, "t").unwrap_err().to_string().contains("cambió después"));
    assert_eq!(movements::get(&db, &m.id).unwrap().amount, Cents(900));
}

/// Un documento con una propuesta de gasto. `fake`: el correo no probó quién lo mandó.
fn suggested(db: &Db, id: &str, amount: i64, fake: bool) -> String {
    let mail = crate::parsers::RawEmail {
        from: "Tienda <ventas@tienda.example>".into(),
        subject: format!("Compra {id}"),
        body: "<p>Gracias por tu compra</p>".into(),
        unproven_sender: fake,
        ..Default::default()
    };
    struct NoPdf;
    impl crate::parsers::ParserDeps for NoPdf {
        fn pdf_layout(&self, _: &[u8], _: Option<&str>) -> std::result::Result<String, String> {
            Err("sin PDF".into())
        }
        fn pdf_raw_first_page(&self, _: &[u8]) -> std::result::Result<String, String> {
            Err("sin PDF".into())
        }
        fn statement_secret(&self, _: &str) -> Option<String> {
            None
        }
    }
    let document = documents::ingest_email(db, id, &mail, &NoPdf).unwrap().document_id;
    let batch = proposals::Batch { document_id: Some(&document), ..Default::default() };
    proposals::propose(db, batch, vec![(expense(amount), None)]).unwrap().0.remove(0).id
}

fn expense(amount: i64) -> proposals::Payload {
    proposals::Payload::Movement(serde_json::from_value(json!({"kind": "expense", "amount": amount, "currency": "PEN", "date": "2026-07-10"})).unwrap())
}

#[test]
fn aprobar_todas_es_solo_lo_que_se_mostro() {
    let db = db();
    let (first, second) = (suggested(&db, "a", 10, false), suggested(&db, "b", 20, false));
    let card = propose(&db, "t", change("inbox", json!({"action": "aprobar_propuestas"}))).unwrap().effect;
    assert_eq!((card.title.as_str(), card.lines.len(), card.careful), ("Aprobar 2 propuestas", 2, true));
    // Llega otra antes de confirmar: se queda esperando.
    let late = suggested(&db, "c", 9_999, false);
    confirm(&db, "t").unwrap();
    let left: Vec<_> = proposals::pending(&db).unwrap().into_iter().map(|p| p.id).collect();
    assert_eq!(left, [late]);
    assert_eq!(movements::count(&db, &Filter::default()).unwrap(), 2);
    assert!([first, second].iter().all(|id| proposals::get(&db, id).unwrap().result_id.is_some()));
}

#[test]
fn si_algo_cambio_desde_que_se_mostro_se_vuelve_a_preguntar() {
    let db = db();
    let id = suggested(&db, "a", 10, false);
    propose(&db, "t", change("inbox", json!({"action": "aprobar_propuestas"}))).unwrap();
    let proposals::Payload::Movement(draft) = expense(500) else { unreachable!() };
    proposals::edit(&db, &id, draft).unwrap();
    assert!(confirm(&db, "t").unwrap_err().to_string().contains("Algo cambió"));
    assert_eq!(movements::count(&db, &Filter::default()).unwrap(), 0);
    let card = pending(&db, "t").unwrap().remove(0);
    assert!(card.effect.lines[0].contains("S/ 500.00"), "la tarjeta dice lo nuevo: {:?}", card.effect);
    assert_eq!(confirm(&db, "t").unwrap(), 1);
}

#[test]
fn lo_que_puede_ser_falso_no_se_aprueba_en_grupo() {
    let db = db();
    let fake = suggested(&db, "falso", 700, true);
    let all = || change("inbox", json!({"action": "aprobar_propuestas"}));
    assert!(propose(&db, "t", all()).unwrap_err().to_string().contains("pueden ser falsos"));
    suggested(&db, "bueno", 10, false);
    let card = propose(&db, "t", all()).unwrap().effect;
    assert_eq!((card.title.as_str(), card.warning.is_none()), ("Aprobar 1 propuesta", true));
    assert!(card.lines.last().unwrap().contains("queda 1 por mirar"), "{card:?}");
    // Pedido por su nombre se puede, con el aviso a la vista.
    let one = propose(&db, "u", change("inbox", json!({"action": "aprobar_propuestas", "ids": [fake]}))).unwrap().effect;
    assert!(one.warning.unwrap().contains("puede ser falso"));
}

#[test]
fn revisar_todo_no_alcanza_a_lo_que_llega_despues() {
    let db = db();
    let bank = |who: &str| {
        let new = NewMovement { source: crate::models::MovementSource::Email, counterparty: Some(who.into()), ..NewMovement::expense(Cents(100)) };
        movements::create(&db, new).unwrap().id
    };
    bank("Taxi");
    let card = propose(&db, "t", change("inbox", json!({"action": "revisar_todo"}))).unwrap().effect;
    assert!(card.lines[0].contains("Taxi"), "{card:?}");
    let late = bank("Bodega");
    confirm(&db, "t").unwrap();
    let waiting = movements::list(&db, &Filter { reviewed: Some(false), ..Default::default() }).unwrap();
    assert_eq!(waiting.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), [late]);
}

#[test]
fn lo_que_no_se_puede_hacer_se_dice_al_pedirlo() {
    let db = db();
    let ask = |op: &str, args: Value| propose(&db, "t", change(op, args)).unwrap_err().to_string();
    assert!(ask("create_movement", json!({"kind": "expense", "amount": 5, "category": "Comidas"})).contains("Opciones: Comida"));
    assert!(ask("create_movement", json!({"kind": "expense", "amount": 5, "date": "2026-07-20"})).contains("todavía no llega"));
    assert!(ask("edit_movements", json!({"ids": []})).contains("ids"));
    assert!(ask("receivable", json!({"action": "registrar_cobro", "which": "Pedro"})).contains("ni ningún otro"));
    assert!(ask("recurring", json!({"action": "crear", "kind": "expense", "amount": 5, "counterparty": "x"})).contains("dayOfMonth"));
    assert!(pending(&db, "t").unwrap().is_empty());
    // Un nombre de dato que no existe no se pierde en silencio, ni una coma decimal pasa por miles.
    let bad = |args: Value| serde_json::from_value::<Change>(json!({"op": "create_movement", "args": args})).is_err();
    assert!(bad(json!({"kind": "expense", "amount": 5, "fecha": "2026-07-01"})));
    assert!(bad(json!({"kind": "expense", "amount": "12,50"})));
}

#[test]
fn borrar_y_cambiar_muchos_siempre_se_pregunta() {
    let db = db();
    let ids: Vec<_> = (0..=MANY).map(|i| movements::create(&db, NewMovement::expense(Cents(1 + i as i64))).unwrap().id).collect();
    let careful = |op: &str, args: Value| propose(&db, "t", change(op, args)).unwrap().effect.careful;
    assert!(careful("delete_movements", json!({"ids": [ids[0]]})));
    assert!(!careful("edit_movements", json!({"ids": ids[1..MANY].to_vec(), "excluded": true})));
    assert!(careful("edit_movements", json!({"ids": ids[1..].to_vec(), "note": "x"})));
    assert!(!careful("create_movement", json!({"kind": "expense", "amount": 5})));
    taxes::mark_paid(&db, Period::parse("2026-06").unwrap(), Some(Cents(100)), None).unwrap();
    assert!(careful("tax", json!({"action": "desmarcar_pagado", "period": "2026-06"})));
}

#[test]
fn lo_que_quedo_sin_confirmar_no_sobrevive_a_otra_sesion() {
    let db = db();
    propose(&db, "t", change("create_movement", json!({"kind": "expense", "amount": 5}))).unwrap();
    tidy(&db).unwrap();
    assert_eq!(confirm(&db, "t").unwrap(), 0);
    assert_eq!(of_turn(&db, "t").unwrap()[0].status, ChangeStatus::Canceled);
}

#[test]
fn un_registro_manipulado_no_toca_la_base() {
    let db = db();
    propose(&db, "t", change("create_movement", json!({"kind": "expense", "amount": 5}))).unwrap();
    confirm(&db, "t").unwrap();
    let before = dump(&db);
    for bad in [
        json!([{"table": "movements; drop table tags", "before": null, "after": {"id": "x"}}]),
        json!([{"table": "movements", "before": null, "after": {"id\" is ? or 1 = 1 --": "x"}}]),
        json!([{"table": "movements", "before": null, "after": {}}]),
        json!([{"table": "sqlite_schema", "before": null, "after": {"name": "tags"}}]),
    ] {
        db.conn.execute("update chat_changes set undo = ?1", [bad.to_string()]).unwrap();
        assert!(undo(&db, "t").is_err(), "{bad}");
        assert_eq!(dump(&db), before);
    }
}

#[test]
fn las_cuentas_se_manejan_desde_el_chat() {
    let db = db();
    let t = |op: &str, args: Value| round_trip(&db, op, args);
    let keep = |args: Value| {
        let turn = crate::db::new_id();
        propose(&db, &turn, change("account", args)).unwrap();
        confirm(&db, &turn).unwrap();
    };
    let bcp = json!({"action": "crear", "name": "Sueldo", "kind": "bank", "provider": "BCP", "balance": 1500});
    let e = t("account", bcp.clone());
    assert_eq!((e.title.as_str(), e.lines.join(" · ").as_str()), ("Crear la cuenta «Sueldo»", "Banco: BCP · Tienes S/ 1,500.00"));
    keep(bcp);
    let io = json!({"action": "crear", "name": "iO", "kind": "card", "provider": "iO", "balance": 300, "closingDay": 25, "dueDay": 10});
    let e = t("account", io.clone());
    assert_eq!(e.lines.join(" · "), "Banco: iO · Debes S/ 300.00 · Cierra el 25 y se paga el 10");
    keep(io);

    let e = t("account", json!({"action": "pase", "name": "sueldo", "to": "io", "amount": 300}));
    assert_eq!(e.title, "Pagar S/ 300.00 de «iO»");
    let e = t("account", json!({"action": "saldo", "name": "Sueldo", "balance": 1400, "date": "2026-07-14"}));
    assert_eq!(e.lines[0], "Tienes S/ 1,400.00");
    let e = t("account", json!({"action": "editar", "name": "iO", "newName": "Tarjeta iO", "dueDay": 12}));
    assert!(e.lines.contains(&"Ciclo: Cierra el 25 y se paga el 10 → Cierra el 25 y se paga el 12".to_owned()), "{e:?}");
    let e = t("create_movement", json!({"kind": "expense", "amount": 1200, "counterparty": "Tienda", "account": "iO", "installments": 12}));
    assert!(e.lines.contains(&"Cuenta: iO".to_owned()) && e.lines.contains(&"Cuotas: 12".to_owned()), "{e:?}");

    let m = movements::create(&db, NewMovement { provider: Some("BCP".into()), ..NewMovement::expense(Cents(5_000)) }).unwrap();
    let e = t("edit_movements", json!({"ids": [m.id], "toAccount": "iO"}));
    assert!(e.lines.contains(&"Llegó a: — → iO".to_owned()), "{e:?}");
    let e = t("account", json!({"action": "eliminar", "name": "Sueldo"}));
    assert!(e.careful && e.lines == ["Sin cuenta desde ahora: 1 movimiento"], "{e:?}");
    let wrong = propose(&db, "x", change("account", json!({"action": "saldo", "name": "BBVA", "balance": 1}))).unwrap_err();
    assert!(wrong.to_string().contains("Opciones"), "{wrong}");
}

#[test]
fn reparte_une_devoluciones_y_pone_presupuestos_desde_el_chat() {
    let db = db();
    let t = |op: &str, args: Value| round_trip(&db, op, args);
    let buy = movements::create(&db, NewMovement {
        counterparty: Some("Hipermercado".into()),
        category_id: Some(category(&db, "Comida", Expense)),
        ..NewMovement::expense(Cents(30_000))
    })
    .unwrap();
    let back = movements::create(&db, NewMovement { counterparty: Some("Hipermercado".into()), ..NewMovement::income(Cents(5_000)) }).unwrap();

    let e = t("edit_movements", json!({"ids": [buy.id], "parts": [{"category": "salud", "amount": 80}]}));
    assert_eq!(e.lines, ["Categoría: Comida → Comida S/ 220.00 + Salud S/ 80.00"]);
    let e = t("edit_movements", json!({"ids": [back.id], "refundOf": buy.id}));
    assert!(e.lines.iter().any(|l| l.starts_with("Devuelve: — → S/ 300.00 · Hipermercado")), "{e:?}");
    let both = change("edit_movements", json!({"ids": [buy.id, back.id], "parts": []}));
    assert!(propose(&db, "x", both).unwrap_err().to_string().contains("de uno en uno"));

    let e = t("budget", json!({"action": "poner", "category": "comida", "amount": 800, "carry": true}));
    assert_eq!(e.title, "Presupuesto de «Comida»");
    assert_eq!(e.lines.join(" · "), "Al mes: S/ 800.00 · Desde julio 2026 · Lo que sobra o falta pasa al mes siguiente · Llevas gastado S/ 300.00");
    let e = t("budget", json!({"action": "poner", "amount": "2,000"}));
    assert_eq!(e.title, "Presupuesto de todo el mes");
    crate::services::budgets::set(&db, None, crate::money::Currency::Pen, Cents(1), false, Period::parse("2026-05").unwrap()).unwrap();
    t("budget", json!({"action": "quitar"}));
}
