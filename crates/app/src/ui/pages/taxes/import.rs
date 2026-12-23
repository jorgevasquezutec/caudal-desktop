//! Traer de SUNAT lo que el usuario copia de su propia sesión.

use super::{visit, SOL};
use crate::ui::files::pick;
use crate::ui::kit::{Button, Drawer, Segmented, Variant};
use crate::ui::state::use_app;
use caudal_core::dates::MONTHS;
use caudal_core::services::rhe::{self, Imported};
use caudal_core::services::taxes::{self, PaymentsImported};
use dioxus::prelude::*;

const EXTENSIONS: [&str; 4] = ["html", "htm", "txt", "tsv"];

#[derive(Clone, Copy, PartialEq)]
enum What {
    Receipts,
    Payments,
}

/// "1 recibo nuevo", "2 recibos nuevos".
fn count(n: usize, one: &str, many: &str) -> Option<String> {
    (n > 0).then(|| format!("{n} {}", if n == 1 { one } else { many }))
}

/// Una línea por cada cosa que pasó.
fn receipts_result(r: &Imported) -> Vec<String> {
    let mut lines = vec![];
    let saved = [
        count(r.created, "recibo nuevo", "recibos nuevos"),
        count(r.updated, "recibo que ya estaba", "recibos que ya estaban"),
    ];
    let saved: Vec<String> = saved.into_iter().flatten().collect();
    if !saved.is_empty() {
        lines.push(format!("{}.", saved.join(" y ")));
    }
    let c = &r.reconciled;
    lines.extend(
        [
            count(c.linked, "se unió a un ingreso que ya tenías.", "se unieron a ingresos que ya tenías."),
            count(c.receivables, "quedó en Por cobrar: aún no vemos su pago.", "quedaron en Por cobrar: aún no vemos sus pagos."),
            count(r.unsettled, "es antiguo y no tiene su ingreso: dinos abajo si ya te lo pagaron.", "son antiguos y no tienen su ingreso: dinos abajo si ya te los pagaron."),
            count(c.movements_excluded, "ingreso dejó de contar porque su recibo se anuló.", "ingresos dejaron de contar porque sus recibos se anularon."),
        ]
        .into_iter()
        .flatten(),
    );
    lines
}

fn payments_result(r: &PaymentsImported) -> Vec<String> {
    let months: Vec<String> = r.periods.iter().map(|p| format!("{} {}", MONTHS[p.month as usize - 1], p.year)).collect();
    let saved = count(r.imported, "pago leído", "pagos leídos");
    saved.map(|n| format!("{n}: {}. Revisa que los meses y montos coincidan.", months.join(", "))).into_iter().collect()
}

/// Las páginas de SUNAT guardadas vienen en Latin-1, donde cada byte es su letra.
fn decode(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap_or_else(|e| e.into_bytes().into_iter().map(char::from).collect())
}

