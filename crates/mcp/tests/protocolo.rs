//! Un cliente MCP de verdad contra el servidor, por el mismo protocolo que usan los agentes.

use caudal_core::dates::from_iso;
use caudal_core::models::MovementKind;
use caudal_core::money::Cents;
use caudal_core::parsers::{ParserDeps, RawEmail};
use caudal_core::services::documents::{self, DocumentStatus, FileContent};
use caudal_core::services::movements::{self, Filter, NewMovement};
use caudal_core::services::{changes, proposals};
use caudal_core::Db;
use caudal_mcp::{Caudal, Mode};
use rmcp::model::{CallToolRequestParams, ContentBlock};
use rmcp::service::RunningService;
use rmcp::{RoleClient, ServiceExt};
use serde_json::{json, Value};
use std::path::Path;

struct NoPdf;
impl ParserDeps for NoPdf {
    fn pdf_layout(&self, _: &[u8], _: Option<&str>) -> Result<String, String> {
        Err("sin PDF".into())
    }
    fn pdf_raw_first_page(&self, _: &[u8]) -> Result<String, String> {
        Err("sin PDF".into())
    }
    fn statement_secret(&self, _: &str) -> Option<String> {
        None
    }
}

fn open(dir: &Path) -> Db {
    Db::open(&dir.join("caudal.db")).unwrap().with_clock(|| from_iso("2026-07-15T17:00:00Z").unwrap())
}

async fn connect(dir: &Path, mode: Mode) -> RunningService<RoleClient, ()> {
    let (client, server) = tokio::io::duplex(1 << 16);
    let caudal = Caudal::with_db(open(dir), dir, mode);
    tokio::spawn(async move { caudal.serve(server).await.unwrap().waiting().await });
    ().serve(client).await.unwrap()
}

async fn call(c: &RunningService<RoleClient, ()>, tool: &str, args: Value) -> Result<Value, String> {
    let params = CallToolRequestParams::new(tool.to_owned()).with_arguments(args.as_object().unwrap().clone());
    let result = c.call_tool(params).await.map_err(|e| e.to_string())?;
    let ContentBlock::Text(text) = &result.content[0] else { panic!("{result:?}") };
    if result.is_error == Some(true) {
        return Err(text.text.clone());
    }
    Ok(serde_json::from_str(&text.text).unwrap())
}

fn unknown_mail(db: &Db, id: &str, body: &str) -> String {
    let mail = RawEmail {
        from: "Tienda <ventas@tienda.example>".into(),
        subject: format!("Tu pedido {id}"),
        body: body.into(),
        ..Default::default()
    };
    documents::ingest_email(db, id, &mail, &NoPdf).unwrap().document_id
}

#[tokio::test]
async fn solo_lectura_no_ofrece_propuestas_ni_documentos() {
    let dir = tempfile::tempdir().unwrap();
    let names = |tools: Vec<rmcp::model::Tool>| tools.into_iter().map(|t| t.name.to_string()).collect::<Vec<_>>();
    let all = connect(dir.path(), Mode::Propose).await;
    let limited = connect(dir.path(), Mode::ReadOnly).await;
    let (a, b) = (names(all.list_all_tools().await.unwrap()), names(limited.list_all_tools().await.unwrap()));
    assert!(a.contains(&"proponer_movimientos".into()) && a.contains(&"resumen_mes".into()));
    assert!(!b.iter().any(|n| n.contains("propon") || n.contains("documento")), "{b:?}");
    assert!(call(&limited, "leer_documento", json!({"id": "x"})).await.is_err());
}

