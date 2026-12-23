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
pub mod work;

use dioxus::desktop::{Config, LogicalSize, WindowBuilder};
use dioxus::prelude::*;

pub fn launch() {
    let window = WindowBuilder::new()
        .with_title("Caudal")
        .with_inner_size(LogicalSize::new(1280.0, 820.0))
        .with_min_inner_size(LogicalSize::new(900.0, 600.0));
    let head = format!(
        "<style>{}</style><script>{}</script>",
        include_str!(concat!(env!("OUT_DIR"), "/app.css")),
        include_str!("../../assets/teclas.js"),
    );
    let config = Config::new()
        .with_window(window)
        .with_menu(menu::bar())
        .with_custom_head(head)
        .with_background_color((249, 249, 247, 255))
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
