//! Marco de la app: menú lateral, pantalla activa, avisos y preguntas.

use crate::jobs::upkeep;
use crate::paths;
use crate::ui::files::pick;
use crate::ui::kit::{cx, Button, Card, ConfirmHost, Logo, NoticeHost, Variant};
use crate::ui::pages;
use crate::ui::state::{use_app, App, MovementsQuery, Route};
use crate::ui::work::Work;
use caudal_core::error::{Cause, Error};
use caudal_core::services::proposals;
use caudal_core::Db;
use dioxus::prelude::*;
use std::path::PathBuf;
use std::time::Duration;

const COLLAPSED: &str = "ui.sidebar_collapsed";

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
    let Trouble { text, cause } = trouble();
    // Con los datos bien, poner una copia encima solo haría perder lo reciente.
    let intact = matches!(cause, Cause::Busy | Cause::Unavailable);
    let copies = if intact { vec![] } else { upkeep::backups(&paths::data_dir()) };
    let apply = move |_| {
        let done = match chosen.take() {
            Some(Remedy::Copy(copy)) => paths::recover_database(&copy).map_err(|e| format!("Esa copia no sirvió: {e}")),
            Some(Remedy::StartOver) => paths::start_over(),
            None => return,
        };
        match done {
            Ok(db) => onopen.call(db),
            Err(text) => trouble.write().text = text,
        }
    };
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
                        div { class: "gmail__actions",
                            Button { variant: Variant::Secondary, onclick: move |_| chosen.set(None), "Cancelar" }
                            Button { onclick: apply, "Sí, continuar" }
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
                                    button {
                                        r#type: "button",
                                        class: "gmail__disconnect-btn",
                                        aria_label: "Restaurar {stem(&path)}",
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
                                        if let Some(path) = pick("Copias de Caudal", &["db"]).await.into_iter().next() {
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
fn Ready(app: App) -> Element {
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

    rsx! {
        div { class: "layout__shell",
            Sidebar {}
            main { class: "layout__main", id: "contenido",
                // Con clave por sección, cambiar de pantalla limpia el error de la anterior.
                for key in [section(&app.route.read())] {
                    ErrorBoundary {
                        key: "{key}",
                        handle_error: |e: ErrorContext| rsx! {
                            div { class: "page__empty", role: "alert",
                                p { class: "page__empty-title", "No se pudo mostrar esta pantalla" }
                                p { "{e.error().map(|x| x.to_string()).unwrap_or_default()}" }
                            }
                        },
                        pages::Current {}
                    }
                }
            }
        }
        ConfirmHost {}
        NoticeHost {}
    }
}

#[component]
fn Sidebar() -> Element {
    let app = use_app();
    let collapsed = app.read(|db| db.setting(COLLAPSED)).ok().flatten() == Some(true);
    let waiting = app.read(proposals::count_pending).unwrap_or_default();
    let (toggle, chevron) =
        if collapsed { ("Expandir menú", "M7.5 5l5 5-5 5") } else { ("Contraer menú", "M12.5 5l-5 5 5 5") };
    rsx! {
        aside { class: cx(&[("sidebar__sidebar", true), ("sidebar__collapsed", collapsed)]),
            div { class: "sidebar__brand",
                Logo {}
                span { class: "sidebar__brand-name", "Caudal" }
            }
            nav { class: "sidebar__nav", aria_label: "Principal",
                Item { route: Route::Dashboard, label: "Resumen", icon: "M4 17v-6M10 17V7M16 17V3", collapsed }
                Item { route: Route::Movements(MovementsQuery::default()), label: "Movimientos", icon: "M3 5h.01M7 5h10M3 10h.01M7 10h10M3 15h.01M7 15h10", collapsed }
                Item { route: Route::Allocations, label: "Apartados", icon: "M10 3a7 7 0 1 0 7 7h-7zM12.5 2.6A7 7 0 0 1 17.4 7.5h-4.9z", collapsed }
                Item { route: Route::Taxes, label: "Impuestos", icon: "M3 7.25 10 3l7 4.25zM5.25 9.5v5M8.4 9.5v5M11.6 9.5v5M14.75 9.5v5M3 17h14", collapsed }
                div { class: "sidebar__group", role: "presentation",
                    span { class: "sidebar__group-label", "Configuración" }
                }
                Item { route: Route::Inbox, label: "Conexiones", icon: "M4 4.5h12A1.5 1.5 0 0 1 17.5 6v8a1.5 1.5 0 0 1-1.5 1.5H4A1.5 1.5 0 0 1 2.5 14V6A1.5 1.5 0 0 1 4 4.5zM3 5.5l7 6 7-6", collapsed, count: waiting }
                Item { route: Route::Rules, label: "Categorías y reglas", icon: "M2.5 5h17M7 3v4M2.5 10h15M13 8v4M2.5 15h15M9.5 13v4", collapsed }
                Item { route: Route::Recurring, label: "Recurrentes", icon: "M15.5 8.5A6 6 0 0 0 4.6 7M4.3 3.8v3.4h3.4M4.5 11.5A6 6 0 0 0 15.4 13M15.7 16.2v-3.4h-3.4", collapsed }
                Item { route: Route::Agents, label: "Asistente IA", icon: "M4.5 3.5h11A1.5 1.5 0 0 1 17 5v7a1.5 1.5 0 0 1-1.5 1.5H10l-3.4 3v-3H4.5A1.5 1.5 0 0 1 3 12V5a1.5 1.5 0 0 1 1.5-1.5z", collapsed }
                Item { route: Route::Settings, label: "Ajustes", icon: "M10 7a3 3 0 1 0 0 6 3 3 0 0 0 0-6zM10 2.5v2M10 15.5v2M2.5 10h2M15.5 10h2M4.7 4.7l1.4 1.4M13.9 13.9l1.4 1.4M4.7 15.3l1.4-1.4M13.9 6.1l1.4-1.4", collapsed }
            }
            button {
                r#type: "button",
                class: "sidebar__item sidebar__collapse-toggle",
                aria_label: toggle,
                aria_pressed: collapsed,
                title: toggle,
                onclick: move |_| {
                    app.write(|db| db.set_setting(COLLAPSED, &!collapsed));
                },
                Icon { d: chevron }
                span { "Contraer" }
            }
        }
    }
}

/// A qué destino del menú pertenece cada pantalla: las hermanas comparten uno.
fn section(route: &Route) -> &'static str {
    match route {
        Route::Dashboard => "resumen",
        Route::Movements(_) | Route::Review | Route::People | Route::Receivables => "movimientos",
        Route::Allocations => "apartados",
        Route::Taxes | Route::Deductions => "impuestos",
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
    collapsed: bool,
    /// Cuánto espera ahí a la persona.
    #[props(default)]
    count: i64,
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
            title: if collapsed { label },
            onclick: move |_| app.go(route.clone()),
            Icon { d: icon }
            span { "{label}" }
            if count > 0 {
                span { class: "sidebar__count", aria_label: "{count} por aprobar", "{count}" }
            }
        }
    }
}

#[component]
pub fn Icon(d: &'static str) -> Element {
    rsx! {
        svg {
            view_box: "0 0 20 20",
            // El último svg de un ítem se dibuja como candado en la hoja web.
            style: "width:20px;height:20px;margin-left:0;color:inherit",
            fill: "none",
            stroke: "currentColor",
            stroke_width: "1.7",
            stroke_linecap: "round",
            stroke_linejoin: "round",
            "aria-hidden": "true",
            path { d }
        }
    }
}
