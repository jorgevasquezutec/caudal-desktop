//! Subir archivos: se eligen o se sueltan encima.

use super::sheet::SheetForm;
use crate::jobs::{self, files::{self, Added, FileResult, Outcome, Sheet}};
use crate::ui::files::pick;
use crate::ui::kit::{cx, Button, Card, TextField, Variant};
use crate::ui::state::{use_app, Route};
use crate::ui::work::use_work;
use caudal_core::dates::{short_date, Period};
use caudal_core::models::ExclusionReason;
use caudal_core::money::{format_money, Cents, Currency};
use caudal_core::services::statement_import::{self, Alike, Summary};
use dioxus::html::HasFileData;
use dioxus::prelude::*;
use std::path::PathBuf;

#[component]
pub fn Files() -> Element {
    let app = use_app();
    let work = use_work();
    let mut results = use_signal(Vec::<FileResult>::new);
    let mut busy = use_signal(|| false);
    let mut adding = use_signal(|| false);
    let mut added = use_signal(|| None::<Added>);
    let mut over = use_signal(|| false);
    let read = move |paths: Vec<PathBuf>| async move {
        if paths.is_empty() || busy() || adding() {
            return;
        }
        busy.set(true);
        added.set(None);
        let dir = app.data_dir();
        match jobs::run(move |db| async move { Ok(files::read(&db, &dir, paths)) }).await {
            Ok(list) => results.set(list),
            Err(e) => app.error(e),
        }
        busy.set(false);
        app.refresh();
        work.interpret_if_asked();
    };
    let missing = use_memo(move || results.read().iter().any(|r| has_new(&r.outcome)));
    let add = move || async move {
        if adding() || busy() {
            return;
        }
        adding.set(true);
        let (rows, list): (Vec<_>, Vec<_>) = results
            .read()
            .iter()
            .enumerate()
            .filter(|(_, r)| has_new(&r.outcome))
            .filter_map(|(i, r)| Some((i, (r.path.clone(), r.outcome.clone().ok()?))))
            .unzip();
        let dir = app.data_dir();
        match jobs::run(move |db| async move { Ok(files::import_statements(&db, &dir, list)) }).await {
            Ok(done) => {
                let mut sum = Added { total: 0, excluded: 0 };
                for (i, one) in rows.into_iter().zip(done) {
                    if let Ok(one) = &one {
                        sum.total += one.total;
                        sum.excluded += one.excluded;
                    }
                    if let Some(r) = results.write().get_mut(i) {
                        r.name = title(r);
                        r.outcome = one.map(|one| Outcome::Imported(one.total));
                    }
                }
                added.set((sum.total > 0).then_some(sum));
            }
            Err(e) => app.error(e),
        }
        adding.set(false);
        app.refresh();
    };
    // "Es otro pago" cambia lo que se agregaría: se vuelve a cruzar.
    let separate = use_callback(move |(path, row, apart): (PathBuf, usize, bool)| {
        let found = results.read().iter().find(|r| r.path == path).and_then(|r| r.outcome.as_ref().ok()?.found().cloned());
        let Some(mut found) = found else { return };
        if apart {
            found.separate.insert(row);
        } else {
            found.separate.remove(&row);
        }
        let Some(summary) = app.peek(|db| statement_import::preview(db, &found.statement, &found.separate)) else { return };
        found.summary = summary;
        if let Some(shown) = results.write().iter_mut().find(|r| r.path == path).and_then(|r| r.outcome.as_mut().ok()?.found_mut()) {
            *shown = found;
        }
    });
    let put = use_callback(move |(path, outcome): (PathBuf, Result<Outcome, String>)| {
        if let Some(r) = results.write().iter_mut().find(|r| r.path == path) {
            r.outcome = outcome;
        }
    });
    let edit = use_callback(move |(path, mut sheet): (PathBuf, Sheet)| {
        app.peek(|db| {
            sheet.refresh(db);
            Ok(())
        });
        put.call((path, Ok(Outcome::Table(Box::new(sheet)))));
    });
    let hand_over = use_callback(move |path: PathBuf| {
        let dir = app.data_dir();
        let done = app.peek(|db| Ok(files::leave_to_agent(db, &dir, &path)));
        if let Some(outcome) = done {
            put.call((path, outcome));
            app.refresh();
            work.interpret_if_asked();
        }
    });
    rsx! {
        Card { title: "Archivos",
            div { class: "gmail__card",
                div {
                    class: cx(&[("gmail__card inbox__drop", true), ("inbox__drop-over", over())]),
                    ondragover: move |e| {
                        e.prevent_default();
                        over.set(true);
                    },
                    ondragleave: move |_| over.set(false),
                    ondrop: move |e| {
                        e.prevent_default();
                        over.set(false);
                        read(e.files().iter().map(|f| f.path()).collect())
                    },
                    p { class: "gmail__lead", "Estados de cuenta en PDF, el CSV que descargas de la web de tu banco, correos guardados (.eml) y fotos de recibos. Puedes soltarlos aquí." }
                    p { class: "gmail__lead", "Lo que pagas o recibes por Yape no llega por correo. Sube el PDF mensual de tu cuenta de ahorros BCP o Interbank, o el CSV de cualquier banco, y Caudal agrega solo lo que falta: lo que ya anotaste o llegó por correo no se repite." }
                    div { class: "gmail__actions",
                        Button { variant: if missing() { Variant::Secondary } else { Variant::Primary }, loading: busy(), onclick: move |_| async move { read(pick("Estados de cuenta y recibos", &files::EXTENSIONS).await).await }, "Elegir archivos" }
                        if missing() {
                            Button { loading: adding(), onclick: move |_| add(), "Agregar a Caudal" }
                        }
                    }
                }
                ul { class: "gmail__statement-list", role: "status", aria_label: "Resultado de tus archivos",
                    for r in results.read().iter().cloned() {
                        li { key: "{r.path.display()}", class: "gmail__statement-item",
                            span { class: "inbox__title", title: "{r.path.display()}",
                                {title(&r)}
                            }
                            match r.outcome {
                                Err(e) => rsx! { span { class: "gmail__summary-alert", "{e}" } },
                                Ok(Outcome::Imported(0)) => rsx! { span { class: "gmail__summary-created", "Se guardó su saldo en Cuentas" } },
                                Ok(Outcome::Imported(1)) => rsx! { span { class: "gmail__summary-created", "Se agregó 1 movimiento" } },
                                Ok(Outcome::Imported(n)) => rsx! { span { class: "gmail__summary-created", "Se agregaron {n} movimientos" } },
                                Ok(Outcome::Repeated) => rsx! { span { class: "gmail__summary-notice", "Ya lo habías subido: no había nada nuevo" } },
                                Ok(Outcome::Waiting) => rsx! { span { class: "gmail__summary-notice", "Quedó para tu agente, arriba" } },
                                Ok(Outcome::Table(sheet)) => rsx! {
                                    SheetForm {
                                        sheet: (*sheet).clone(),
                                        onchange: {
                                            let path = r.path.clone();
                                            move |s| edit.call((path.clone(), s))
                                        },
                                        onagent: {
                                            let path = r.path.clone();
                                            move |()| hand_over.call(path.clone())
                                        },
                                    }
                                    match sheet.found {
                                        Ok(found) => rsx! {
                                            Statement {
                                                summary: found.summary,
                                                separate: found.separate.iter().copied().collect::<Vec<_>>(),
                                                onseparate: {
                                                    let path = r.path.clone();
                                                    move |(row, apart)| separate.call((path.clone(), row, apart))
                                                },
                                            }
                                        },
                                        Err(e) if sheet.reading.is_ok() => rsx! { span { class: "gmail__summary-notice", "{e}." } },
                                        Err(_) => rsx! {},
                                    }
                                },
                                Ok(Outcome::Statement(found)) => rsx! {
                                    Statement {
                                        summary: found.summary,
                                        separate: found.separate.iter().copied().collect::<Vec<_>>(),
                                        onseparate: {
                                            let path = r.path.clone();
                                            move |(row, apart)| separate.call((path.clone(), row, apart))
                                        },
                                    }
                                },
                            }
                        }
                    }
                }
                if let Some(sum) = added() {
                    p { class: "gmail__summary-notice", role: "status",
                        {done_text(sum)}
                        " Lo nuevo queda en "
                        Button { variant: Variant::Link, onclick: move |_| app.go(Route::Review), "Por revisar" }
                        ", para que decidas si un ingreso es tuyo o un reembolso."
                    }
                }
                Password {}
            }
        }
    }
}

