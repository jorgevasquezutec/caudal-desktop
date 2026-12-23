//! Ajustes: qué agente usar, credenciales de correo y la copia de los datos.

use crate::jobs::{mail, upkeep};
use crate::ui::files::{copy, pick, save_path};
use crate::ui::kit::{Button, Card, Checkbox, PageHead, TextField, Variant};
use crate::ui::pages::assistant::{Missing, VoiceDownload};
use crate::ui::state::{use_app, App};
use crate::ui::work::{use_work, Found, AUTO, UNASKED};
use caudal_agents::Agent;
use caudal_net::Provider;
use caudal_voice::Engine;
use dioxus::prelude::*;
use std::path::PathBuf;

#[component]
pub fn Settings() -> Element {
    rsx! {
        div { class: "gmail__page",
            PageHead { title: "Ajustes" }
            Agents {}
            Talk {}
            Terminal {}
            GmailCredential {}
            OutlookCredential {}
            Senders {}
            Data {}
            Card { title: "Acerca de Caudal",
                p { class: "gmail__lead", "Versión {env!(\"CARGO_PKG_VERSION\")} · Software libre, con licencia GPL-3.0 o posterior." }
                p { class: "gmail__lead", "Sin cuentas, sin servidor y sin estadísticas de uso. Caudal solo sale a internet para leer tus buzones, consultar el tipo de cambio de SUNAT, abrir tu agente y, si lo pides, bajar el modelo de voz." }
            }
        }
    }
}

