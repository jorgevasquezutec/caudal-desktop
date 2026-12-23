//! El menú de la app y sus atajos. En macOS, sin él no funcionan copiar ni pegar.

use super::state::{Command, MovementsQuery, Route};
use dioxus::desktop::muda::accelerator::{Accelerator, Code, Modifiers, CMD_OR_CTRL};
use dioxus::desktop::muda::{IsMenuItem, Menu, MenuItem, PredefinedMenuItem as Item, Submenu};
use std::cell::RefCell;

/// Id, texto y atajo (con Comando en macOS, Control en los demás).
type Entry = (&'static str, &'static str, Option<(Modifiers, Code)>);

const NONE: Modifiers = Modifiers::empty();

const FILE: [Entry; 3] = [
    ("nuevo", "Nuevo movimiento…", Some((NONE, Code::KeyN))),
    ("csv", "Exportar movimientos a CSV…", Some((NONE, Code::KeyE))),
    ("pdf", "Exportar movimientos a PDF…", Some((Modifiers::SHIFT, Code::KeyE))),
];
const VIEW: [Entry; 4] = [
    ("barra", "Mostrar u ocultar la barra lateral", Some((Modifiers::ALT, Code::KeyS))),
    ("mes-anterior", "Mes anterior", Some((NONE, Code::BracketLeft))),
    ("mes-siguiente", "Mes siguiente", Some((NONE, Code::BracketRight))),
    ("este-mes", "Este mes", Some((NONE, Code::KeyT))),
];
const GO: [Entry; 14] = [
    ("resumen", "Resumen", Some((NONE, Code::Digit1))),
    ("asistente", "Asistente IA", Some((NONE, Code::Digit2))),
    ("movimientos", "Movimientos", Some((NONE, Code::Digit3))),
    ("por-revisar", "Por revisar", Some((NONE, Code::Digit4))),
    ("por-cobrar", "Por cobrar", Some((NONE, Code::Digit5))),
    ("personas", "Personas", Some((NONE, Code::Digit6))),
    ("apartados", "Apartados", Some((NONE, Code::Digit7))),
    ("recurrentes", "Recurrentes", Some((NONE, Code::Digit8))),
    ("impuestos", "Pagos a cuenta", Some((NONE, Code::Digit9))),
    ("deducciones", "Deducción 3 UIT", None),
    ("conexiones", "Conexiones", None),
    ("reglas", "Categorías y reglas", None),
    ("cuentas", "Cuentas", Some((NONE, Code::Digit0))),
    ("presupuesto", "Presupuesto", None),
];

/// Qué pide cada entrada del menú.
pub fn command(id: &str) -> Option<Command> {
    Some(match id {
        "nuevo" => Command::NewMovement,
        "csv" => Command::ExportCsv,
        "pdf" => Command::ExportPdf,
        "buscar" => Command::Search,
        "barra" => Command::ToggleSidebar,
        "mes-anterior" => Command::PreviousMonth,
        "mes-siguiente" => Command::NextMonth,
        "este-mes" => Command::ThisMonth,
        "resumen" => Command::Go(Route::Dashboard),
        "asistente" => Command::Go(Route::Agents),
        "movimientos" => Command::Go(Route::Movements(MovementsQuery::default())),
        "por-revisar" => Command::Go(Route::Review),
        "por-cobrar" => Command::Go(Route::Receivables),
        "cuentas" => Command::Go(Route::Accounts),
        "presupuesto" => Command::Go(Route::Budgets),
        "personas" => Command::Go(Route::People),
        "apartados" => Command::Go(Route::Allocations),
        "recurrentes" => Command::Go(Route::Recurring),
        "impuestos" => Command::Go(Route::Taxes),
        "deducciones" => Command::Go(Route::Deductions),
        "conexiones" => Command::Go(Route::Inbox),
        "reglas" => Command::Go(Route::Rules),
        "ajustes" => Command::Go(Route::Settings),
        _ => return None,
    })
}

thread_local! {
    /// Lo que solo tiene sentido en algunas pantallas.
    static SOMETIMES: RefCell<Vec<MenuItem>> = const { RefCell::new(vec![]) };
}

/// Apaga lo que en esta pantalla no haría nada.
pub fn follow(route: &Route) {
    let list = matches!(route, Route::Movements(_));
    SOMETIMES.with_borrow(|items| {
        for item in items {
            item.set_enabled(match item.id().0.as_str() {
                "csv" | "pdf" | "buscar" => list,
                _ => list || *route == Route::Dashboard,
            });
        }
    });
}

fn item((id, text, keys): Entry) -> MenuItem {
    let keys = keys.map(|(extra, code)| Accelerator::new(Some(CMD_OR_CTRL | extra), code));
    let item = MenuItem::with_id(id, text, true, keys);
    if matches!(id, "csv" | "pdf" | "buscar" | "mes-anterior" | "mes-siguiente" | "este-mes") {
        SOMETIMES.with_borrow_mut(|items| items.push(item.clone()));
    }
    item
}

fn submenu(title: &str, items: &[&dyn IsMenuItem]) -> Submenu {
    let menu = Submenu::new(title, true);
    if let Err(e) = menu.append_items(items) {
        eprintln!("menú {title}: {e}");
    }
    menu
}

pub fn bar() -> Menu {
    let line = Item::separator;
    let settings = item(("ajustes", "Ajustes…", Some((NONE, Code::Comma))));
    let app = submenu(
        "Caudal",
        &[
            &settings,
            &line(),
            &Item::hide(Some("Ocultar Caudal")),
            &Item::hide_others(Some("Ocultar otras")),
            &Item::show_all(Some("Mostrar todo")),
            &line(),
            &Item::quit(Some("Salir de Caudal")),
        ],
    );
    let [new, csv, pdf] = FILE.map(item);
    let file = submenu("Archivo", &[&new, &line(), &csv, &pdf, &line(), &Item::close_window(Some("Cerrar ventana"))]);
    let search = item(("buscar", "Buscar", Some((NONE, Code::KeyF))));
    let edit = submenu(
        "Edición",
        &[
            &Item::undo(Some("Deshacer")),
            &Item::redo(Some("Rehacer")),
            &line(),
            &Item::cut(Some("Cortar")),
            &Item::copy(Some("Copiar")),
            &Item::paste(Some("Pegar")),
            &Item::select_all(Some("Seleccionar todo")),
            &line(),
            &search,
        ],
    );
    let [sidebar, before, after, now] = VIEW.map(item);
    let view = submenu("Ver", &[&sidebar, &line(), &before, &after, &now, &line(), &Item::fullscreen(Some("Pantalla completa"))]);
    let places = GO.map(item);
    let go = submenu("Ir", &places.iter().map(|i| i as &dyn IsMenuItem).collect::<Vec<_>>());
    let window = submenu("Ventana", &[&Item::minimize(Some("Minimizar")), &Item::maximize(Some("Ampliar"))]);

    let menu = Menu::new();
    if let Err(e) = menu.append_items(&[&app, &file, &edit, &view, &go, &window]) {
        eprintln!("menú: {e}");
    }
    menu
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cada_entrada_hace_algo_y_ningun_atajo_se_repite() {
        let all: Vec<Entry> = FILE.into_iter().chain(VIEW).chain(GO).collect();
        assert!(all.iter().all(|(id, ..)| command(id).is_some()));
        for (i, (id, _, keys)) in all.iter().enumerate() {
            let taken = keys.is_some() && all[..i].iter().any(|(_, _, other)| other == keys);
            assert!(!taken, "el atajo de {id} ya lo usa otra entrada");
        }
    }
}