/// Un estado o una tabla con algo que Caudal todavía no tiene.
fn has_new(outcome: &Result<Outcome, String>) -> bool {
    outcome.as_ref().ok().and_then(Outcome::found).is_some_and(|f| f.summary.created + f.summary.created_excluded > 0 || !f.summary.balance_known)
}

/// "Interbank · Enero 2026" dice más que el nombre que el banco le puso al archivo.
fn title(r: &FileResult) -> String {
    match &r.outcome {
        Ok(Outcome::Statement(found)) => {
            format!("{} · {}", found.summary.bank.name(), Period::of_date(found.summary.period_end).label())
        }
        _ => r.name.clone(),
    }
}

fn done_text(sum: Added) -> String {
    let counted = sum.total.saturating_sub(sum.excluded);
    let movements = if counted == 1 { "1 movimiento agregado".to_owned() } else { format!("{counted} movimientos agregados") };
    match sum.excluded {
        0 => format!("Listo: {movements}."),
        n => format!("Listo: {movements} y {n} fuera de los totales."),
    }
}

/// Qué agregaría un estado de ahorros, antes de agregarlo.
#[component]
fn Statement(summary: Summary, separate: Vec<usize>, onseparate: EventHandler<(usize, bool)>) -> Element {
    let s = summary;
    let new = s.created + s.created_excluded;
    let money = |c: Cents| format_money(s.currency, c);
    rsx! {
        span { class: "gmail__connection-meta",
            "{s.bank.name()} {s.account} · del {short_date(s.period_start)} al {short_date(s.period_end)} · {s.lines} operaciones"
        }
        if s.fees > 0 {
            span { class: "gmail__connection-meta",
                if s.fees == 1 { "1 cobro del banco (ITF o mantenimiento): {money(s.fee_total)}." } else { "{s.fees} cobros del banco (ITF y mantenimiento), que se juntan en uno: {money(s.fee_total)}." }
            }
        }
        if !s.alike.is_empty() {
            AlikeLines { lines: s.alike.clone(), currency: s.currency, separate, onseparate }
        }
        if new == 0 {
            span { class: "gmail__summary-notice", "Todo lo de este estado ya está en Caudal." }
            if let Some(closing) = s.closing.filter(|_| !s.balance_known) {
                span { class: "gmail__connection-meta", "Falta guardar su saldo al {short_date(s.period_end)}: {money(closing)}." }
            }
        } else {
            span { class: "gmail__summary-notice",
                match s.existing {
                    0 => String::new(),
                    1 => "1 ya está en Caudal. ".to_owned(),
                    n => format!("{n} ya están en Caudal. "),
                }
                if new == 1 { "Falta 1: " } else { "Faltan {new}: " }
                "{money(s.new_expenses)} en gastos y {money(s.new_incomes)} en ingresos."
            }
            if s.created_excluded > 0 {
                span { class: "gmail__connection-meta", 
                    if s.created_excluded == 1 { "1 se agrega sin contabilizar" } else { "{s.created_excluded} se agregan sin contabilizar" }
                    ": pagos de tu tarjeta o pases entre tus cuentas."
                 }
            }
            details {
                summary { "Ver lo que falta" }
                ul { class: "gmail__own-examples",
                    for (i, l) in s.new_lines.iter().enumerate() {
                        li { key: "{i}",
                            span { "{short_date(l.date)}" }
                            span { title: "{l.description}",
                                "{l.description}"
                                match l.excluded_reason {
                                    Some(ExclusionReason::CardPayment) => " (pago de tarjeta)",
                                    Some(ExclusionReason::OwnTransfer) => " (entre tus cuentas)",
                                    None => "",
                                }
                            }
                            span { "{money(l.amount)}" }
                        }
                    }
                }
            }
        }
    }
}

