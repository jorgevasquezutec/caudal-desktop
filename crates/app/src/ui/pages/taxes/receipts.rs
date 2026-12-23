//! Recibos por honorarios: los emitidos y los que faltan emitir. Caudal no entra a
//! SUNAT: deja los datos listos para copiarlos y el usuario emite en su sesión.

use super::{capitalize, day_month, pen, visit, SOL};
use crate::ui::files::copy;
use crate::ui::kit::{cx, parse_amount, Button, Checkbox, DateField, Drawer, Icon, Segmented, SelectField, TextField, Variant, EXTERNAL};
use crate::ui::pickers::CategoryChips;
use crate::ui::state::{use_app, MovementsQuery, Range, Route};
use caudal_core::dates::{lima_date, lima_noon};
use caudal_core::models::MovementKind;
use caudal_core::money::{format_money, Cents};
use caudal_core::services::rhe::{self, Client, CreatedDraft, DocType, Draft, NewDraft, Receipt, Settle};
use caudal_core::services::{allocations, changes, receivables};
use chrono::NaiveDate;
use dioxus::prelude::*;

/// Como lo escribe SUNAT: "05/11/2026".
fn sunat_date(d: NaiveDate) -> String {
    d.format("%d/%m/%Y").to_string()
}

// Antiguos sin ingreso ----------------------------------------------------------------------

/// Recibos de hace tiempo sin un ingreso: solo la persona sabe si se los pagaron.
#[component]
pub fn Unsettled(receipts: Vec<Receipt>, today: NaiveDate) -> Element {
    let app = use_app();
    // Se guarda lo que se quitó: los que lleguen después entran marcados.
    let mut left = use_signal(Vec::<String>::new);
    let n = receipts.len();
    let chosen: Vec<String> = receipts.iter().map(|r| r.id.clone()).filter(|id| !left.read().contains(id)).collect();
    let none = chosen.is_empty();
    let settle = use_callback(move |(how, ids): (Settle, Vec<String>)| {
        let Some((done, undo)) = app.write(|db| changes::undoable(db, || rhe::settle_old(db, &ids, how))) else { return };
        let text = match (how, done) {
            (Settle::Paid, 1) => "1 ingreso registrado con la fecha de su recibo".to_owned(),
            (Settle::Paid, n) => format!("{n} ingresos registrados con la fecha de sus recibos"),
            (Settle::Owed, 1) => "1 recibo pasó a Por cobrar".to_owned(),
            (Settle::Owed, n) => format!("{n} recibos pasaron a Por cobrar"),
            (Settle::LeaveOut, 1) => "1 recibo queda sin ingreso".to_owned(),
            (Settle::LeaveOut, n) => format!("{n} recibos quedan sin ingreso"),
        };
        app.notify_action(text, "Deshacer", move || {
            app.write(|db| undo.apply(db));
        });
    });
    let act = move |how: Settle, ids: Vec<String>| move |_| settle.call((how, ids.clone()));
    rsx! {
        section { class: "taxes__missing", aria_labelledby: "recibos-antiguos",
            h2 { id: "recibos-antiguos", class: "taxes__result-title",
                if n == 1 { "1 recibo antiguo no tiene su ingreso" } else { "{n} recibos antiguos no tienen su ingreso" }
            }
            p { class: "taxes__lead", "No vemos el pago en tus cuentas. Marca los que correspondan y dinos qué pasó con ellos." }
            ul { class: "taxes__old",
                for r in receipts {
                    li { key: "{r.id}",
                        label {
                            input {
                                r#type: "checkbox",
                                checked: !left.read().contains(&r.id),
                                aria_label: "Recibo {r.serie_numero}",
                                onchange: move |e| {
                                    let id = r.id.clone();
                                    left.with_mut(|l| if e.checked() { l.retain(|x| *x != id) } else { l.push(id) });
                                },
                            }
                            span { class: "taxes__old-name",
                                span { {format!("{} · {}", r.serie_numero, r.client_name.as_deref().unwrap_or("Sin nombre"))} }
                                span { class: "taxes__note", "{day_month(r.issued_on, today)}" }
                            }
                            span { class: "taxes__amount", "{format_money(r.currency, r.net_amount)}" }
                        }
                    }
                }
            }
            div { class: "taxes__actions",
                Button { disabled: none, onclick: act(Settle::Paid, chosen.clone()), "Ya me los pagaron" }
                Button { variant: Variant::Secondary, disabled: none, onclick: act(Settle::Owed, chosen.clone()), "Todavía me los deben" }
                Button { variant: Variant::Link, disabled: none, onclick: act(Settle::LeaveOut, chosen.clone()), "No registrar" }
            }
        }
    }
}