#[tokio::test]
async fn el_chat_pide_cambios_que_solo_la_app_confirma() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(dir.path());
    let old = movements::create(&db, NewMovement { counterparty: Some("Taxi".into()), ..NewMovement::expense(Cents(2_000)) }).unwrap();
    let c = connect(dir.path(), Mode::Chat("t1".into())).await;
    let names: Vec<_> = c.list_all_tools().await.unwrap().into_iter().map(|t| t.name.to_string()).collect();
    assert_eq!(names.len(), 31, "{names:?}");
    // Lo que escriben terceros no entra en la conversación que puede pedir cambios.
    assert!(!names.iter().any(|n| n.contains("documento") || n.starts_with("proponer")), "{names:?}");

    let lunch = json!({"kind": "expense", "amount": 25.5, "counterparty": "Menú", "category": "comida"});
    let asked = call(&c, "registrar_movimiento", lunch).await.unwrap();
    assert_eq!(asked["title"], "Registrar gasto de S/ 25.50");
    assert!(asked["next"].as_str().unwrap().contains("No está hecho"));
    let wrong = call(&c, "eliminar_movimientos", json!({"ids": [old.id]})).await.unwrap();
    let fixed = call(&c, "corregir_pendiente", json!({"pendingId": asked["pendingId"], "fields": {"note": "con postre"}})).await.unwrap();
    assert!(fixed["pendingId"] == asked["pendingId"] && fixed["details"].to_string().contains("con postre"), "{fixed}");
    call(&c, "quitar_pendientes", json!({"ids": [wrong["pendingId"]]})).await.unwrap();
    assert!(call(&c, "quitar_pendientes", json!({"ids": [wrong["pendingId"]]})).await.is_err());
    assert_eq!(movements::count(&db, &Filter::default()).unwrap(), 1, "nada cambió todavía");

    // Un dato mal escrito se dice, para que el agente lo corrija.
    let typo = json!({"kind": "expense", "amount": 5, "categoria": "comida"});
    assert!(call(&c, "registrar_movimiento", typo).await.unwrap_err().contains("categoria"));
    let settings = call(&c, "pendientes_y_ajustes", json!({})).await.unwrap();
    assert_eq!(settings["proposals"]["total"], 0);

    assert_eq!(changes::confirm(&db, "t1").unwrap(), 1);
    let all = movements::list(&db, &Filter::default()).unwrap();
    assert!(all.len() == 2 && all.iter().any(|m| m.amount == Cents(2_550)));
}

#[tokio::test]
async fn los_esquemas_no_usan_referencias_que_algunos_agentes_no_entienden() {
    let dir = tempfile::tempdir().unwrap();
    let mut tools = connect(dir.path(), Mode::Propose).await.list_all_tools().await.unwrap();
    tools.extend(connect(dir.path(), Mode::Chat("t".into())).await.list_all_tools().await.unwrap());
    for tool in tools {
        let schema = serde_json::to_string(&tool.input_schema).unwrap();
        assert!(!schema.contains("$ref"), "{}: {schema}", tool.name);
        assert!(tool.annotations.is_some() && tool.description.is_some(), "{}", tool.name);
    }
}

#[tokio::test]
async fn responde_con_cifras_exactas() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(dir.path());
    let food = proposals::category_by_name(&db, "Comida", MovementKind::Expense).unwrap();
    let new = |cents, who: &str| NewMovement { counterparty: Some(who.into()), ..NewMovement::expense(Cents(cents)) };
    movements::create(&db, NewMovement { category_id: Some(food), ..new(3_050, "Tambo") }).unwrap();
    movements::create(&db, new(1_000, "Wong")).unwrap();
    movements::create(&db, NewMovement::income(Cents(100_000))).unwrap();

    let c = connect(dir.path(), Mode::ReadOnly).await;
    let month = call(&c, "resumen_mes", json!({})).await.unwrap();
    assert_eq!(month["period"], "2026-07");
    assert_eq!(month["byCurrency"]["PEN"]["balance"], "959.50");
    assert_eq!(month["byCurrency"]["PEN"]["expense"]["byCategory"][0]["name"], "Comida");

    let found = call(&c, "buscar_movimientos", json!({"search": "tambo", "category": "comida"})).await.unwrap();
    assert_eq!((found["total"].as_i64(), &found["movements"][0]["amount"]), (Some(1), &json!("30.50")));
    let none = call(&c, "buscar_movimientos", json!({"category": "sin categoría", "kind": "expense"})).await.unwrap();
    assert_eq!(none["movements"][0]["counterparty"], "Wong");
    let range = json!({"from": "2026-07-15", "to": "2026-07-15", "limit": 1});
    let one = call(&c, "buscar_movimientos", range).await.unwrap();
    assert_eq!((one["count"].as_i64(), one["total"].as_i64()), (Some(1), Some(3)));
    // Las sumas vienen hechas: la de lo que se muestra y la de todo lo que calza.
    assert_eq!(one["sumOfTotal"]["PEN"]["expense"], "40.50");
    let shown = &one["movements"][0];
    assert_eq!(one["sumOfThese"]["PEN"][shown["kind"].as_str().unwrap()], shown["amount"]);

    let by_category = json!({"from": "2026-07-01", "to": "2026-07-31"});
    let totals = call(&c, "gasto_por_categoria", by_category).await.unwrap();
    assert_eq!(totals["byCurrency"]["PEN"]["total"], "40.50");
    let trend = call(&c, "tendencias", json!({"months": 2})).await.unwrap();
    assert_eq!(trend["PEN"].as_array().unwrap().len(), 2);
    let trend = call(&c, "tendencias", json!({"months": 1, "category": "Comida"})).await.unwrap();
    assert_eq!(trend["byCurrency"]["PEN"][0], json!({"period": "2026-07", "total": "30.50"}));

    let wrong = call(&c, "buscar_movimientos", json!({"category": "Mascotas"})).await.unwrap_err();
    assert!(wrong.contains("Opciones") && wrong.contains("Comida"), "{wrong}");
    let ambiguous = call(&c, "tendencias", json!({"category": "Otros"})).await.unwrap_err();
    assert!(ambiguous.contains("kind"), "{ambiguous}");
    movements::create(&db, new(2_000, "Yape a Ana Torres")).unwrap();
    let people = call(&c, "personas", json!({"from": "2026-07-01"})).await.unwrap();
    assert_eq!((people["to"].as_str(), people["sentPeople"].as_i64()), (Some("2026-07-15"), Some(1)));
    assert_eq!(people["sent"][0]["totalPen"], "20.00");
    let taxes = call(&c, "impuestos", json!({"year": 2026})).await.unwrap();
    assert_eq!(taxes["fourthCategory"]["estimatedDuePen"], "0.00");
    assert!(taxes["deduction3Uit"]["capPen"].is_string());
    assert!(call(&c, "impuestos", json!({"year": 1})).await.is_err());
    for tool in ["apartados", "impuestos", "personas", "por_cobrar", "cuentas", "presupuesto", "recurrentes", "categorias_y_etiquetas"] {
        call(&c, tool, json!({})).await.unwrap();
    }
}

