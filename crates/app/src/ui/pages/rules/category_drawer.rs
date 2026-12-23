use crate::ui::kit::{Button, Drawer, Segmented, SelectField, TextField, Variant};
use crate::ui::state::use_app;
use caudal_core::models::{Category, DeductionConcept, MovementKind};
use caudal_core::services::categories;
use dioxus::prelude::*;

/// Conceptos de la deducción de 3 UIT, con la parte del gasto que se deduce.
pub fn concept_label(concept: DeductionConcept) -> &'static str {
    match concept {
        DeductionConcept::RestaurantesHoteles => "Restaurantes, bares y hoteles (15 %)",
        DeductionConcept::ServiciosMedicos => "Servicios médicos y odontológicos (30 %)",
        DeductionConcept::ServiciosProfesionales => "Servicios profesionales y oficios (30 %)",
        DeductionConcept::Alquiler => "Alquiler de inmuebles (30 %)",
        DeductionConcept::EssaludHogar => "EsSalud de trabajadores del hogar (100 %)",
    }
}

/// Crea una categoría, o cambia el nombre y la deducción de `category`.
#[component]
pub fn CategoryDrawer(category: Option<Category>, onclose: EventHandler<()>) -> Element {
    let app = use_app();
    let mut kind = use_signal(|| category.as_ref().map_or(MovementKind::Expense, |c| c.kind));
    let mut name = use_signal(|| category.as_ref().map(|c| c.name.clone()).unwrap_or_default());
    let mut concept = use_signal(|| category.as_ref().and_then(|c| c.deduction_concept));
    let mut error = use_signal(|| None::<String>);

    let title = if category.is_some() { "Editar categoría" } else { "Nueva categoría" };
    let id = category.map(|c| c.id);
    let is_new = id.is_none();
    let mut options = vec![(String::new(), "No es deducible".to_owned())];
    options.extend(DeductionConcept::ALL.iter().map(|c| (c.as_str().to_owned(), concept_label(*c).to_owned())));

    let save = move |e: FormEvent| {
        e.prevent_default();
        if name.read().trim().is_empty() {
            return error.set(Some("Ingresa un nombre".into()));
        }
        let concept = concept().filter(|_| kind() == MovementKind::Expense);
        let saved = app.try_write(|db| {
            db.tx(|| {
                let c = match &id {
                    Some(id) => categories::rename(db, id, &name.read())?,
                    None => categories::create(db, &name.read(), kind())?,
                };
                categories::set_deduction(db, &c.id, concept)
            })
        });
        match saved {
            Ok(_) => onclose.call(()),
            Err(e) => error.set(Some(e)),
        }
    };
    rsx! {
        Drawer { title, onclose,
            form { style: "display:contents", onsubmit: save,
                // El tipo no se cambia después: sus movimientos ya dependen de él.
                if is_new {
                    Segmented {
                        label: "Tipo",
                        options: vec![(MovementKind::Expense, "Gasto"), (MovementKind::Income, "Ingreso")],
                        value: kind(),
                        onchange: move |k| kind.set(k),
                    }
                }
                TextField { label: "Nombre", placeholder: "Ej. Alimentos", autofocus: true, value: name(), oninput: move |v| name.set(v) }
                if kind() == MovementKind::Expense {
                    div {
                        SelectField {
                            label: "Deducción de impuestos",
                            value: concept().map(|c| c.as_str().to_owned()).unwrap_or_default(),
                            options,
                            onchange: move |v: String| concept.set(DeductionConcept::parse(&v)),
                        }
                        p { class: "category-drawer__hint",
                            "Si estos gastos cuentan para la deducción de 3 UIT. Nada se asume por el nombre: «Salud» puede ser una consulta médica (deducible) o una compra en farmacia (no lo es)."
                        }
                    }
                }
                if let Some(e) = error() {
                    p { class: "category-drawer__error", role: "alert", "{e}" }
                }
                div { class: "form__actions",
                    Button { variant: Variant::Secondary, onclick: move |_| onclose.call(()), "Cancelar" }
                    Button { submit: true, "Guardar" }
                }
            }
        }
    }
}