#[component]
fn Agents() -> Element {
    let app = use_app();
    let work = use_work();
    let found = work.agents.read().clone();
    let current = work.agent().map(|i| i.key());
    let unasked = app.read(|db| db.setting::<bool>(UNASKED))?.unwrap_or_default();
    let auto = app.read(|db| db.setting::<bool>(AUTO))?.unwrap_or_default();
    if found.is_some() && current.is_none() {
        return rsx! { Missing {} };
    }
    rsx! {
        Card { title: "Tu agente",
            div { class: "gmail__card",
                p { class: "gmail__lead", "Caudal usa el agente que ya tienes en esta computadora, con tu propia sesión y tu plan. Los modelos de Ollama corren aquí mismo: son más lentos y se equivocan más, pero nada sale de tu computadora." }
                if let Some(found) = found {
                    fieldset { class: "settings__options",
                        legend { class: "settings__legend", "Agente que se usa" }
                        for f in found {
                            AgentOption { key: "{f.installed.key()}", chosen: current == Some(f.installed.key()), found: f }
                        }
                    }
                    button { r#type: "button", class: "asistente__link settings__start", onclick: move |_| async move { work.look_for_agents().await }, "Buscar otra vez" }
                } else {
                    p { class: "gmail__lead", role: "status", "Buscando tus agentes…" }
                }
                Checkbox {
                    label: "Hacer sin preguntarme los cambios simples que pida en el chat",
                    checked: unasked,
                    onchange: move |on| { app.write(|db| db.set_setting(UNASKED, &on)); },
                }
                p { class: "gmail__lead", "Registrar o corregir algo se hará apenas lo pidas, y podrás deshacerlo. Eliminar, tocar muchos movimientos a la vez o algo que parezca repetido se pregunta siempre." }
                Checkbox {
                    label: "Interpretar automáticamente lo que llegue",
                    checked: auto,
                    onchange: move |on| { app.write(|db| db.set_setting(AUTO, &on)); },
                }
                p { class: "gmail__lead", "Cada vez que llegue algo que Caudal no entienda, tu agente lo leerá sin preguntarte. Gasta de tu plan y siempre deja propuestas por aprobar." }
            }
        }
    }
}

#[component]
fn AgentOption(found: Found, chosen: bool) -> Element {
    let work = use_work();
    let (key, label, warning) = (found.installed.key(), found.installed.label(), found.installed.warning());
    let state = found.version.clone().unwrap_or_else(|| "Está instalado, pero no arranca".into());
    rsx! {
        label { class: "settings__option",
            input {
                r#type: "radio",
                name: "agente",
                aria_label: "{label}",
                checked: chosen,
                disabled: found.version.is_none(),
                onchange: move |_| work.choose(&key),
            }
            span { class: "inbox__title", "{label}" }
            span { class: "gmail__connection-meta", "{state}" }
        }
        if let Some(warning) = warning.filter(|_| chosen) {
            p { class: "settings__warning", "{warning}" }
        }
    }
}

/// Con qué se escribe lo que la persona dicta en el chat.
#[component]
fn Talk() -> Element {
    let app = use_app();
    let work = use_work();
    let mut removed = use_signal(|| 0);
    // Se vuelve a mirar al terminar una descarga o al quitar el modelo.
    let (download, _) = (*work.voice_download.read(), removed.read());
    let size = caudal_voice::MODEL_BYTES / 1_000_000;
    let engine = caudal_voice::engine(&app.data_dir());
    let state = match &engine {
        Some(Engine::Own(_)) => format!("Listo, con el modelo que bajó Caudal ({size} MB)."),
        Some(Engine::Installed(p)) => {
            format!("Listo, con el whisper que ya tenías (modelo {}). El de Caudal ocupa {size} MB y responde más rápido.", p.model)
        }
        None => format!("Falta bajar el modelo que escribe lo que dices ({size} MB, una sola vez)."),
    };
    let own = matches!(engine, Some(Engine::Own(_)));
    rsx! {
        Card { title: "Hablarle a Caudal",
            div { class: "gmail__card",
                p { class: "gmail__lead", "En Asistente IA puedes hablar en vez de escribir. Tu voz se convierte en texto en tu computadora: no se envía a nadie ni se guarda." }
                p { class: "gmail__lead", "{state}" }
                if let Some(done) = download {
                    VoiceDownload { done, work }
                } else if own {
                    button {
                        r#type: "button",
                        class: "asistente__link settings__start",
                        onclick: move |_| {
                            if let Err(e) = caudal_voice::remove(&app.data_dir()) {
                                app.error(format!("No se pudo quitar: {e}"));
                            }
                            *removed.write() += 1;
                        },
                        "Quitar el modelo de voz"
                    }
                } else {
                    button { r#type: "button", class: "asistente__link settings__start", onclick: move |_| work.download_voice(), "Bajar el modelo de voz" }
                }
            }
        }
    }
}

/// Para quien prefiere conversar desde su propia terminal.
#[component]
fn Terminal() -> Element {
    let app = use_app();
    let program = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_else(|_| "caudal".into());
    let command = |agent: Agent| {
        let quoted = format!("'{}'", program.replace('\'', r"'\''"));
        match agent {
            Agent::Gemini => format!("gemini mcp add caudal {quoted} mcp"),
            other => format!("{} mcp add caudal -- {quoted} mcp", other.binary()),
        }
    };
    rsx! {
        Card { title: "Usar Caudal desde tu terminal",
            div { class: "gmail__card",
                p { class: "gmail__lead", "Agrega Caudal a tu agente y pregúntale por tus cuentas donde trabajes. Puede leer y proponer; aprobar se hace siempre aquí. Pega el comando una sola vez en tu terminal." }
                for agent in Agent::ALL.into_iter().filter(|a| *a != Agent::Ollama) {
                    {
                        let text = command(agent);
                        rsx! {
                            div { key: "{agent.binary()}", class: "settings__command",
                                code { "{text}" }
                                button {
                                    r#type: "button",
                                    class: "asistente__link",
                                    aria_label: "Copiar el comando de {agent.name()}",
                                    onclick: move |_| copy(app, &text),
                                    "Copiar"
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn save_client(app: App, provider: Provider, id: &str, secret: &str) {
    match app.peek(|db| Ok(mail::set_client(db, provider, id, secret))) {
        Some(Ok(())) => app.notify("Credencial guardada. Ya puedes conectar el buzón en Conexiones"),
        Some(Err(e)) => app.error(e),
        None => {}
    }
    app.refresh();
}

#[component]
fn GmailCredential() -> Element {
    let app = use_app();
    let mut id = use_signal(|| app.peek(|db| Ok(mail::client_id(db, Provider::Gmail))).unwrap_or_default());
    let mut secret = use_signal(String::new);
    let has_secret = app.read(|db| db.setting::<bool>(mail::HAS_GOOGLE_SECRET))?.unwrap_or_default();
    rsx! {
        Card { title: "Credencial de Google, para Gmail",
            form {
                class: "gmail__card",
                onsubmit: move |e| {
                    e.prevent_default();
                    save_client(app, Provider::Gmail, &id.read(), &secret.read());
                    secret.set(String::new());
                },
                p { class: "gmail__lead", "Para que nadie más esté en medio, cada persona usa su propia credencial. Es gratis y se hace una vez." }
                details {
                    summary { "Cómo conseguirla" }
                    ol { class: "settings__steps",
                        li { "Entra a Google con la misma cuenta que vas a conectar y abre la página de abajo." }
                        li { "Deja que cree un proyecto y elige el tipo «Desktop app» (aplicación de escritorio)." }
                        li { "Copia aquí el ID y el secreto. Google muestra el secreto una sola vez." }
                        li { "Activa la API de Gmail en ese mismo proyecto." }
                    }
                    p { class: "gmail__lead", "Si vas a conectar más de un Gmail, la pantalla de consentimiento debe ser «External», con cada dirección como usuario de prueba y la app publicada: en modo de prueba, el permiso caduca a los 7 días." }
                    div { class: "settings__links",
                        button {
                            r#type: "button",
                            class: "asistente__link",
                            onclick: move |_| { let _ = crate::opener::open("https://console.cloud.google.com/auth/overview/personal"); },
                            "Abrir Google Cloud"
                        }
                        button {
                            r#type: "button",
                            class: "asistente__link",
                            onclick: move |_| { let _ = crate::opener::open("https://console.cloud.google.com/apis/library/gmail.googleapis.com"); },
                            "Abrir la API de Gmail"
                        }
                    }
                }
                TextField { label: "ID de cliente de Google", value: id(), placeholder: "….apps.googleusercontent.com", oninput: move |v| id.set(v) }
                TextField {
                    label: "Secreto de cliente de Google",
                    kind: "password",
                    value: secret(),
                    placeholder: if has_secret { "Guardado en tu llavero" } else { "" },
                    oninput: move |v| secret.set(v),
                }
                div { class: "gmail__actions", Button { variant: Variant::Secondary, submit: true, "Guardar credencial de Google" } }
            }
        }
    }
}

#[component]
fn OutlookCredential() -> Element {
    let app = use_app();
    let mut id = use_signal(|| app.peek(|db| Ok(mail::client_id(db, Provider::Outlook))).unwrap_or_default());
    rsx! {
        Card { title: "Credencial de Microsoft, para Outlook",
            form {
                class: "gmail__card",
                onsubmit: move |e| {
                    e.prevent_default();
                    save_client(app, Provider::Outlook, &id.read(), "");
                },
                details {
                    summary { "Cómo conseguirla" }
                    ol { class: "settings__steps",
                        li { "En Microsoft Entra, registra una aplicación que acepte cualquier organización y cuentas personales de Microsoft." }
                        li { "En «Authentication», agrega la plataforma «Mobile and desktop applications» con la dirección http://localhost." }
                        li { "Ahí mismo, pon «Allow public client flows» en «Yes»." }
                        li { "Copia aquí el «Application (client) ID». No hace falta ningún secreto." }
                    }
                    button {
                        r#type: "button",
                        class: "asistente__link",
                        onclick: move |_| { let _ = crate::opener::open("https://entra.microsoft.com/#view/Microsoft_AAD_RegisteredApps/ApplicationsListBlade"); },
                        "Abrir Microsoft Entra"
                    }
                }
                TextField { label: "ID de aplicación de Microsoft", value: id(), oninput: move |v| id.set(v) }
                div { class: "gmail__actions", Button { variant: Variant::Secondary, submit: true, "Guardar credencial de Microsoft" } }
            }
        }
    }
}

/// Un dominio por palabra: "tienda.pe", "avisos@tienda.pe".
fn parse_senders(text: &str) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = vec![];
    for part in text.split(|c: char| c.is_whitespace() || c == ',' || c == ';').filter(|p| !p.is_empty()) {
        let sender = part.trim_start_matches('@').to_lowercase();
        let domain = sender.rsplit('@').next().unwrap_or_default();
        let valid = domain.contains('.')
            && !domain.starts_with('.')
            && !domain.ends_with('.')
            && sender.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+' | '@'));
        if !valid {
            return Err(format!("«{part}» no parece un remitente. Escribe algo como tienda.pe"));
        }
        if !out.contains(&sender) {
            out.push(sender);
        }
    }
    Ok(out)
}

#[component]
fn Senders() -> Element {
    let app = use_app();
    let saved = || app.peek(|db| db.setting::<Vec<String>>(mail::EXTRA_SENDERS)).flatten().unwrap_or_default();
    let mut text = use_signal(|| saved().join(", "));
    let mut error = use_signal(|| None::<String>);
    rsx! {
        Card { title: "Más remitentes",
            form {
                class: "gmail__card",
                onsubmit: move |e| {
                    e.prevent_default();
                    let result = parse_senders(&text.read());
                    match result {
                        Ok(list) => {
                            app.write(|db| db.set_setting(mail::EXTRA_SENDERS, &list));
                            text.set(list.join(", "));
                            error.set(None);
                            app.notify("Remitentes guardados. La próxima búsqueda también lee sus correos antiguos.");
                        }
                        Err(e) => error.set(Some(e)),
                    }
                },
                TextField {
                    label: "También leer correos de",
                    value: text(),
                    error: error(),
                    placeholder: "tienda.pe, recibos@taxi.pe",
                    hint: "Además de los bancos que Caudal ya conoce. Estos correos los interpreta tu agente.",
                    oninput: move |v| text.set(v),
                }
                div { class: "gmail__actions", Button { variant: Variant::Secondary, submit: true, "Guardar remitentes" } }
            }
        }
    }
}

/// Reemplaza todo con esa copia, después de guardar lo que hay ahora.
fn restore(app: App, path: PathBuf) {
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    app.ask(
        "¿Restaurar esta copia?",
        format!("Tus datos actuales se reemplazan por los de «{name}». Antes se guarda una copia de lo que tienes ahora."),
        "Restaurar",
        move || {
            let dir = upkeep::backups_dir(&app.data_dir());
            let before = app.peek(|db| {
                std::fs::create_dir_all(&dir)?;
                db.backup_to(&dir.join(format!("antes-de-restaurar-{}.db", db.now().timestamp())))
            });
            if before.is_some() && app.restore(&path) {
                app.notify("Copia restaurada");
            }
        },
    );
}

#[component]
fn Data() -> Element {
    let app = use_app();
    let dir = app.data_dir();
    let today = app.read(|db| Ok(db.today()))?;
    let copies = upkeep::backups(&dir);
    let shown = dir.display().to_string();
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
                        onclick: move |_| async move {
                            let Some(path) = save_path(&format!("caudal-{today}.db")).await else { return };
                            if app.peek(|db| db.backup_to(&path)).is_some() {
                                app.notify(format!("Copia guardada en {}", path.display()));
                            }
                        },
                        "Guardar una copia"
                    }
                    Button {
                        variant: Variant::Secondary,
                        onclick: move |_| async move {
                            if let Some(path) = pick("Copias de Caudal", &["db"]).await.into_iter().next() {
                                restore(app, path);
                            }
                        },
                        "Restaurar una copia"
                    }
                }
                p { class: "gmail__lead", "La copia guarda tus movimientos, reglas y ajustes. Los archivos adjuntos y las fotos están en la carpeta: cópiala entera para llevártelo todo. Los permisos de correo se quedan en el llavero de esta computadora." }
                if !copies.is_empty() {
                    details {
                        summary { "Copias automáticas de los últimos días" }
                        ul { class: "gmail__issuer-list",
                            for path in copies {
                                {
                                    let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
                                    rsx! {
                                        li { key: "{name}", class: "gmail__issuer-row",
                                            span { class: "gmail__connection-meta", "{name}" }
                                            button {
                                                r#type: "button",
                                                class: "gmail__disconnect-btn",
                                                aria_label: "Restaurar {name}",
                                                onclick: move |_| restore(app, path.clone()),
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
    }
}

#[cfg(test)]
mod tests {
    use super::parse_senders;

    #[test]
    fn remitentes() {
        let ok = parse_senders(" Tienda.pe, recibos@taxi.pe; @tienda.pe ").unwrap();
        assert_eq!(ok, ["tienda.pe", "recibos@taxi.pe"]);
        assert_eq!(parse_senders("").unwrap(), Vec::<String>::new());
        for bad in ["tienda", ".pe", "a b(c).pe", "x.", "\"or\".pe"] {
            assert!(parse_senders(bad).is_err(), "{bad}");
        }
    }
}