#[tokio::test]
async fn interpreta_un_correo_y_solo_deja_propuestas() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(dir.path());
    let doc = unknown_mail(&db, "1", "<p>Pagaste S/ 45.00 con Yape</p>");
    let c = connect(dir.path(), Mode::Propose).await;

    let pending = call(&c, "documentos_pendientes", json!({})).await.unwrap();
    assert_eq!((pending["total"].as_i64(), &pending["documents"][0]["id"]), (Some(1), &json!(doc)));
    let read = call(&c, "leer_documento", json!({"id": doc})).await.unwrap();
    assert!(read["content"].as_str().unwrap().contains("S/ 45.00"));

    let item = json!({"kind": "expense", "amount": 45.0, "currency": "PEN", "date": "2026-07-14",
                      "counterparty": "Tienda", "provider": "Yape", "category": "comida", "reason": "Dice pagaste"});
    let bad = json!({"documentId": doc, "movements": [item, {"kind": "expense", "amount": 0, "currency": "PEN", "date": "2026-07-14"}]});
    assert!(call(&c, "proponer_movimientos", bad).await.unwrap_err().starts_with("Propuesta 2"));
    let done = call(&c, "proponer_movimientos", json!({"documentId": doc, "movements": [item]})).await.unwrap();
    assert_eq!(done["proposed"], 1);
    assert!(done.get("possibleDuplicates").is_none());

    // Nada contó todavía; al aprobar, sí.
    assert_eq!(movements::count(&db, &Filter::default()).unwrap(), 0);
    let p = proposals::pending(&db).unwrap();
    assert_eq!(p[0].agent.as_deref(), Some("rmcp"));
    proposals::approve(&db, &[p[0].id.clone()]).unwrap();
    let m = movements::list(&db, &Filter::default()).unwrap().remove(0);
    assert_eq!((m.amount, m.provider.as_deref()), (Cents(4_500), Some("Yape")));

    // El mismo pago en otro correo: avisa que ya existe.
    let again = unknown_mail(&db, "2", "<p>Pagaste S/ 45.00</p>");
    let warned = call(&c, "proponer_movimientos", json!({"documentId": again, "movements": [item]})).await.unwrap();
    assert_eq!(warned["possibleDuplicates"][0]["existing"]["id"], json!(m.id));
    // Todos ya existían: se retira lo propuesto.
    call(&c, "documento_sin_movimientos", json!({"documentId": again, "reason": "Ya estaba"})).await.unwrap();
    assert_eq!(proposals::count_pending(&db).unwrap(), 0);

    let category = json!({"items": [{"movementId": m.id, "category": "Salud"}]});
    call(&c, "proponer_categorias", category).await.unwrap();
    call(&c, "proponer_regla", json!({"keyword": "tienda", "category": "Salud"})).await.unwrap();
    assert_eq!(movements::get(&db, &m.id).unwrap().category_id, m.category_id);
}

