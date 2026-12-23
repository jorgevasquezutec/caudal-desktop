//! Dónde están los datos y sus copias: a mano, una al día en otra carpeta, y volver a una.

use crate::jobs::{self, backup as copies, upkeep};
use crate::ui::files::{pick, pick_folder, save_path};
use crate::ui::kit::{Button, Card, Modal, TextField, Variant};
use crate::ui::state::{use_app, App};
use caudal_core::dates::{lima_date, short_date};
use caudal_core::services::backup::{self, Contents, Unpacked, EXTENSION};
use dioxus::prelude::*;
use std::path::{Path, PathBuf};

fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {many}") }
}

/// "512 movimientos y 14 comprobantes o fotos".
fn describe(c: &Contents) -> String {
    let movements = plural(c.movements, "movimiento", "movimientos");
    match c.files {
        None => format!("{movements}, sin comprobantes: es una copia de solo la base"),
        Some(0) => movements,
        Some(n) => format!("{movements} y {}", plural(n, "comprobante o foto", "comprobantes o fotos")),
    }
}

fn missing_text(n: usize) -> String {
    match n {
        0 => String::new(),
        1 => " 1 comprobante ya no estaba en la carpeta y no se pudo copiar.".to_owned(),
        n => format!(" {n} comprobantes ya no estaban en la carpeta y no se pudieron copiar."),
    }
}

/// Abre la copia aparte y la comprueba entera, sin frenar la ventana.
async fn unpack(app: App, path: PathBuf, key: Option<String>) -> Result<Unpacked, String> {
    let dir = app.data_dir();
    jobs::run(move |_| async move { backup::unpack(&dir, &path, key.as_deref()).map_err(|e| e.to_string()) }).await
}

/// Dice qué trae la copia y, si la persona acepta, reemplaza todo con ella.
fn ask_restore(app: App, path: &Path, copy: Unpacked) {
    let c = &copy.contents;
    let from = c.created_at.map(|t| format!(" del {}", short_date(lima_date(t)))).unwrap_or_default();
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let message = format!(
        "«{name}»{from} trae {}. Reemplaza tus datos actuales; antes se guarda una copia de lo que tienes ahora.",
        describe(c)
    );
    app.ask("¿Restaurar esta copia?", message, "Restaurar", move || {
        let dir = upkeep::backups_dir(&app.data_dir());
        let before = app.peek(|db| {
            std::fs::create_dir_all(&dir)?;
            db.backup_to(&dir.join(format!("antes-de-restaurar-{}.db", db.now().timestamp())))
        });
        if before.is_some() && app.restore(&copy) {
            app.notify("Copia restaurada");
        }
    });
}

