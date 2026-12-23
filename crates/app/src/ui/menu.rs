//! El menú de la app. En macOS, sin él no funcionan copiar ni pegar.

use dioxus::desktop::muda::{Menu, PredefinedMenuItem as Item, Submenu};

pub fn bar() -> Menu {
    let app = Submenu::new("Caudal", true);
    let edit = Submenu::new("Edición", true);
    let window = Submenu::new("Ventana", true);
    let filled = app
        .append_items(&[
            &Item::hide(Some("Ocultar Caudal")),
            &Item::hide_others(Some("Ocultar otras")),
            &Item::show_all(Some("Mostrar todo")),
            &Item::separator(),
            &Item::quit(Some("Salir de Caudal")),
        ])
        .and_then(|()| {
            edit.append_items(&[
                &Item::undo(Some("Deshacer")),
                &Item::redo(Some("Rehacer")),
                &Item::separator(),
                &Item::cut(Some("Cortar")),
                &Item::copy(Some("Copiar")),
                &Item::paste(Some("Pegar")),
                &Item::select_all(Some("Seleccionar todo")),
            ])
        })
        .and_then(|()| {
            window.append_items(&[
                &Item::minimize(Some("Minimizar")),
                &Item::maximize(Some("Ampliar")),
                &Item::fullscreen(Some("Pantalla completa")),
                &Item::separator(),
                &Item::close_window(Some("Cerrar ventana")),
            ])
        });
    let menu = Menu::new();
    if let Err(e) = filled.and_then(|()| menu.append_items(&[&app, &edit, &window])) {
        eprintln!("menú: {e}");
    }
    menu
}