/// Se dieron por ya anotadas solo por el monto y la fecha: la persona puede decir que no.
#[component]
fn AlikeLines(lines: Vec<Alike>, currency: Currency, separate: Vec<usize>, onseparate: EventHandler<(usize, bool)>) -> Element {
    let n = lines.len();
    rsx! {
        details { open: true,
            summary {
                if n == 1 { "1 coincide en monto y fecha, pero con otro nombre" } else { "{n} coinciden en monto y fecha, pero con otro nombre" }
            }
            p { class: "gmail__connection-meta", "Se toman como el mismo pago. Marca los que sean otro, para agregarlos." }
            ul { class: "inbox__alike",
                for l in lines {
                    li { key: "{l.row}",
                        label {
                            input {
                                r#type: "checkbox",
                                checked: separate.contains(&l.row),
                                aria_label: "«{l.description}» es otro pago",
                                onchange: move |e| onseparate.call((l.row, e.checked())),
                            }
                            span { class: "inbox__alike-names",
                                span { "{short_date(l.date)} · {l.description}" }
                                span { class: "gmail__connection-meta", "En Caudal: {short_date(l.noted_on)} · {l.noted_as}" }
                            }
                            span { "{format_money(currency, l.amount)}" }
                        }
                    }
                }
            }
        }
    }
}