#[component]
pub fn Data() -> Element {
    let app = use_app();
    let dir = app.data_dir();
    let today = app.read(|db| Ok(db.today()))?;
    let has_key = app.read(copies::has_key)?;
    let list = upkeep::backups(&dir);
    let shown = dir.display().to_string();
    let mut saving = use_signal(|| false);
    // Una copia con clave que espera a que la persona la escriba.
    let mut locked = use_signal(|| None::<PathBuf>);
    let restore = move |path: PathBuf| async move {
        let is_locked = match backup::is_locked(&path) {
            Ok(v) => v,
            Err(e) => return app.error(e.to_string()),
        };
        let known = if is_locked { jobs::run(|_| async { Ok(copies::saved_key()) }).await.ok().flatten() } else { None };
        if is_locked && known.is_none() {
            return locked.set(Some(path));
        }
        match unpack(app, path.clone(), known).await {
            Ok(copy) => ask_restore(app, &path, copy),
            // La guardada puede no ser la de esa copia.
            Err(_) if is_locked => locked.set(Some(path)),
            Err(e) => app.error(e),
        }
    };
    rsx! {
        Card { title: "Tus datos",
            div { class: "gmail__card",
                p { class: "gmail__lead", "Todo está en esta carpeta de tu computadora:" }
                code { class: "settings__path", "{shown}" }
                div { class: "gmail__actions",
                    Button {
                        variant: Variant::Secondary,
                        onclick: move |_| {
                            if let Err(e) = crate::opener::open(&dir) {
                                app.error(format!("No se pudo abrir: {e}"));
                            }
                        },
                        "Abrir la carpeta"
                    }
                    Button {
                        loading: saving(),
                        onclick: move |_| async move {
                            let Some(path) = save_path(&copies::file_name(today)).await else { return };
                            saving.set(true);
                            let (dir, out) = (app.data_dir(), path.clone());
                            let done = jobs::run(move |db| async move { copies::save(&db, &dir, &out) }).await;
                            saving.set(false);
                            match done {
                                Ok(c) => app.notify(format!("Copia guardada en {}: {}.{}", path.display(), describe(&c), missing_text(c.missing))),
                                Err(e) => app.error(e),
                            }
                        },
                        "Guardar una copia"
                    }
                    Button {
                        variant: Variant::Secondary,
                        onclick: move |_| async move {
                            if let Some(path) = pick("Copias de Caudal", &[EXTENSION, "db"]).await.into_iter().next() {
                                restore(path).await;
                            }
                        },
                        "Restaurar una copia"
                    }
                }
                p { class: "gmail__lead", "La copia es un solo archivo con todo: movimientos, reglas, ajustes, comprobantes y fotos. Sirve para pasar a otra computadora. Los permisos de correo se quedan en el llavero de esta." }
                Outside {}
                CopyKey { has_key }
                if !list.is_empty() {
                    details {
                        summary { "Copias automáticas de los últimos días" }
                        p { class: "gmail__lead", "Están en este mismo disco y solo traen la base. Sirven para volver atrás, no si pierdes la computadora." }
                        ul { class: "gmail__issuer-list",
                            for path in list {
                                {
                                    let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
                                    rsx! {
                                        li { key: "{name}", class: "gmail__issuer-row",
                                            span { class: "gmail__connection-meta", "{name}" }
                                            Button {
                                                variant: Variant::DangerLink,
                                                label: "Restaurar {name}",
                                                onclick: move |_| restore(path.clone()),
                                                "Restaurar"
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        if let Some(path) = locked() {
            Unlock { path, onclose: move |_| locked.set(None) }
        }
    }
}

/// La copia tiene clave y no es la que está guardada aquí.
#[component]
fn Unlock(path: PathBuf, onclose: EventHandler<()>) -> Element {
    let app = use_app();
    let mut key = use_signal(String::new);
    let mut error = use_signal(|| None::<String>);
    let mut busy = use_signal(|| false);
    let open = move |e: FormEvent| {
        e.prevent_default();
        let path = path.clone();
        async move {
            busy.set(true);
            let opened = unpack(app, path.clone(), Some(key())).await;
            busy.set(false);
            match opened {
                Ok(copy) => {
                    onclose.call(());
                    ask_restore(app, &path, copy);
                }
                Err(e) => error.set(Some(e)),
            }
        }
    };
    rsx! {
        Modal { title: "Esta copia tiene clave", onclose,
            form { class: "gmail__card", onsubmit: open,
                TextField {
                    label: "Clave de la copia",
                    kind: "password",
                    autofocus: true,
                    value: key(),
                    error: error(),
                    hint: "La que tenía Caudal cuando se guardó.",
                    oninput: move |v| key.set(v),
                }
                div { class: "gmail__actions",
                    Button { submit: true, loading: busy(), disabled: key.read().is_empty(), "Abrir la copia" }
                    Button { variant: Variant::Secondary, onclick: move |_| onclose.call(()), "Cancelar" }
                }
            }
        }
    }
}

/// Una copia al día en otra carpeta: es lo que salva los datos si se pierde la computadora.
#[component]
fn Outside() -> Element {
    let app = use_app();
    let today = app.read(|db| Ok(db.today()))?;
    let outside = app.read(copies::outside)?;
    let has_key = app.read(copies::has_key)?;
    let mut busy = use_signal(|| false);
    let run = move || async move {
        busy.set(true);
        let dir = app.data_dir();
        let done = jobs::run(move |db| async move { copies::run_outside(&db, &dir, true) }).await;
        busy.set(false);
        app.refresh();
        if done.is_ok() {
            app.notify("Copia hecha y comprobada");
        }
    };
    let choose = move |_| async move {
        let Some(folder) = pick_folder().await else { return };
        if folder.starts_with(app.data_dir()) {
            return app.error("Elige una carpeta fuera de la de Caudal: un USB, o una de Drive, Dropbox o iCloud");
        }
        if app.write(|db| copies::set_folder(db, Some(&folder))).is_some() {
            run().await;
        }
    };
    let Some(o) = outside else {
        return rsx! {
            div { class: "settings__block",
                h3 { class: "settings__subtitle", "Una copia al día fuera de esta computadora" }
                p { class: "gmail__lead", "Elige un USB o una carpeta que se sincronice, como las de Drive, Dropbox o iCloud. Caudal guarda ahí una copia completa cada día y deja las siete últimas." }
                div { class: "gmail__actions", Button { variant: Variant::Secondary, loading: busy(), onclick: choose, "Elegir carpeta" } }
            }
        };
    };
    let shown = o.folder.display().to_string();
    let when = o.last.as_ref().map(|l| if l.on == today { "hoy".to_owned() } else { format!("el {}", short_date(l.on)) });
    rsx! {
        div { class: "settings__block",
            h3 { class: "settings__subtitle", "Una copia al día fuera de esta computadora" }
            code { class: "settings__path", "{shown}" }
            if let Some(when) = when {
                p { class: "gmail__lead", role: "status",
                    "Última copia: {when}, comprobada."
                    if let Some(l) = &o.last { {missing_text(l.missing)} }
                }
            }
            if let Some(trouble) = &o.trouble {
                p { class: "settings__warning", role: "alert", "La última vez no se pudo: {trouble}" }
            }
            if !has_key {
                p { class: "gmail__lead", "Sin clave, quien entre a esa carpeta puede leer tus cuentas. Abajo puedes ponerle una." }
            }
            div { class: "gmail__actions",
                Button { variant: Variant::Secondary, loading: busy(), onclick: move |_| run(), "Copiar ahora" }
                Button { variant: Variant::Link, onclick: choose, "Cambiar de carpeta" }
                Button {
                    variant: Variant::DangerLink,
                    onclick: move |_| {
                        if app.write(|db| copies::set_folder(db, None)).is_some() {
                            app.notify("Ya no se copia ahí. Las copias que hay se quedan.");
                        }
                    },
                    "Dejar de copiar ahí"
                }
            }
        }
    }
}

#[component]
fn CopyKey(has_key: bool) -> Element {
    let app = use_app();
    let mut editing = use_signal(|| false);
    let mut key = use_signal(String::new);
    let mut again = use_signal(String::new);
    let mut error = use_signal(|| None::<String>);
    let save = move |value: String| async move {
        let dir = app.data_dir();
        // La copia de hoy se rehace: si no, quedaría la de antes de poner la clave.
        let done = jobs::run(move |db| async move {
            copies::set_key(&db, &value)?;
            let _ = copies::run_outside(&db, &dir, true);
            Ok(())
        });
        match done.await {
            Ok(()) => {
                editing.set(false);
                key.set(String::new());
                again.set(String::new());
                error.set(None);
                app.refresh();
                app.notify(if has_key { "Listo: vale para las próximas copias" } else { "Tus próximas copias llevan clave" });
            }
            Err(e) => error.set(Some(e)),
        }
    };
    if !editing() {
        return rsx! {
            div { class: "settings__block",
                h3 { class: "settings__subtitle", "Clave de las copias" }
                if has_key {
                    p { class: "gmail__lead", "Tus copias salen cifradas. La clave está en el llavero de esta computadora: para abrirlas en otra tendrás que escribirla. Las que guardaste antes de ponerla siguen abiertas." }
                } else {
                    p { class: "gmail__lead", "Opcional. Con clave, la copia sale cifrada y nadie la abre sin ella." }
                }
                div { class: "gmail__actions",
                    Button { variant: Variant::Secondary, onclick: move |_| editing.set(true), if has_key { "Cambiar la clave de las copias" } else { "Poner una clave" } }
                    if has_key {
                        Button {
                            variant: Variant::DangerLink,
                            onclick: move |_| app.ask(
                                "¿Quitar la clave?",
                                "Tus próximas copias saldrán sin cifrar. Las que ya guardaste siguen pidiendo la clave de ahora.",
                                "Quitar la clave",
                                move || { spawn(save(String::new())); },
                            ),
                            "Quitar la clave"
                        }
                    }
                }
            }
        };
    }
    rsx! {
        form {
            class: "settings__block",
            onsubmit: move |e| async move {
                e.prevent_default();
                if *key.read() != *again.read() {
                    return error.set(Some("Las dos no coinciden".into()));
                }
                save(key()).await;
            },
            h3 { class: "settings__subtitle", "Clave de las copias" }
            p { class: "settings__warning", "Anótala en otro lugar. Si la pierdes, nadie puede abrir tus copias, tampoco nosotros." }
            TextField { label: "Clave nueva", kind: "password", autofocus: true, value: key(), error: error(), oninput: move |v| key.set(v) }
            TextField { label: "Repite la clave", kind: "password", value: again(), oninput: move |v| again.set(v) }
            div { class: "gmail__actions",
                Button { submit: true, disabled: key.read().is_empty(), "Guardar la clave" }
                Button { variant: Variant::Secondary, onclick: move |_| editing.set(false), "Cancelar" }
            }
        }
    }
}
