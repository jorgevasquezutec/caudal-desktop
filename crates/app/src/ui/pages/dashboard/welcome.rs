//! La primera vez, cuando todavía no hay ningún movimiento: por dónde empezar.

use crate::ui::kit::{Button, Card, Variant};
use crate::ui::state::{use_app, Route};
use caudal_core::services::accounts;
use caudal_core::services::movements::{self, Filter};
use dioxus::prelude::*;

#[component]
pub fn Welcome() -> Element {
    let app = use_app();
    if app.read(|db| movements::count(db, &Filter::default()))? > 0 {
        return rsx! {};
    }
    let counted = !app.read(accounts::list)?.is_empty();
    let note = move |_| {
        let mut adding = app.adding;
        adding.set(app.peek(|db| Ok(db.today())));
    };
    rsx! {
        div { class: "dashboard__wide",
            Card { title: "Para empezar",
                ol { class: "welcome__steps",
                    li {
                        div {
                            strong { "Di cuánto tienes" }
                            p { "Tu cuenta del banco, tu efectivo o tu tarjeta, con el saldo de hoy." }
                        }
                        if counted {
                            span { class: "welcome__done", "Listo" }
                        } else {
                            Button { variant: Variant::Secondary, onclick: move |_| app.go(Route::Accounts), "Agregar una cuenta" }
                        }
                    }
                    li {
                        div {
                            strong { "Trae tus movimientos" }
                            p { "Sube el estado de cuenta en PDF o el CSV que descargas de la web de tu banco. Conectar tu correo es opcional." }
                        }
                        Button { onclick: move |_| app.go(Route::Inbox), "Subir archivos" }
                    }
                    li {
                        div {
                            strong { "O anota el primero" }
                            p { "Un gasto o un ingreso, a mano. También puedes decírselo al asistente." }
                        }
                        Button { variant: Variant::Secondary, onclick: note, "Anotar un movimiento" }
                    }
                }
            }
        }
    }
}