// Emitidos ----------------------------------------------------------------------------------

#[component]
pub fn Receipts(receipts: Vec<Receipt>) -> Element {
    let app = use_app();
    let owed = app.read(receivables::list_open)?;
    let owed = |r: &Receipt| owed.iter().any(|v| v.rhe_receipt_id.as_ref() == Some(&r.id));
    rsx! {
        section { class: "taxes__section", aria_labelledby: "recibos-emitidos",
            div { class: "taxes__section-head",
                h2 { id: "recibos-emitidos", "Recibos emitidos" }
                p { class: "taxes__lead",
                    "Tal como figuran en SOL. Si ya tenías el ingreso por el mismo neto, se vincula; si es reciente y aún no vemos el pago, queda en Por cobrar; de los antiguos te preguntamos. Los anulados se guardan, pero no suman."
                }
            }
            div { class: "table__frame",
                div { class: "table__scroll",
                    table { class: "table__table",
                        thead {
                            tr {
                                th { "Fecha" }
                                th { "Recibo" }
                                th { "Cliente" }
                                th { class: "table__right", "Bruto" }
                                th { class: "table__right", "Retención" }
                                th { "Ingreso" }
                            }
                        }
                        tbody {
                            for r in receipts {
                                ReceiptRow { key: "{r.id}", owed: owed(&r), receipt: r }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn ReceiptRow(receipt: Receipt, owed: bool) -> Element {
    let app = use_app();
    let r = receipt;
    let client = r.client_name.clone().unwrap_or_else(|| "Sin nombre".to_owned());
    let query = MovementsQuery {
        range: Some(Range::All),
        kind: Some(MovementKind::Income),
        search: r.client_name.clone().unwrap_or_else(|| r.serie_numero.clone()),
        ..Default::default()
    };
    let (link, hint) = if r.movement_created {
        ("Creado", "Caudal registró el ingreso por el neto del recibo")
    } else {
        ("Vinculado", "Ya tenías este ingreso registrado: el recibo quedó vinculado a él")
    };
    rsx! {
        tr { class: cx(&[("table__muted", r.cancelled)]),
            td { class: "taxes__amount", "{sunat_date(r.issued_on)}" }
            td { class: "taxes__amount", "{r.serie_numero}" }
            td {
                span { class: "taxes__stack",
                    span { "{client}" }
                    if r.cancelled {
                        span { class: "taxes__note", "{capitalize(&r.status.to_lowercase())}: no cuenta" }
                    }
                }
            }
            td { class: "table__right",
                span { class: if r.cancelled { "taxes__struck" } else { "taxes__amount" }, "{format_money(r.currency, r.gross_amount)}" }
            }
            td { class: "table__right taxes__amount",
                if r.income_tax_withheld.is_positive() { "{format_money(r.currency, r.income_tax_withheld)}" } else { "—" }
            }
            td {
                if r.movement_id.is_some() && !r.cancelled {
                    Button {
                        variant: Variant::Link,
                        title: "{hint}. Ver en Movimientos",
                        label: "Ver en Movimientos el ingreso de {r.serie_numero}",
                        onclick: move |_| app.go(Route::Movements(query.clone())),
                        "{link}"
                    }
                } else if owed {
                    Button {
                        variant: Variant::Link,
                        label: "Ver en Por cobrar {r.serie_numero}",
                        onclick: move |_| app.go(Route::Receivables),
                        "Por cobrar"
                    }
                } else {
                    span { class: "taxes__quiet", "—" }
                }
            }
        }
    }
}

// Por emitir -------------------------------------------------------------------------------------

#[component]
pub fn Drafts(drafts: Vec<Draft>, onemit: EventHandler<Draft>) -> Element {
    let app = use_app();
    let which = match drafts.len() {
        1 => "Un recibo que registraste y todavía no existe en SUNAT.".to_owned(),
        n => format!("{n} recibos que registraste y todavía no existen en SUNAT."),
    };
    rsx! {
        section { class: "taxes__section", aria_labelledby: "por-emitir",
            div { class: "taxes__section-head",
                h2 { id: "por-emitir", "Por emitir" }
                p { class: "taxes__lead",
                    "{which} Con «Emitir» copias sus datos y los pegas en SOL. Salen de esta lista cuando los marcas como emitidos o al traer tus recibos de SUNAT."
                }
            }
            div { class: "table__frame",
                div { class: "table__scroll",
                    table { class: "table__table",
                        thead {
                            tr {
                                th { "Registrado" }
                                th { "Cliente" }
                                th { class: "table__right", "Honorarios" }
                                th { class: "table__right", "Te depositan" }
                                th { class: "table__right", "Acciones" }
                            }
                        }
                        tbody {
                            for d in drafts {
                                tr { key: "{d.id}",
                                    td { class: "taxes__amount", "{sunat_date(lima_date(d.created_at))}" }
                                    td {
                                        span { class: "taxes__stack",
                                            span { "{d.client_name}" }
                                            span { class: "taxes__note", "{d.description}" }
                                        }
                                    }
                                    td { class: "table__right taxes__amount", "{pen(d.gross_amount)}" }
                                    td { class: "table__right taxes__amount", "{pen(d.net_amount)}" }
                                    td { class: "table__right",
                                        span { class: "taxes__draft-actions",
                                            Button {
                                                label: "Emitir el recibo de {d.client_name}",
                                                onclick: {
                                                    let d = d.clone();
                                                    move |_| onemit.call(d.clone())
                                                },
                                                "Emitir"
                                            }
                                            Button {
                                                variant: Variant::Link,
                                                label: "Descartar el recibo de {d.client_name}",
                                                onclick: move |_| {
                                                    let id = d.id.clone();
                                                    app.ask(
                                                        "¿Descartar este recibo?",
                                                        format!(
                                                            "Se descarta el recibo por emitir de {} ({}). No se emite en SUNAT y no lo podrás recuperar desde aquí. El ingreso que registraste se conserva.",
                                                            d.client_name,
                                                            pen(d.gross_amount),
                                                        ),
                                                        "Descartar",
                                                        move || {
                                                            if app.write(|db| rhe::discard_draft(db, &id)).is_some() {
                                                                app.notify("Recibo descartado.");
                                                            }
                                                        },
                                                    );
                                                },
                                                "Descartar"
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Cada dato del formulario de SOL con lo que hay que pegar. El monto va sin
/// comas de miles.
fn form_fields(d: &Draft) -> Vec<(&'static str, String)> {
    let document = match d.client_doc_type {
        DocType::Ruc => "RUC del cliente",
        DocType::Dni => "DNI del cliente",
        DocType::SinDocumento => "Documento",
    };
    vec![
        (document, d.client_doc_number.clone().unwrap_or_else(|| "Sin documento".to_owned())),
        ("Nombre o razón social", d.client_name.clone()),
        ("Concepto", d.description.clone()),
        ("Monto de los honorarios", d.gross_amount.to_string()),
        ("Retención", if d.withholding { "Sí, 8 %".to_owned() } else { "No".to_owned() }),
    ]
}

/// Copiar, abrir SOL y anotar el número que dio SUNAT.
#[component]
fn EmitSteps(draft: Draft, later: &'static str, onclose: EventHandler<()>) -> Element {
    let app = use_app();
    let mut number = use_signal(String::new);
    let mut error = use_signal(|| None::<String>);
    let fields = form_fields(&draft);
    let all = fields.iter().map(|(name, value)| format!("{name}: {value}")).collect::<Vec<_>>().join("\n");
    let id = draft.id.clone();
    let mark = move |e: FormEvent| {
        e.prevent_default();
        match app.try_write(|db| rhe::mark_emitted(db, &id, &number.read())) {
            Ok(d) => {
                app.notify(format!("Recibo {} marcado como emitido.", d.serie_numero.unwrap_or_default()));
                onclose.call(());
            }
            Err(e) => error.set(Some(e)),
        }
    };
    rsx! {
        div { class: "emit-sunat-button__actions",
            Button { onclick: move |_| visit(app, SOL), "Abrir SOL" Icon { d: EXTERNAL } }
            Button { variant: Variant::Secondary, onclick: move |_| copy(app, &all), "Copiar todo" }
        }
        dl { class: "emit-sunat-button__data",
            for (name, value) in fields {
                div { key: "{name}", class: "emit-sunat-button__row",
                    dt { "{name}" }
                    dd { "{value}" }
                    Button {
                        variant: Variant::Link,
                        label: "Copiar {name}",
                        onclick: move |_| copy(app, &value),
                        "Copiar"
                    }
                }
            }
        }
        p { class: "taxes__note",
            "En SOL entra a «Emisión de Recibo por Honorarios Electrónico», pega cada dato y revisa la vista previa antes de emitir. Te depositan {pen(draft.net_amount)}."
        }
        form { class: "taxes__drawer-form", onsubmit: mark,
            TextField {
                label: "Número del recibo que te dio SUNAT",
                placeholder: "E001-22",
                value: number(),
                error: error(),
                oninput: move |v| number.set(v),
            }
            div { class: "taxes__drawer-actions",
                Button { submit: true, "Marcar como emitido" }
                Button { variant: Variant::Secondary, onclick: move |_| onclose.call(()), "{later}" }
            }
        }
    }
}

#[component]
pub fn EmitDrawer(draft: Draft, onclose: EventHandler<()>) -> Element {
    rsx! {
        Drawer { title: "Emitir en SUNAT", onclose,
            EmitSteps { draft, later: "Cerrar", onclose }
        }
    }
}

// Nuevo recibo --------------------------------------------------------------------------------------

fn client_key(c: &Client) -> String {
    c.doc_number.clone().unwrap_or_else(|| c.name.clone())
}

fn client_option(c: &Client) -> String {
    let document = match &c.doc_number {
        Some(n) => format!("{} {n}", c.doc_type.as_str()),
        None => "sin documento".to_owned(),
    };
    format!("{} · {document}{}", c.name, if c.withholding { " · con retención" } else { "" })
}

/// Registra un ingreso (o un "por cobrar") y deja su recibo listo para emitir.
/// También se abre desde Movimientos.
#[component]
pub fn NewReceipt(date: NaiveDate, onclose: EventHandler<()>) -> Element {
    let app = use_app();
    let clients = app.read(rhe::clients)?;
    let mut created = use_signal(|| None::<CreatedDraft>);
    let mut paid = use_signal(|| true);
    let mut amount = use_signal(String::new);
    let mut day = use_signal(|| Some(date));
    // El cliente más reciente es lo normal en un trabajo que se repite; vacío = otro.
    let mut chosen = use_signal(|| clients.first().map(client_key).unwrap_or_default());
    let mut doc_type = use_signal(|| DocType::Ruc);
    let mut doc_number = use_signal(String::new);
    let mut name = use_signal(String::new);
    let mut withholds = use_signal(|| true);
    let mut concept = use_signal(String::new);
    // `None` = nadie la tocó: vale la del último recibo de ese cliente.
    let mut category = use_signal(|| None::<Option<String>>);
    let mut error = use_signal(|| None::<String>);

    if let Some(CreatedDraft { draft, receivable_id }) = created() {
        let saved = if receivable_id.is_some() {
            "Guardamos lo que te deben (no cuenta como ingreso hasta que te paguen)"
        } else {
            "Guardamos el ingreso"
        };
        return rsx! {
            Drawer { title: "Recibo listo para emitir", onclose,
                p { class: "taxes__lead", "{saved} y el recibo de {draft.client_name} quedó listo: falta emitirlo en tu sesión de SOL." }
                EmitSteps { draft, later: "Después", onclose }
            }
        };
    }

    let client = clients.iter().find(|c| client_key(c) == chosen()).cloned().unwrap_or_else(|| Client {
        doc_type: doc_type(),
        doc_number: (doc_type() != DocType::SinDocumento).then(|| doc_number().trim().to_owned()),
        name: name().trim().to_owned(),
        withholding: doc_type() != DocType::SinDocumento && withholds(),
    });
    let is_new = chosen.read().is_empty();
    let suggested = app.read(|db| rhe::category_for_client(db, Some(&client.name)))?;
    let category_id = category().unwrap_or(suggested);
    let gross = parse_amount(&amount.read());
    let apart = match gross {
        Some(g) => app.read(|db| allocations::preview(db, g, category_id.as_deref(), true))?,
        None => vec![],
    };
    let apart = apart.iter().map(|(name, cents)| format!("{name} {}", pen(*cents))).collect::<Vec<_>>().join(" · ");
    let net_text = |g: Cents| {
        let net = rhe::net_amount(g, client.withholding);
        let verb = if paid() { "Se registra el ingreso por" } else { "Te deben" };
        if client.withholding {
            format!("Retención 8 %: {}. {verb} {}, lo que te depositan.", pen(g - net), pen(net))
        } else {
            format!("Sin retención. {verb} {}.", pen(net))
        }
    };

    let mut options: Vec<(String, String)> = clients.iter().map(|c| (client_key(c), client_option(c))).collect();
    options.push((String::new(), "Otro cliente…".to_owned()));
    let documents = [(DocType::Ruc, "RUC"), (DocType::Dni, "DNI"), (DocType::SinDocumento, "Sin documento (cliente del exterior)")];
    let documents = documents.map(|(d, text)| (d.as_str().to_owned(), text.to_owned())).to_vec();

    let save = {
        let (client, category_id) = (client.clone(), category_id.clone());
        move |e: FormEvent| {
            e.prevent_default();
            let problem = match (gross, day()) {
                (None, _) => Some("Ingresa un monto válido"),
                (_, None) => Some("Ingresa una fecha válida"),
                _ if client.name.is_empty() => Some("Escribe el nombre o la razón social del cliente"),
                _ if concept.read().trim().is_empty() => Some("Escribe el concepto del recibo"),
                _ => None,
            };
            let (Some(gross_amount), Some(day), None) = (gross, day(), problem) else {
                return error.set(problem.map(str::to_owned));
            };
            let new = NewDraft {
                client_doc_type: client.doc_type,
                client_doc_number: client.doc_number.clone(),
                client_name: client.name.clone(),
                description: concept(),
                gross_amount,
                withholding: client.withholding,
                occurred_at: Some(lima_noon(day)),
                category_id: category_id.clone(),
                paid: paid(),
            };
            match app.try_write(|db| rhe::create_draft(db, &new)) {
                Ok(draft) => created.set(Some(draft)),
                Err(e) => error.set(Some(e)),
            }
        }
    };
    rsx! {
        Drawer { title: "Nuevo recibo por honorarios", onclose,
            form { class: "taxes__drawer-form", onsubmit: save,
                div {
                    span { class: "add-movement-drawer__label", "¿Ya te pagaron?" }
                    Segmented {
                        label: "¿Ya te pagaron?",
                        options: vec![(true, "Sí"), (false, "Todavía no")],
                        value: paid(),
                        onchange: move |v| paid.set(v),
                    }
                }
                div {
                    TextField { label: "Honorarios (monto del recibo, en soles)", placeholder: "0.00", autofocus: true, value: amount(), oninput: move |v| amount.set(v) }
                    if let Some(g) = gross {
                        p { class: "add-movement-drawer__hint", "{net_text(g)}" }
                    }
                    if !apart.is_empty() {
                        p { class: "add-movement-drawer__hint",
                            if paid() { "Apartar: " } else { "Cuando te paguen, aparta: " }
                            "{apart}"
                        }
                    }
                }
                DateField { label: if paid() { "Fecha" } else { "¿Cuándo te pagan?" }, value: day(), onchange: move |d| day.set(d) }
                SelectField { label: "Cliente", value: chosen(), options, onchange: move |v| chosen.set(v) }
                if is_new {
                    SelectField {
                        label: "Documento del cliente",
                        value: doc_type().as_str(),
                        options: documents,
                        onchange: move |v: String| if let Some(d) = DocType::parse(&v) { doc_type.set(d) },
                    }
                    if doc_type() != DocType::SinDocumento {
                        TextField {
                            label: if doc_type() == DocType::Ruc { "Número de RUC" } else { "Número de DNI" },
                            placeholder: if doc_type() == DocType::Ruc { "11 dígitos" } else { "8 dígitos" },
                            value: doc_number(),
                            oninput: move |v| doc_number.set(v),
                        }
                    }
                    TextField { label: "Nombre o razón social", value: name(), oninput: move |v| name.set(v) }
                    if doc_type() != DocType::SinDocumento {
                        Checkbox { label: "Te retiene el 8 % (es agente de retención)", checked: withholds(), onchange: move |v| withholds.set(v) }
                    }
                }
                TextField { label: "Concepto del recibo", placeholder: "Ej. DESARROLLO DE SOFTWARE", value: concept(), oninput: move |v| concept.set(v) }
                div {
                    span { class: "add-movement-drawer__label", "Categoría" }
                    CategoryChips { kind: MovementKind::Income, value: category_id, onpick: move |id| category.set(Some(id)) }
                }
                if let Some(e) = error() {
                    p { class: "taxes__error", role: "alert", "{e}" }
                }
                div { class: "taxes__drawer-actions",
                    Button { submit: true, "Guardar" }
                    Button { variant: Variant::Secondary, onclick: move |_| onclose.call(()), "Cancelar" }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use caudal_core::Db;

    #[test]
    fn los_datos_para_sol_van_listos_para_pegar() {
        let db = Db::in_memory().unwrap();
        let new = NewDraft {
            client_doc_type: DocType::Ruc,
            client_doc_number: Some("20111111111".into()),
            client_name: "ACME S.A.C.".into(),
            description: "Desarrollo de software".into(),
            gross_amount: Cents(280_150),
            withholding: true,
            occurred_at: None,
            category_id: None,
            paid: true,
        };
        let draft = rhe::create_draft(&db, &new).unwrap().draft;
        assert_eq!(
            form_fields(&draft).into_iter().map(|(_, v)| v).collect::<Vec<_>>(),
            ["20111111111", "ACME S.A.C.", "Desarrollo de software", "2801.50", "Sí, 8 %"]
        );
        let new = NewDraft { client_doc_type: DocType::SinDocumento, client_doc_number: None, withholding: false, ..new };
        let fields = form_fields(&rhe::create_draft(&db, &new).unwrap().draft);
        assert_eq!((fields[0].0, fields[0].1.as_str()), ("Documento", "Sin documento"));
        assert_eq!(fields[4].1, "No");
    }

    #[test]
    fn el_cliente_se_reconoce_en_la_lista() {
        let c = Client { doc_type: DocType::SinDocumento, doc_number: None, name: "Nube LLC".into(), withholding: false };
        assert_eq!((client_key(&c).as_str(), client_option(&c).as_str()), ("Nube LLC", "Nube LLC · sin documento"));
        let c = Client { doc_type: DocType::Ruc, doc_number: Some("20111111111".into()), name: "ACME".into(), withholding: true };
        assert_eq!(client_option(&c), "ACME · RUC 20111111111 · con retención");
    }
}
