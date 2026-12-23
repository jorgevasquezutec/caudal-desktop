//! Conexiones: por dónde entran los movimientos. Lo que propuso el agente, lo
//! que falta interpretar, los archivos y los buzones de correo.

mod documents;
mod files;
mod mail;
mod proposals;

use crate::ui::kit::PageHead;
use dioxus::prelude::*;

#[component]
pub fn Inbox() -> Element {
    rsx! {
        div { class: "gmail__page",
            PageHead {
                title: "Conexiones",
                lead: "Trae tus movimientos desde tus archivos y correos. Se leen en esta computadora; solo lo que Caudal no entienda pasa a tu agente, si tú quieres.",
            }
            proposals::Proposals {}
            documents::Waiting {}
            files::Files {}
            mail::Mail {}
            documents::Ignored {}
        }
    }
}