/// Los bancos cierran sus PDF con el documento de identidad.
#[component]
fn Password() -> Element {
    let app = use_app();
    let saved = app.read(|db| db.setting::<bool>(jobs::HAS_STATEMENT_SECRET))?.unwrap_or_default();
    let mut editing = use_signal(|| false);
    let mut value = use_signal(String::new);
    let mut save = move |text: String| {
        let done = app.peek(|db| Ok(jobs::set_statement_secret(db, &text)));
        app.refresh();
        match done {
            Some(Ok(())) => {
                editing.set(false);
                value.set(String::new());
                app.notify(if text.is_empty() { "Clave borrada" } else { "Clave guardada en tu llavero" });
            }
            Some(Err(e)) => app.error(e),
            None => {}
        }
    };
    if saved && !editing() {
        return rsx! {
            div { class: "gmail__dni-configured-row",
                p { class: "gmail__dni-configured", "Clave de los PDF guardada" }
                div { class: "gmail__actions",
                    Button { variant: Variant::Link, onclick: move |_| editing.set(true), "Cambiar la clave" }
                    Button { variant: Variant::DangerLink, onclick: move |_| save(String::new()), "Borrar la clave" }
                }
            }
        };
    }
    rsx! {
        form {
            class: "gmail__dni-form",
            onsubmit: move |e| {
                e.prevent_default();
                let text = value.read().trim().to_owned();
                if !text.is_empty() {
                    save(text);
                }
            },
            TextField {
                label: "Clave de tus estados de cuenta en PDF",
                kind: "password",
                value: value(),
                oninput: move |v| value.set(v),
                hint: "Suele ser tu número de DNI. Si tus bancos usan claves distintas, escríbelas separadas por un espacio. Se guardan en el llavero de tu sistema y solo se usan para abrir los PDF.",
            }
            Button { variant: Variant::Secondary, submit: true, disabled: value.read().trim().is_empty(), "Guardar clave" }
        }
    }
}
