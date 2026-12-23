//! La ayuda de los atajos. Los atienden cada fila (`table`) y `teclas.js`.

use crate::ui::kit::Popover;
use dioxus::prelude::*;

const SHORTCUTS: [(&str, &str); 8] = [
    ("↑ ↓  j k", "Moverte entre movimientos"),
    ("Enter", "Abrir el movimiento"),
    ("x", "Seleccionar o quitar"),
    ("c", "Cambiar categoría"),
    ("r", "Marcar como revisado"),
    ("e", "No contabilizar o volver a contar"),
    ("/", "Buscar"),
    ("Esc", "Quitar la selección"),
];

#[component]
pub fn ShortcutsHelp() -> Element {
    let mut open = use_signal(|| false);
    rsx! {
        span { class: "popover__anchor",
            button {
                r#type: "button",
                class: "shortcuts-help__trigger",
                aria_haspopup: "dialog",
                aria_expanded: open(),
                onclick: move |_| open.toggle(),
                "Atajos"
            }
            if open() {
                Popover { label: "Atajos de teclado", align_end: true, onclose: move |_| open.set(false),
                    dl { class: "shortcuts-help__list",
                        for (keys, what) in SHORTCUTS {
                            div { key: "{keys}", class: "shortcuts-help__row",
                                dt { kbd { class: "shortcuts-help__kbd", "{keys}" } }
                                dd { "{what}" }
                            }
                        }
                    }
                }
            }
        }
    }
}
