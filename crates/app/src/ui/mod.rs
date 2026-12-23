//! Interfaz. Cada pantalla vive en `pages`, las piezas comunes en `kit`, y el
//! estado compartido (base, navegación, avisos) en `state`.

pub mod files;
pub mod kit;
pub mod markdown;
mod menu;
pub mod pages;
pub mod pickers;
pub mod shell;
pub mod state;
mod window;
pub mod work;

use dioxus::desktop::Config;
use dioxus::prelude::*;

pub fn launch() {
    let head = format!(
        "<style>{}</style><script>{}</script>",
        include_str!(concat!(env!("OUT_DIR"), "/app.css")),
        include_str!("../../assets/teclas.js"),
    );
    let config = Config::new()
        .with_window(window::builder())
        .with_menu(menu::bar())
        .with_custom_head(head)
        .with_background_color((247, 246, 244, 255))
        .with_disable_context_menu(!cfg!(debug_assertions))
        // Nada de lo que muestra la app (un correo, una nota) puede llevar la
        // ventana a otra página.
        .with_navigation_handler(|url| url.starts_with("dioxus://") || url.starts_with("http://dioxus."));
    LaunchBuilder::desktop().with_cfg(config).launch(Root);
}

#[component]
fn Root() -> Element {
    #[cfg(feature = "e2e")]
    crate::e2e_bridge::use_bridge();
    rsx! { shell::Shell {} }
}
