//! Marco de la app: menú lateral, pantalla activa, avisos y preguntas.

use crate::jobs::upkeep;
use crate::paths;
use crate::ui::files::pick;
use crate::ui::kit::{cx, Button, Card, ConfirmHost, Icon, NoticeHost, Screen, TextField, Variant, SIDEBAR};
use crate::ui::menu;
use crate::ui::pages::{self, movements::AddMovement};
use crate::ui::state::{use_app, App, Command, MovementsQuery, Route};
use crate::ui::window::{use_remember_size, Grip};
use crate::ui::work::Work;
use caudal_core::error::{Cause, Error};
use caudal_core::services::{backup, proposals, receivables, repeated};
use caudal_core::Db;
use dioxus::desktop::use_muda_event_handler;
use dioxus::prelude::*;
use std::path::PathBuf;
use std::time::Duration;

#[component]
pub fn Shell() -> Element {
    let start = |db| App::new(db, paths::data_dir());
    let mut opened = use_signal(|| paths::try_open_database().map(start).map_err(Trouble::from));
    match opened() {
        Ok(app) => rsx! { Ready { app } },
        Err(trouble) => rsx! { Broken { trouble, onopen: move |db| opened.set(Ok(start(db))) } },
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Trouble {
    text: String,
    cause: Cause,
}

impl From<Error> for Trouble {
    fn from(e: Error) -> Self {
        let cause = e.cause();
        let text = match cause {
            Cause::Lost => "El archivo falta o quedó vacío, pero hay copias.".to_owned(),
            Cause::Busy => "Otro programa está usando tus datos. Ciérralo y vuelve a intentar.".to_owned(),
            Cause::Unavailable | Cause::Damaged => e.to_string(),
        };
        Self { text, cause }
    }
}

/// Qué va a pasar si la persona dice que sí.
#[derive(Clone, PartialEq)]
enum Remedy {
    Copy(PathBuf),
    StartOver,
}

fn stem(path: &std::path::Path) -> String {
    path.file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

/// La base no abre: se puede volver a una copia sin salir de aquí.
#[component]
fn Broken(trouble: Trouble, onopen: EventHandler<Db>) -> Element {
    let mut trouble = use_signal(|| trouble);
    let mut chosen = use_signal(|| None::<Remedy>);
    let mut key = use_signal(String::new);
    let Trouble { text, cause } = trouble();
    // Con los datos bien, poner una copia encima solo haría perder lo reciente.
    let intact = matches!(cause, Cause::Busy | Cause::Unavailable);
    let copies = if intact { vec![] } else { upkeep::backups(&paths::data_dir()) };
    let apply = move |_| {
        let done = match chosen.take() {
            Some(Remedy::Copy(copy)) => {
                let typed = key.take();
                paths::recover_database(&copy, Some(typed.as_str()).filter(|k| !k.is_empty()))
                    .map_err(|e| format!("Esa copia no sirvió: {e}"))
            }
            Some(Remedy::StartOver) => paths::start_over(),
            None => return,
        };
        match done {
            Ok(db) => onopen.call(db),
            Err(text) => trouble.write().text = text,
        }
    };
    let locked = matches!(&*chosen.read(), Some(Remedy::Copy(copy)) if backup::is_locked(copy).unwrap_or(false));
    let title = if cause == Cause::Lost { "No encuentro tus datos" } else { "No se pudo abrir tu base de datos" };
    let warning = match chosen() {
        Some(Remedy::Copy(copy)) => format!(
            "¿Volver a «{}»? Lo que registraste después de esa copia no estará. El archivo de ahora no se borra: queda en la misma carpeta como «caudal-apartada-…».",
            stem(&copy)
        ),
        Some(Remedy::StartOver) => {
            "¿Empezar sin ningún movimiento? Tus copias se quedan en la carpeta «respaldos», pero las nuevas las irán reemplazando."
                .to_owned()
        }
        None => String::new(),
    };
    rsx! {
        main { class: "broken__page",
            Card { title,
                div { class: "broken__body",
                    p { class: "gmail__lead", role: "alert", "{text}" }
                    code { class: "settings__path", "{paths::database().display()}" }
                    if chosen().is_some() {
                        p { class: "gmail__lead", role: "alert", "{warning}" }
                        if locked {
                            TextField { label: "Clave de la copia", kind: "password", autofocus: true, value: key(), oninput: move |v| key.set(v) }
                        }
                        div { class: "gmail__actions",
                            Button { variant: Variant::Secondary, onclick: move |_| chosen.set(None), "Cancelar" }
                            Button { onclick: apply, disabled: locked && key.read().is_empty(), "Sí, continuar" }
                        }
                    } else {
                        if intact {
                            p { class: "gmail__lead", "Tus datos siguen ahí: no hace falta volver a una copia." }
                        } else if copies.is_empty() {
                            p { class: "gmail__lead", "No hay copias automáticas en esta computadora." }
                        } else {
                            p { class: "gmail__lead", "Puedes volver a una copia:" }
                        }
                        ul { class: "gmail__issuer-list",
                            for path in copies {
                                li { key: "{stem(&path)}", class: "gmail__issuer-row",
                                    span { class: "gmail__connection-meta", "{stem(&path)}" }
                                    Button {
                                        variant: Variant::DangerLink,
                                        label: "Restaurar {stem(&path)}",
                                        onclick: move |_| chosen.set(Some(Remedy::Copy(path.clone()))),
                                        "Restaurar"
                                    }
                                }
                            }
                        }
                        div { class: "gmail__actions",
                            Button {
                                variant: Variant::Secondary,
                                onclick: move |_| match paths::try_open_database() {
                                    Ok(db) => onopen.call(db),
                                    Err(e) => trouble.set(e.into()),
                                },
                                "Intentar otra vez"
                            }
                            if !intact {
                                Button {
                                    variant: Variant::Secondary,
                                    onclick: move |_| async move {
                                        if let Some(path) = pick("Copias de Caudal", &[backup::EXTENSION, "db"]).await.into_iter().next() {
                                            chosen.set(Some(Remedy::Copy(path)));
                                        }
                                    },
                                    "Elegir otra copia"
                                }
                            }
                            if cause == Cause::Lost {
                                Button { variant: Variant::Secondary, onclick: move |_| chosen.set(Some(Remedy::StartOver)), "Empezar de cero" }
                            }
                            Button {
                                variant: Variant::Secondary,
                                onclick: move |_| {
                                    if let Err(e) = crate::opener::open(paths::data_dir()) {
                                        trouble.write().text = format!("No se pudo abrir: {e}");
                                    }
                                },
                                "Abrir la carpeta"
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn Ready(mut app: App) -> Element {
    use_context_provider(|| app);
    let work = use_context_provider(|| Work::new(app));
    use_future(move || work.look_for_agents());
    use_future(move || work.keep_up());

    // El agente escribe desde otro proceso: SQLite dice si algo cambió.
    use_future(move || async move {
        let mut seen = app.data_version();
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let now = app.data_version();
            if now != seen {
                seen = now;
                app.refresh();
            }
        }
    });

    use_remember_size();
    use_effect(move || menu::follow(&app.route.read()));
    let choose = move |id: &str| {
        // Con un formulario abierto, lo de atrás espera.
        if *app.sheets.peek() > 0 {
            return;
        }
        if let Some(command) = menu::command(id) {
            run(app, command);
        }
    };
    use_muda_event_handler(move |event| choose(&event.id().0));
    #[cfg(feature = "e2e")]
    crate::e2e_bridge::use_menu(choose);

    rsx! {
        div { class: if cfg!(target_os = "macos") { "layout__shell window__mac" } else { "layout__shell" },
            Sidebar {}
            main { class: "layout__main",
                // Con clave por pantalla, cambiar de una a otra limpia el error de la anterior.
                for key in [section(&app.route.read())] {
                    ErrorBoundary {
                        key: "{key}",
                        handle_error: |e: ErrorContext| rsx! {
                            Screen { title: "Caudal",
                                div { class: "page__empty", role: "alert",
                                    p { class: "page__empty-title", "No se pudo mostrar esta pantalla" }
                                    p { "{e.error().map(|x| x.to_string()).unwrap_or_default()}" }
                                }
                            }
                        },
                        pages::Current {}
                    }
                }
            }
        }
        if let Some(date) = (app.adding)() {
            AddMovement { date, onclose: move |_| app.adding.set(None) }
        }
        ConfirmHost {}
        NoticeHost {}
    }
}

/// Lo que se pide desde el menú: lo que no resuelve el marco va a la pantalla.
fn run(mut app: App, command: Command) {
    let listing = matches!(*app.route.peek(), Route::Movements(_));
    match command {
        Command::Go(route) => app.go(route),
        Command::ToggleSidebar => {
            app.write(|db| {
                let hidden = db.setting(SIDEBAR)? == Some(true);
                db.set_setting(SIDEBAR, &!hidden)
            });
        }
        // La lista propone una fecha del mes que se está mirando.
        Command::NewMovement if !listing => app.adding.set(app.peek(|db| Ok(db.today()))),
        Command::Search => {
            document::eval("document.querySelector('.screen__screen .search-field__field')?.focus()");
        }
        other => app.send(other),
    }
}

#[component]
fn Sidebar() -> Element {
    let app = use_app();
    let collapsed = app.read(|db| db.setting(SIDEBAR)).ok().flatten() == Some(true);
    let proposed = app.read(proposals::count_pending).ok().and_then(|n| usize::try_from(n).ok()).unwrap_or_default();
    let pending = app.read(repeated::waiting).unwrap_or_default();
    let owed = app.read(receivables::list_open).map(|l| l.len()).unwrap_or_default();
    rsx! {
        aside { class: cx(&[("sidebar__sidebar", true), ("sidebar__collapsed", collapsed)]),
            div { class: "sidebar__top", Grip {} }
            nav { class: "sidebar__nav", aria_label: "Principal",
                Item { route: Route::Dashboard, label: "Resumen", icon: "M4 17v-6M10 17V7M16 17V3" }
                Item { route: Route::Agents, label: "Asistente IA", icon: "M4.5 3.5h11A1.5 1.5 0 0 1 17 5v7a1.5 1.5 0 0 1-1.5 1.5H10l-3.4 3v-3H4.5A1.5 1.5 0 0 1 3 12V5a1.5 1.5 0 0 1 1.5-1.5z" }
                p { class: "sidebar__group-label", "Tu plata" }
                Item { route: Route::Movements(MovementsQuery::default()), label: "Movimientos", icon: "M3 5h.01M7 5h10M3 10h.01M7 10h10M3 15h.01M7 15h10" }
                Item { route: Route::Review, label: "Por revisar", icon: "M3 10.5l3.5 3.5L14 6.5M10.5 14L17.5 7", count: pending, what: "por revisar" }
                Item { route: Route::Accounts, label: "Cuentas", icon: "M3 6h14v9.5H3zM3 9h14M6 12.5h3" }
                Item { route: Route::Budgets, label: "Presupuesto", icon: "M3 5.5h14M3 10h9M3 14.5h5" }
                Item { route: Route::Receivables, label: "Por cobrar", icon: "M10 3v9M6.5 8.8L10 12.3l3.5-3.5M3.5 13v3a1 1 0 0 0 1 1h11a1 1 0 0 0 1-1v-3", count: owed, what: "por cobrar" }
                Item { route: Route::People, label: "Personas", icon: "M7.5 9.5a3 3 0 1 0 0-6 3 3 0 0 0 0 6zM2.5 16.5a5 5 0 0 1 10 0M13 4a3 3 0 0 1 0 5.2M14.5 12a5 5 0 0 1 3 4.5" }
                Item { route: Route::Recurring, label: "Recurrentes", icon: "M15.5 8.5A6 6 0 0 0 4.6 7M4.3 3.8v3.4h3.4M4.5 11.5A6 6 0 0 0 15.4 13M15.7 16.2v-3.4h-3.4" }
                Item { route: Route::Allocations, label: "Apartados", icon: "M10 3a7 7 0 1 0 7 7h-7zM12.5 2.6A7 7 0 0 1 17.4 7.5h-4.9z" }
                p { class: "sidebar__group-label", "Impuestos" }
                Item { route: Route::Taxes, label: "Pagos a cuenta", icon: "M3 7.25 10 3l7 4.25zM5.25 9.5v5M8.4 9.5v5M11.6 9.5v5M14.75 9.5v5M3 17h14" }
                Item { route: Route::Deductions, label: "Deducción 3 UIT", icon: "M5 2.5h10v15l-2.5-1.5L10 17.5 7.5 16 5 17.5zM8 6.5h4M8 10h4" }
                p { class: "sidebar__group-label", "Configuración" }
                Item { route: Route::Inbox, label: "Conexiones", icon: "M4 4.5h12A1.5 1.5 0 0 1 17.5 6v8a1.5 1.5 0 0 1-1.5 1.5H4A1.5 1.5 0 0 1 2.5 14V6A1.5 1.5 0 0 1 4 4.5zM3 5.5l7 6 7-6", count: proposed, what: "por aprobar" }
                Item { route: Route::Rules, label: "Categorías y reglas", icon: "M2.5 5h17M7 3v4M2.5 10h15M13 8v4M2.5 15h15M9.5 13v4" }
                Item { route: Route::Settings, label: "Ajustes", icon: "M10 7a3 3 0 1 0 0 6 3 3 0 0 0 0-6zM10 2.5v2M10 15.5v2M2.5 10h2M15.5 10h2M4.7 4.7l1.4 1.4M13.9 13.9l1.4 1.4M4.7 15.3l1.4-1.4M13.9 6.1l1.4-1.4" }
            }
        }
    }
}

/// El nombre de cada pantalla en el menú lateral.
fn section(route: &Route) -> &'static str {
    match route {
        Route::Dashboard => "resumen",
        Route::Movements(_) => "movimientos",
        Route::Review => "por-revisar",
        Route::Accounts => "cuentas",
        Route::Budgets => "presupuesto",
        Route::People => "personas",
        Route::Receivables => "por-cobrar",
        Route::Allocations => "apartados",
        Route::Taxes => "impuestos",
        Route::Deductions => "deducciones",
        Route::Inbox => "conexiones",
        Route::Rules => "reglas",
        Route::Recurring => "recurrentes",
        Route::Agents => "asistente",
        Route::Settings => "ajustes",
    }
}

#[component]
fn Item(
    route: Route,
    label: &'static str,
    icon: &'static str,
    /// Cuánto espera ahí a la persona, y qué es.
    #[props(default)]
    count: usize,
    #[props(default)] what: &'static str,
) -> Element {
    let app = use_app();
    let key = section(&route);
    let active = section(&app.route.read()) == key;
    rsx! {
        button {
            r#type: "button",
            id: "nav-{key}",
            class: cx(&[("sidebar__item", true), ("sidebar__item-active", active)]),
            aria_current: if active { "page" },
            onclick: move |_| app.go(route.clone()),
            Icon { d: icon }
            span { "{label}" }
            if count > 0 {
                span { class: "sidebar__count", aria_label: "{count} {what}", "{count}" }
            }
        }
    }
}
