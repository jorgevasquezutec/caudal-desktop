//! Estado compartido de la interfaz.
//!
//! Las pantallas no guardan copias de los datos: los leen de SQLite al dibujar
//! con `app.read(..)`. Cuando algo cambia (`app.write(..)`, o el agente desde
//! otro proceso) sube `revision` y todo lo que leyó se vuelve a dibujar.

use caudal_core::dates::Period;
use caudal_core::models::MovementKind;
use caudal_core::money::Currency;
use caudal_core::services::backup::Unpacked;
use caudal_core::services::movements::Pick;
use caudal_core::{Db, Result};
use chrono::NaiveDate;
use dioxus::core::ScopeId;
use dioxus::prelude::*;
use std::path::PathBuf;
use std::rc::Rc;

/// Pantallas de la app.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Route {
    #[default]
    Dashboard,
    Movements(MovementsQuery),
    Review,
    Accounts,
    Budgets,
    People,
    Receivables,
    Allocations,
    Taxes,
    Deductions,
    /// Buzones, archivos y documentos por interpretar.
    Inbox,
    Rules,
    Recurring,
    Agents,
    Settings,
}

/// Con qué filtros se abre Movimientos cuando se llega desde otra pantalla.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MovementsQuery {
    /// `None` = el mes actual.
    pub range: Option<Range>,
    pub kind: Option<MovementKind>,
    pub currency: Option<Currency>,
    pub category: Option<Pick>,
    pub tag: Option<Pick>,
    pub provider: Option<Pick>,
    pub account: Option<Pick>,
    pub excluded: Option<bool>,
    pub search: String,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Range {
    Month(Period),
    Days(NaiveDate, NaiveDate),
    All,
}

/// Lo que se pide desde el menú de la app o con su atajo.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    Go(Route),
    NewMovement,
    ExportCsv,
    ExportPdf,
    Search,
    ToggleSidebar,
    PreviousMonth,
    NextMonth,
    ThisMonth,
}

/// Algo que hacer más tarde. No es un `Callback` a propósito: esos mueren con el
/// componente que los creó, y un "Deshacer" sigue a la vista después.
pub type Action = Rc<dyn Fn()>;

#[derive(Clone)]
pub struct Notice {
    pub id: u64,
    pub text: String,
    pub error: bool,
    /// Texto del botón y qué hace ("Deshacer").
    pub action: Option<(String, Action)>,
}

#[derive(Clone)]
pub struct Confirm {
    pub title: String,
    pub message: String,
    /// Texto del botón que confirma: "Borrar", "Desconectar".
    pub action: String,
    pub on_confirm: Action,
}

/// Se copia libremente: por dentro son señales que viven lo que la ventana.
#[derive(Clone, Copy, PartialEq)]
pub struct App {
    db: CopyValue<Db>,
    data_dir: CopyValue<PathBuf>,
    revision: Signal<u64>,
    pub route: Signal<Route>,
    pub notice: Signal<Option<Notice>>,
    pub confirm: Signal<Option<Confirm>>,
    /// Fecha con la que se abre «Nuevo movimiento», si está abierto.
    pub adding: Signal<Option<NaiveDate>>,
    /// Hay algo escrito en el panel de detalle que todavía no se guarda.
    pub unsaved: Signal<bool>,
    /// Lo último que se pidió desde el menú, con su número de pedido.
    command: Signal<Option<(u64, Command)>>,
    /// Cuántos formularios o preguntas tapan la ventana.
    pub sheets: Signal<usize>,
    next_id: CopyValue<u64>,
}

impl App {
    /// Llamar solo desde el componente raíz, dentro de `use_context_provider`.
    pub fn new(db: Db, data_dir: PathBuf) -> Self {
        Self {
            db: CopyValue::new_in_scope(db, ScopeId::ROOT),
            data_dir: CopyValue::new_in_scope(data_dir, ScopeId::ROOT),
            revision: Signal::new_in_scope(0, ScopeId::ROOT),
            route: Signal::new_in_scope(Route::default(), ScopeId::ROOT),
            notice: Signal::new_in_scope(None, ScopeId::ROOT),
            confirm: Signal::new_in_scope(None, ScopeId::ROOT),
            adding: Signal::new_in_scope(None, ScopeId::ROOT),
            unsaved: Signal::new_in_scope(false, ScopeId::ROOT),
            command: Signal::new_in_scope(None, ScopeId::ROOT),
            sheets: Signal::new_in_scope(0, ScopeId::ROOT),
            next_id: CopyValue::new_in_scope(0, ScopeId::ROOT),
        }
    }

    pub fn data_dir(&self) -> PathBuf {
        self.data_dir.read().clone()
    }

