//! Conexiones: por dónde entran los movimientos. Lo que propuso el agente, lo
//! que falta interpretar, los archivos y los buzones de correo.

mod documents;
mod files;
mod mail;
mod proposals;
mod sheet;

use crate::ui::kit::Screen;
use dioxus::prelude::*;

#[component]
pub fn Inbox() -> Element {
    rsx! {
        Screen {
            title: "Conexiones",
            lead: "Trae tus movimientos desde tus archivos y correos. Se leen en esta computadora; solo lo que Caudal no entienda pasa a tu agente, si tú quieres.",
            narrow: true,
            proposals::Proposals {}
            documents::Waiting {}
            files::Files {}
            mail::Mail {}
            documents::Ignored {}
        }
    }
}