#[tokio::test]
async fn cada_propuesta_dice_de_que_documento_sale() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(dir.path());
    let doc = unknown_mail(&db, "1", "<p>Pagaste S/ 45.00</p>");
    let c = connect(dir.path(), Mode::Propose).await;
    let item = |amount: f64| json!({"kind": "expense", "amount": amount, "currency": "PEN", "date": "2026-07-14"});
    // Sin haber leído ninguno, es algo que la persona le dictó.
    call(&c, "proponer_movimientos", json!({"movements": [item(10.0)]})).await.unwrap();

    // Si lo olvida, el documento seguiría pendiente y se propondría otra vez.
    call(&c, "leer_documento", json!({"id": doc})).await.unwrap();
    let e = call(&c, "proponer_movimientos", json!({"movements": [item(45.0)]})).await.unwrap_err();
    assert!(e.contains("Falta documentId") && e.contains(&doc), "{e}");
    call(&c, "proponer_movimientos", json!({"documentId": "dictado", "movements": [item(12.0)]})).await.unwrap();
    assert_eq!(documents::get(&db, &doc).unwrap().status, DocumentStatus::NeedsAgent);

    // Uno largo, en dos llamadas: corregir la segunda no toca la primera.
    call(&c, "proponer_movimientos", json!({"documentId": doc, "movements": [item(45.0)]})).await.unwrap();
    let second = json!({"documentId": doc, "more": true, "movements": [item(46.0), item(47.0)]});
    let batch = call(&c, "proponer_movimientos", second).await.unwrap()["batch"].clone();
    let fixed = json!({"documentId": doc, "replacesBatch": batch, "movements": [item(46.0)]});
    assert_eq!(call(&c, "proponer_movimientos", fixed).await.unwrap()["replaced"], 2);
    assert_eq!(proposals::count_pending(&db).unwrap(), 4);
    call(&c, "proponer_movimientos", json!({"movements": [item(13.0)]})).await.unwrap();
}

#[tokio::test]
async fn descarta_publicidad_y_pagina_los_documentos_largos() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(dir.path());
    let promo = unknown_mail(&db, "promo", "<p>50 % de descuento</p>");
    let long = unknown_mail(&db, "largo", &"<p>línea ñandú</p>".repeat(2_500));
    let c = connect(dir.path(), Mode::Propose).await;
    let empty = call(&c, "proponer_movimientos", json!({"documentId": promo, "movements": []})).await.unwrap_err();
    assert!(empty.contains("documento_sin_movimientos"), "le dice qué hacer: {empty}");
    call(&c, "documento_sin_movimientos", json!({"documentId": promo, "reason": "Publicidad"})).await.unwrap();
    assert_eq!(documents::get(&db, &promo).unwrap().status, DocumentStatus::Ignored);

    let (mut offset, mut text) = (0, String::new());
    loop {
        let page = call(&c, "leer_documento", json!({"id": long, "offset": offset})).await.unwrap();
        text += page["content"].as_str().unwrap();
        match page["nextOffset"].as_u64() {
            Some(next) => offset = next,
            None => break,
        }
    }
    assert!(offset > 0 && text == documents::get(&db, &long).unwrap().body);
}

#[tokio::test]
async fn entrega_las_imagenes_como_imagen() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(dir.path());
    let content = FileContent::Text(String::new());
    let r = documents::ingest_file(&db, dir.path(), "boleta.png", "image/png", b"\x89PNG", content).unwrap();
    let c = connect(dir.path(), Mode::Propose).await;
    let args = json!({"id": r.document_id}).as_object().unwrap().clone();
    let result = c.call_tool(CallToolRequestParams::new("leer_documento").with_arguments(args)).await.unwrap();
    let ContentBlock::Image(image) = &result.content[1] else { panic!("{result:?}") };
    assert_eq!((image.mime_type.as_str(), image.data.as_str()), ("image/png", "iVBORw=="));
}