    /// Lee para dibujar: el componente se redibuja cuando cambien los datos.
    /// Con `?` el error se muestra en lugar de la pantalla.
    pub fn read<T>(&self, f: impl FnOnce(&Db) -> Result<T>) -> Result<T> {
        let _ = self.revision.read();
        f(&self.db.read())
    }

    /// Lee en respuesta a un clic, sin suscribirse. Si falla, avisa y da `None`.
    pub fn peek<T>(&self, f: impl FnOnce(&Db) -> Result<T>) -> Option<T> {
        let result = f(&self.db.read());
        self.ok(result)
    }

    /// Cambia datos. Si falla, avisa al usuario y da `None`.
    pub fn write<T>(&self, f: impl FnOnce(&Db) -> Result<T>) -> Option<T> {
        let result = f(&self.db.read());
        self.refresh();
        self.ok(result)
    }

    /// Como `write`, pero devuelve el error para mostrarlo junto al formulario.
    pub fn try_write<T>(&self, f: impl FnOnce(&Db) -> Result<T>) -> Result<T, String> {
        let result = f(&self.db.read());
        self.refresh();
        result.map_err(|e| e.to_string())
    }

    /// Reemplaza todo por esa copia. Avisa si no se pudo.
    pub fn restore(mut self, copy: &Unpacked) -> bool {
        let dir = self.data_dir();
        let result = copy.restore(&mut self.db.write(), &dir);
        self.refresh();
        self.ok(result).is_some()
    }

    /// Redibuja lo que dependa de los datos.
    pub fn refresh(mut self) {
        *self.revision.write() += 1;
    }

    /// Versión de la base según SQLite: cambia si escribe otro proceso.
    pub fn data_version(&self) -> i64 {
        self.db.read().data_version().unwrap_or_default()
    }

    fn ok<T>(self, result: Result<T>) -> Option<T> {
        match result {
            Ok(v) => Some(v),
            Err(e) => {
                self.error(e.to_string());
                None
            }
        }
    }

    pub fn go(mut self, route: Route) {
        // Cambiar un filtro no cierra el detalle; cambiar de pantalla, sí.
        let same = std::mem::discriminant(&*self.route.peek()) == std::mem::discriminant(&route);
        if same {
            self.route.set(route);
        } else {
            self.leave_unsaved(move || self.route.set(route.clone()));
        }
    }

    /// Hace algo que cierra el detalle; si hay cambios sin guardar, pregunta antes.
    pub fn leave_unsaved(self, mut then: impl FnMut() + 'static) {
        if !*self.unsaved.peek() {
            return then();
        }
        let then = std::cell::RefCell::new(then);
        self.ask("Hay cambios sin guardar", "Lo que escribiste en el movimiento abierto se va a perder.", "Descartar cambios", move || {
            let mut unsaved = self.unsaved;
            unsaved.set(false);
            then.borrow_mut()();
        });
    }

    fn next_id(mut self) -> u64 {
        *self.next_id.write() += 1;
        *self.next_id.read()
    }

    /// Pide algo a la pantalla que esté abierta.
    pub fn send(mut self, command: Command) {
        let id = self.next_id();
        self.command.set(Some((id, command)));
    }

    fn show(mut self, text: String, error: bool, action: Option<(String, Action)>) {
        let id = self.next_id();
        self.notice.set(Some(Notice { id, text, error, action }));
    }
    pub fn notify(self, text: impl Into<String>) {
        self.show(text.into(), false, None);
    }
    pub fn notify_action(self, text: impl Into<String>, action: impl Into<String>, on_click: impl Fn() + 'static) {
        self.show(text.into(), false, Some((action.into(), Rc::new(on_click))));
    }
    pub fn error(self, text: impl Into<String>) {
        self.show(text.into(), true, None);
    }

    /// Pregunta antes de algo que no se puede deshacer.
    pub fn ask(
        mut self,
        title: impl Into<String>,
        message: impl Into<String>,
        action: impl Into<String>,
        on_confirm: impl Fn() + 'static,
    ) {
        self.confirm.set(Some(Confirm {
            title: title.into(),
            message: message.into(),
            action: action.into(),
            on_confirm: Rc::new(on_confirm),
        }));
    }
}

pub fn use_app() -> App {
    use_context::<App>()
}

/// Atiende lo que se pide desde el menú mientras el componente esté a la vista.
pub fn use_command(mut handler: impl FnMut(Command) + 'static) {
    let app = use_app();
    // Lo que se pidió antes de abrir esta pantalla no era para ella.
    let mut seen = use_hook(|| CopyValue::new(app.command.peek().as_ref().map_or(0, |(id, _)| *id)));
    use_effect(move || {
        let Some((id, command)) = app.command.read().clone() else { return };
        if id > *seen.peek() {
            seen.set(id);
            handler(command);
        }
    });
}