#[component]
pub fn Import(onclose: EventHandler<()>) -> Element {
    let app = use_app();
    let mut what = use_signal(|| What::Receipts);
    let mut text = use_signal(String::new);
    let mut error = use_signal(|| None::<String>);
    // Qué se guardó y qué no se pudo leer.
    let mut result = use_signal(|| None::<(Vec<String>, Vec<String>)>);

    let mut read = move |content: String| {
        let done = app.try_write(|db| {
            Ok(match what() {
                What::Receipts => rhe::import(db, &content).map(|r| (receipts_result(&r), r.warnings))?,
                What::Payments => taxes::import_payments(db, &content).map(|r| (payments_result(&r), r.warnings))?,
            })
        });
        match done {
            Ok(r) => {
                result.set(Some(r));
                error.set(None);
                text.set(String::new());
            }
            Err(e) => {
                result.set(None);
                error.set(Some(e));
            }
        }
    };
    let from_files = move |_| async move {
        let mut content = String::new();
        for path in pick("Página o texto de SUNAT", &EXTENSIONS).await {
            match std::fs::read(&path) {
                Ok(bytes) => content += &(decode(bytes) + "\n"),
                Err(e) => return error.set(Some(format!("No se pudo leer {}: {e}", path.display()))),
            }
        }
        if !content.is_empty() {
            read(content);
        }
    };
    let steps = match what() {
        What::Receipts => "busca tus recibos en «Consulta de Recibos por Honorarios Electrónicos» (SEE - Emisor)",
        What::Payments => "abre la consulta de tus declaraciones y pagos",
    };
    rsx! {
        Drawer { title: "Traer de SUNAT", onclose, wide: true,
            form {
                class: "taxes__drawer-form",
                onsubmit: move |e| {
                    e.prevent_default();
                    let content = text();
                    read(content);
                },
                Segmented {
                    label: "Qué vas a traer",
                    options: vec![(What::Receipts, "Recibos emitidos"), (What::Payments, "Pagos hechos")],
                    value: what(),
                    onchange: move |w| {
                        what.set(w);
                        error.set(None);
                        result.set(None);
                    },
                }
                ol { class: "taxes__steps",
                    li {
                        "Entra a SOL y {steps}. "
                        Button { variant: Variant::Link, onclick: move |_| visit(app, SOL), "Abrir SOL" }
                    }
                    li { "Selecciona la tabla completa, con sus títulos, y cópiala." }
                    li { "Pégala aquí. Si tiene varias páginas, repite con cada una: nada se duplica." }
                }
                textarea {
                    class: "text-field__field taxes__paste",
                    rows: 8,
                    aria_label: "Lo que copiaste de SUNAT",
                    placeholder: "Pega aquí la tabla",
                    value: "{text}",
                    oninput: move |e| text.set(e.value()),
                }
                p { class: "taxes__note", "También sirve la página guardada como archivo HTML o texto. Caudal nunca te pide tu Clave SOL." }
                if let Some(e) = error() {
                    p { class: "taxes__error", role: "alert", "{e}" }
                }
                if let Some((saved, warnings)) = result() {
                    div { class: "taxes__result", role: "status",
                        if saved.is_empty() {
                            p { "No se guardó nada." }
                        }
                        for line in saved {
                            p { key: "{line}", "{line}" }
                        }
                        if !warnings.is_empty() {
                            p { class: "taxes__result-title", "Para revisar" }
                            ul {
                                for (i, w) in warnings.iter().enumerate() {
                                    li { key: "{i}", "{w}" }
                                }
                            }
                        }
                    }
                }
                div { class: "taxes__drawer-actions",
                    Button { submit: true, disabled: text.read().trim().is_empty(), "Importar" }
                    Button { variant: Variant::Secondary, onclick: from_files, "Elegir archivo" }
                    Button { variant: Variant::Secondary, onclick: move |_| onclose.call(()), "Cerrar" }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use caudal_core::services::rhe::Reconciled;

    #[test]
    fn cuenta_lo_que_paso_con_los_recibos() {
        let reconciled = Reconciled { linked: 1, receivables: 2, ..Default::default() };
        let r = Imported { created: 3, updated: 1, reconciled, unsettled: 1, warnings: vec![] };
        assert_eq!(
            receipts_result(&r),
            [
                "3 recibos nuevos y 1 recibo que ya estaba.",
                "1 se unió a un ingreso que ya tenías.",
                "2 quedaron en Por cobrar: aún no vemos sus pagos.",
                "1 es antiguo y no tiene su ingreso: dinos abajo si ya te lo pagaron.",
            ]
        );
        assert!(receipts_result(&Imported::default()).is_empty());
    }

    #[test]
    fn lee_archivos_en_utf8_o_latin1() {
        assert_eq!(decode("PEÑA".into()), "PEÑA");
        assert_eq!(decode(vec![b'P', b'E', 0xD1, b'A']), "PEÑA");
    }
}
