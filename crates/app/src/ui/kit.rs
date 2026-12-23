//! Piezas comunes de la interfaz. Los estilos están en `styles/<pieza>.css`.

use crate::ui::state::{use_app, use_command, Command};
use crate::ui::window::Grip;
use caudal_core::dates::{Period, MONTHS};
use caudal_core::money::{Cents, Currency, FxRate};
use caudal_core::text::fold;
use chrono::NaiveDate;
use dioxus::prelude::*;
use std::sync::atomic::{AtomicU64, Ordering};

/// Une clases condicionales: `cx(&[("chip__chip", true), ("chip__active", on)])`.
pub fn cx(classes: &[(&str, bool)]) -> String {
    classes.iter().filter(|(_, on)| *on).map(|(c, _)| *c).collect::<Vec<_>>().join(" ")
}

/// Id único para enlazar una etiqueta con su campo.
pub fn use_uid(prefix: &'static str) -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    use_hook(|| format!("{prefix}-{}", NEXT.fetch_add(1, Ordering::Relaxed)))
}

// Colores -------------------------------------------------------------------

// Los valores están en `_base.css`: cambian con el modo claro u oscuro.
const PALETTE: [&str; 8] = [
    "var(--color-cat-0)",
    "var(--color-cat-1)",
    "var(--color-cat-2)",
    "var(--color-cat-3)",
    "var(--color-cat-4)",
    "var(--color-cat-5)",
    "var(--color-cat-6)",
    "var(--color-cat-7)",
];
pub const NEUTRAL: &str = "var(--color-neutral)";
pub const GOOD: &str = "var(--color-good)";
pub const CRITICAL: &str = "var(--color-critical)";
pub const ACCENT: &str = "var(--color-accent)";

/// Color de la categoría en la posición `i` de `categories::list`.
pub fn category_color(i: usize) -> &'static str {
    PALETTE[i % PALETTE.len()]
}

/// Bancos conocidos con su color; a los demás les toca uno fijo por su nombre.
pub fn provider_color(name: &str) -> &'static str {
    match name.to_lowercase().as_str() {
        "bcp" => PALETTE[0],
        "interbank" => PALETTE[5],
        "cmr" => PALETTE[6],
        "io" => PALETTE[2],
        other => PALETTE[other.bytes().fold(0usize, |h, b| h.wrapping_mul(31).wrapping_add(b.into())) % PALETTE.len()],
    }
}

// Botones y etiquetas ---------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Default)]
pub enum Variant {
    #[default]
    Primary,
    Secondary,
    Danger,
    /// Solo texto, dentro del contenido.
    Link,
    /// Lo mismo, para lo que quita o borra.
    DangerLink,
}

#[component]
pub fn Button(
    #[props(default)] variant: Variant,
    #[props(default)] loading: bool,
    #[props(default)] disabled: bool,
    /// Envía el formulario que lo contiene.
    #[props(default)]
    submit: bool,
    #[props(default)] id: Option<String>,
    /// Nombre para lectores de pantalla, cuando el texto solo no alcanza.
    #[props(default)]
    label: Option<String>,
    /// Si muestra u oculta algo: si ahora se ve.
    #[props(default)]
    expanded: Option<bool>,
    /// Lo que explica al pasar encima.
    #[props(default)]
    title: Option<String>,
    #[props(default)] onclick: Option<EventHandler<MouseEvent>>,
    children: Element,
) -> Element {
    let kind = match variant {
        Variant::Primary => "button__btn button__primary",
        Variant::Secondary => "button__btn button__secondary",
        Variant::Danger => "button__btn button__danger",
        Variant::Link => "button__btn button__link",
        Variant::DangerLink => "button__btn button__link button__link-danger",
    };
    rsx! {
        button {
            id,
            class: kind,
            r#type: if submit { "submit" } else { "button" },
            disabled: disabled || loading,
            aria_busy: loading,
            aria_label: label,
            aria_expanded: expanded,
            title,
            onclick: move |e| {
                if let Some(h) = &onclick {
                    h.call(e);
                }
            },
            if loading {
                span { class: "button__spinner", aria_hidden: true }
            } else {
                {children}
            }
        }
    }
}

/// Una categoría: su color y su nombre.
#[component]
pub fn Badge(label: String, color: String) -> Element {
    rsx! {
        span { class: "badge__badge",
            span { class: "badge__dot", style: "background:{color}" }
            span { class: "badge__text", "{label}" }
        }
    }
}

const CROSS: &str = "M5 5l10 10M15 5L5 15";
/// Flecha que sale de un recuadro: abre el navegador.
pub const EXTERNAL: &str = "M8 5H5a1 1 0 0 0-1 1v9a1 1 0 0 0 1 1h9a1 1 0 0 0 1-1v-3M11 4h5v5M16 4l-7 7";

#[component]
pub fn Icon(d: &'static str) -> Element {
    rsx! {
        svg {
            view_box: "0 0 20 20",
            fill: "none",
            stroke: "currentColor",
            stroke_width: "1.6",
            stroke_linecap: "round",
            stroke_linejoin: "round",
            "aria-hidden": "true",
            path { d }
        }
    }
}

/// La equis que cierra o quita algo.
#[component]
pub fn Cross() -> Element {
    rsx! { Icon { d: CROSS } }
}

/// Botón de solo ícono; `label` es su nombre y lo que se lee al pasar encima.
#[component]
pub fn IconButton(
    label: String,
    d: &'static str,
    #[props(default)] disabled: bool,
    #[props(default)] pressed: Option<bool>,
    onclick: EventHandler<()>,
) -> Element {
    rsx! {
        button {
            r#type: "button",
            class: "icon-button__button",
            aria_label: "{label}",
            aria_pressed: pressed,
            title: "{label}",
            disabled,
            onclick: move |_| onclick.call(()),
            Icon { d }
        }
    }
}

/// Pastilla que se prende y se apaga: categorías, tipos, filtros.
#[component]
pub fn Chip(
    label: String,
    #[props(default)] active: bool,
    #[props(default)] color: Option<String>,
    onclick: EventHandler<()>,
) -> Element {
    let style = color.filter(|_| active).map(|c| format!("--chip:{c}"));
    rsx! {
        button {
            r#type: "button",
            class: cx(&[("chip__chip", true), ("chip__active", active)]),
            style,
            aria_pressed: active,
            onclick: move |_| onclick.call(()),
            "{label}"
        }
    }
}

#[component]
pub fn Card(#[props(default)] class: String, #[props(default)] title: Option<String>, children: Element) -> Element {
    rsx! {
        section { class: "card__card {class}",
            if let Some(t) = title {
                h2 { class: "card__title", "{t}" }
            }
            {children}
        }
    }
}

// Pantalla ------------------------------------------------------------------------

pub const SIDEBAR: &str = "ui.sidebar_collapsed";

/// El esqueleto de toda pantalla: una barra fija con el título y los controles, el
/// contenido que se desplaza debajo, un panel al costado y un pie.
#[component]
pub fn Screen(
    title: String,
    /// Para qué sirve, encima del contenido.
    #[props(default)]
    lead: Option<String>,
    /// Qué se está mirando (mes, año): junto al título.
    #[props(default = VNode::empty())]
    tools: Element,
    /// Qué se puede hacer: a la derecha.
    #[props(default = VNode::empty())]
    actions: Element,
    /// Filtros, en una segunda fila.
    #[props(default = VNode::empty())]
    strip: Element,
    /// El detalle de lo elegido (`Inspector`).
    #[props(default = VNode::empty())]
    inspector: Element,
    /// Lo que queda fijo abajo.
    #[props(default = VNode::empty())]
    footer: Element,
    /// El contenido llega a los bordes: listas y tablas.
    #[props(default)]
    flush: bool,
    /// Textos y formularios, que no ganan nada con todo el ancho.
    #[props(default)]
    narrow: bool,
    children: Element,
) -> Element {
    let app = use_app();
    let collapsed = app.read(|db| db.setting(SIDEBAR)).ok().flatten() == Some(true);
    rsx! {
        div { class: "screen__screen",
            header { class: "screen__bar",
                Grip {}
                IconButton {
                    label: if collapsed { "Expandir menú" } else { "Contraer menú" },
                    d: "M3.5 4.5h13a1 1 0 0 1 1 1v9a1 1 0 0 1-1 1h-13a1 1 0 0 1-1-1v-9a1 1 0 0 1 1-1zM7.5 4.5v11",
                    pressed: collapsed,
                    onclick: move |()| {
                        app.write(|db| db.set_setting(SIDEBAR, &!collapsed));
                    },
                }
                h1 { class: "screen__title", "{title}" }
                div { class: "screen__tools", {tools} }
                div { class: "screen__actions", {actions} }
            }
            div { class: "screen__strip", {strip} }
            div { class: "screen__middle",
                div { class: cx(&[("screen__body", true), ("screen__flush", flush), ("screen__narrow", narrow)]), id: "contenido",
                    if let Some(text) = lead {
                        p { class: "screen__lead", "{text}" }
                    }
                    {children}
                }
                {inspector}
            }
            {footer}
        }
    }
}

/// El detalle de lo elegido en una lista, al costado y sin taparla.
#[component]
pub fn Inspector(
    title: String,
    onclose: EventHandler<()>,
    /// Botones siempre a la vista.
    #[props(default = VNode::empty())]
    footer: Element,
    children: Element,
) -> Element {
    rsx! {
        aside {
            class: "inspector__panel",
            aria_label: "{title}",
            onkeydown: move |e| {
                if e.key() == Key::Escape {
                    e.prevent_default();
                    onclose.call(());
                }
            },
            header { class: "inspector__head",
                h2 { class: "inspector__title", "{title}" }
                button {
                    r#type: "button",
                    class: "drawer__close-button inspector__close",
                    aria_label: "Cerrar",
                    title: "Cerrar",
                    onclick: move |_| onclose.call(()),
                    Cross {}
                }
            }
            div { class: "inspector__body", {children} }
            footer { class: "inspector__foot", {footer} }
        }
    }
}

/// Lo que se ve cuando todavía no hay nada; `children` es qué hacer para empezar.
#[component]
pub fn Empty(title: String, #[props(default)] text: Option<String>, children: Element) -> Element {
    rsx! {
        div { class: "page__empty",
            p { class: "page__empty-title", "{title}" }
            if let Some(text) = text {
                p { "{text}" }
            }
            div { style: "margin-top:var(--spacing-md)", {children} }
        }
    }
}

// Campos --------------------------------------------------------------------------

#[component]
pub fn TextField(
    label: String,
    value: String,
    oninput: EventHandler<String>,
    #[props(default)] error: Option<String>,
    #[props(default)] placeholder: String,
    #[props(default = "text".to_owned())] kind: String,
    #[props(default)] autofocus: bool,
    #[props(default)] name: String,
    #[props(default)] disabled: bool,
    #[props(default)] hint: Option<String>,
) -> Element {
    let id = use_uid("campo");
    let message = format!("{id}-mensaje");
    let described = error.is_some() || hint.is_some();
    rsx! {
        div { class: "text-field__group",
            label { class: "text-field__label", r#for: "{id}", "{label}" }
            input {
                id: "{id}",
                class: cx(&[("text-field__field", true), ("text-field__field-error", error.is_some())]),
                r#type: kind,
                name,
                value,
                placeholder,
                disabled,
                autocomplete: "off",
                autofocus,
                aria_invalid: error.is_some(),
                aria_describedby: described.then(|| message.clone()),
                oninput: move |e| oninput.call(e.value()),
            }
            if let Some(e) = &error {
                span { id: "{message}", class: "text-field__error", role: "alert", "{e}" }
            } else if let Some(h) = &hint {
                span { id: "{message}", class: "page__hint", "{h}" }
            }
        }
    }
}

/// Monto con su lectura ya hecha: el texto se guarda tal cual para no pelear con
/// quien escribe, y `parse_amount` lo convierte al enviar.
///
/// Una coma con una o dos cifras detrás es decimal: "750,50" son 750 con 50, no
/// 75,050. Con tres ("1,500") separa miles.
pub fn parse_amount(text: &str) -> Option<Cents> {
    let text = text.trim().trim_start_matches("S/").trim_start_matches("US$").trim();
    let amount = match text.rsplit_once(',') {
        Some((int, cents)) if (1..=2).contains(&cents.len()) => Cents::parse(&format!("{}.{cents}", int.replace('.', ""))),
        _ => Cents::parse(text),
    };
    amount.filter(|c| c.is_positive())
}
pub fn parse_rate(text: &str) -> Option<FxRate> {
    FxRate::parse(&text.replace(',', ".")).filter(|r| r.0 > 0)
}

#[component]
pub fn DateField(
    label: String,
    value: Option<NaiveDate>,
    onchange: EventHandler<Option<NaiveDate>>,
    #[props(default)] name: String,
) -> Element {
    let id = use_uid("fecha");
    rsx! {
        div { class: "text-field__group",
            label { class: "text-field__label", r#for: "{id}", "{label}" }
            input {
                id: "{id}",
                class: "text-field__field",
                r#type: "date",
                name,
                value: value.map(|d| d.to_string()).unwrap_or_default(),
                onchange: move |e| onchange.call(caudal_core::dates::parse_date(&e.value())),
            }
        }
    }
}

/// Lista desplegable del sistema, para formularios.
#[component]
pub fn SelectField(
    label: String,
    value: String,
    /// (valor, texto)
    options: Vec<(String, String)>,
    onchange: EventHandler<String>,
    #[props(default)] name: String,
) -> Element {
    let id = use_uid("lista");
    rsx! {
        div { class: "text-field__group",
            label { class: "text-field__label", r#for: "{id}", "{label}" }
            select {
                id: "{id}",
                class: "text-field__field",
                name,
                onchange: move |e| onchange.call(e.value()),
                for (v, text) in options {
                    option { key: "{v}", value: "{v}", selected: v == value, "{text}" }
                }
            }
        }
    }
}

/// Casilla con su texto al lado.
#[component]
pub fn Checkbox(label: String, checked: bool, onchange: EventHandler<bool>, #[props(default)] name: String) -> Element {
    rsx! {
        label { style: "display:flex;gap:var(--spacing-sm);align-items:center;cursor:pointer",
            input { r#type: "checkbox", name, checked, onchange: move |e| onchange.call(e.checked()) }
            span { "{label}" }
        }
    }
}

#[component]
pub fn SearchField(value: String, oninput: EventHandler<String>, label: String) -> Element {
    rsx! {
        div { class: "search-field__wrapper",
            svg {
                class: "search-field__icon",
                view_box: "0 0 16 16",
                fill: "none",
                stroke: "currentColor",
                stroke_width: "1.6",
                stroke_linecap: "round",
                circle { cx: "7", cy: "7", r: "5" }
                path { d: "M11 11l3.5 3.5" }
            }
            input {
                r#type: "search",
                class: "search-field__field",
                value: "{value}",
                placeholder: "{label}",
                aria_label: "{label}",
                oninput: move |e| oninput.call(e.value()),
            }
            if !value.is_empty() {
                button {
                    r#type: "button",
                    class: "search-field__clear",
                    aria_label: "Limpiar búsqueda",
                    onclick: move |_| oninput.call(String::new()),
                    Cross {}
                }
            }
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct Choice {
    pub value: String,
    pub label: String,
    pub color: Option<String>,
}

impl Choice {
    pub fn new(value: impl Into<String>, label: impl Into<String>) -> Self {
        Self { value: value.into(), label: label.into(), color: None }
    }
    pub fn color(self, color: impl Into<String>) -> Self {
        Self { color: Some(color.into()), ..self }
    }
}

/// Filtro con panel desplegable: "Categoría: Todas".
#[component]
pub fn FilterSelect(
    label: String,
    all_label: String,
    value: Option<String>,
    options: Vec<Choice>,
    onchange: EventHandler<Option<String>>,
    #[props(default)] searchable: bool,
) -> Element {
    let mut open = use_signal(|| false);
    let selected = value.as_ref().and_then(|v| options.iter().find(|o| o.value == *v)).cloned();
    let shown = selected.as_ref().map_or(all_label.clone(), |s| s.label.clone());
    rsx! {
        div { class: "popover__anchor",
            button {
                r#type: "button",
                class: cx(&[("filter-select__trigger", true), ("filter-select__trigger-active", selected.is_some())]),
                aria_haspopup: "dialog",
                aria_expanded: open(),
                aria_label: "{label}: {shown}",
                onclick: move |_| open.toggle(),
                span { class: "filter-select__trigger-label", "{label}" }
                if let Some(choice) = &selected {
                    span { class: "filter-select__trigger-value",
                        if let Some(c) = &choice.color {
                            span { class: "filter-select__dot", style: "background:{c}" }
                        }
                        "{choice.label}"
                    }
                }
                Chevron {}
            }
            if open() {
                Popover { onclose: move |_| open.set(false), label: label.clone(),
                    ChoiceList {
                        label: label.clone(),
                        clear_label: all_label.clone(),
                        value,
                        options,
                        searchable,
                        onpick: move |v| {
                            open.set(false);
                            onchange.call(v);
                        },
                    }
                }
            }
        }
    }
}

#[component]
pub fn Chevron() -> Element {
    rsx! {
        svg { class: "filter-select__chevron", view_box: "0 0 12 12", fill: "none", stroke: "currentColor", stroke_width: "1.6",
            path { d: "M3 4.5l3 3 3-3" }
        }
    }
}

/// Lista para elegir una opción, con buscador si son muchas. Enter elige la
/// primera; `clear_label` agrega la opción "ninguna".
#[component]
pub fn ChoiceList(
    label: String,
    options: Vec<Choice>,
    #[props(default)] value: Option<String>,
    #[props(default)] clear_label: Option<String>,
    #[props(default)] searchable: bool,
    onpick: EventHandler<Option<String>>,
) -> Element {
    let mut query = use_signal(String::new);
    let needle = fold(query.read().trim());
    let shown: Vec<Choice> = options.into_iter().filter(|o| fold(&o.label).contains(&needle)).collect();
    let first = shown.first().map(|o| o.value.clone());
    let search = format!("Buscar {}", label.to_lowercase());
    rsx! {
        div { class: "filter-select__panel",
            if searchable {
                input {
                    class: "filter-select__search",
                    r#type: "search",
                    autofocus: true,
                    value: "{query}",
                    placeholder: "{search}",
                    aria_label: "{search}",
                    oninput: move |e| query.set(e.value()),
                    onkeydown: move |e| {
                        if let (Key::Enter, Some(v)) = (e.key(), &first) {
                            e.prevent_default();
                            onpick.call(Some(v.clone()));
                        }
                    },
                }
            }
            ul { class: "filter-select__list",
                if let Some(text) = clear_label.filter(|_| needle.is_empty()) {
                    ChoiceItem { choice: Choice::new("", text), active: value.is_none(), onpick: move |_| onpick.call(None) }
                    li { class: "filter-select__sep", aria_hidden: true }
                }
                if shown.is_empty() {
                    li { class: "filter-select__empty", "Nada con «{query.read().trim()}»." }
                }
                for o in shown {
                    ChoiceItem {
                        key: "{o.value}",
                        active: value.as_deref() == Some(o.value.as_str()),
                        choice: o.clone(),
                        onpick: move |_| onpick.call(Some(o.value.clone())),
                    }
                }
            }
        }
    }
}

#[component]
fn ChoiceItem(choice: Choice, active: bool, onpick: EventHandler<()>) -> Element {
    rsx! {
        li {
            button {
                r#type: "button",
                class: cx(&[("filter-select__option", true), ("filter-select__option-active", active)]),
                aria_pressed: active,
                onclick: move |_| onpick.call(()),
                if let Some(c) = choice.color {
                    span { class: "filter-select__dot", style: "background:{c}" }
                }
                span { class: "filter-select__option-label", "{choice.label}" }
                if active {
                    svg { class: "filter-select__check", view_box: "0 0 16 16", fill: "none", stroke: "currentColor", stroke_width: "1.8",
                        path { d: "M3.5 8.5l3 3 6-7" }
                    }
                }
            }
        }
    }
}

/// Dos o tres opciones a la vista, una elegida: Gasto / Ingreso.
#[component]
pub fn Segmented<T: Clone + PartialEq + 'static>(
    label: String,
    options: Vec<(T, &'static str)>,
    value: T,
    onchange: EventHandler<T>,
) -> Element {
    rsx! {
        div { class: "segmented__group", role: "group", aria_label: label,
            for (v, text) in options {
                button {
                    r#type: "button",
                    class: cx(&[("segmented__option", true), ("segmented__active", v == value)]),
                    aria_pressed: v == value,
                    onclick: move |_| onchange.call(v.clone()),
                    "{text}"
                }
            }
        }
    }
}

/// Los años que se pueden mirar, del más nuevo al más viejo.
#[component]
pub fn YearPicker(newest: i32, #[props(default = 3)] count: i32, value: i32, onchange: EventHandler<i32>) -> Element {
    rsx! {
        div { class: "segmented__group", role: "group", aria_label: "Año",
            for y in (0..count).map(|i| newest - i) {
                button {
                    key: "{y}",
                    r#type: "button",
                    class: cx(&[("segmented__option", true), ("segmented__active", y == value)]),
                    aria_pressed: y == value,
                    onclick: move |_| onchange.call(y),
                    "{y}"
                }
            }
        }
    }
}

/// Una acción dentro de un menú (`Popover` con `menu__list`).
#[component]
pub fn MenuRow(
    label: String,
    /// Tecla que hace lo mismo.
    #[props(default)]
    keys: String,
    #[props(default)] disabled: bool,
    onclick: EventHandler<()>,
) -> Element {
    rsx! {
        button { r#type: "button", class: "menu__item", role: "menuitem", disabled, onclick: move |_| onclick.call(()),
            span { "{label}" }
            if !keys.is_empty() {
                span { class: "menu__keys", aria_hidden: true, "{keys}" }
            }
        }
    }
}

/// Panel flotante. Sin `at` cuelga del `.popover__anchor` que lo contiene; con
/// `at` se abre en ese punto de la ventana. Se cierra con Escape o clic afuera.
#[component]
pub fn Popover(
    onclose: EventHandler<()>,
    label: String,
    #[props(default)] at: Option<(f64, f64)>,
    /// Cuánto puede medir, para que con `at` no se salga de la ventana.
    #[props(default = (340, 440))]
    room: (u32, u32),
    #[props(default)] align_end: bool,
    /// Se abre hacia arriba: para barras pegadas al borde inferior.
    #[props(default)]
    above: bool,
    children: Element,
) -> Element {
    let id = use_uid("flotante");
    let focus = format!(
        "const p = document.getElementById('{id}'); if (p) (p.querySelector('[autofocus]') || p).focus();"
    );
    let style = match at {
        Some((x, y)) => {
            let (w, h) = room;
            format!("position:fixed;left:min({x:.0}px, calc(100vw - {w}px));top:min({y:.0}px, calc(100vh - {h}px))")
        }
        None if above => "top:auto;bottom:calc(100% + 6px)".to_owned(),
        None => String::new(),
    };
    rsx! {
        div {
            class: "popover__catcher",
            onclick: move |e| {
                e.stop_propagation();
                onclose.call(());
            },
        }
        div {
            id: "{id}",
            class: cx(&[("popover__floating", true), ("popover__floating-end", align_end)]),
            style,
            role: "dialog",
            aria_label: label,
            tabindex: "-1",
            onmounted: move |_| { document::eval(&focus); },
            onclick: move |e| e.stop_propagation(),
            onkeydown: move |e| {
                e.stop_propagation();
                if e.key() == Key::Escape {
                    onclose.call(());
                }
            },
            {children}
        }
    }
}

// Ventanas ---------------------------------------------------------------------------

/// Abre un `<dialog>` nativo: atrapa el foco, tapa lo de atrás y al cerrarse
/// devuelve el foco a donde estaba.
fn use_native_dialog(id: String) -> impl FnMut(Event<MountedData>) {
    let mut app = use_app();
    use_hook(move || *app.sheets.write() += 1);
    use_drop(move || {
        *app.sheets.write() -= 1;
        document::eval("const f = (window.__focusStack || []).pop(); if (f && f.isConnected) f.focus();");
    });
    move |_| {
        document::eval(&format!(
            "const d = document.getElementById('{id}');
             if (d && !d.open) {{
               (window.__focusStack ||= []).push(document.activeElement);
               d.showModal();
               const first = d.querySelector('[autofocus]') || d.querySelector('input, select, textarea') || d;
               first.focus();
             }}"
        ));
    }
}

/// Hoja con un formulario, encima de la ventana. Dibujarla es abrirla:
/// `if abierto() { Drawer { .. } }`.
#[component]
pub fn Drawer(title: String, onclose: EventHandler<()>, #[props(default)] wide: bool, children: Element) -> Element {
    let id = use_uid("panel");
    rsx! {
        dialog {
            id: "{id}",
            class: cx(&[("drawer__panel", true), ("drawer__panel-wide", wide)]),
            aria_labelledby: "{id}-titulo",
            onmounted: use_native_dialog(id.clone()),
            onkeydown: move |e| {
                if e.key() == Key::Escape {
                    e.prevent_default();
                    e.stop_propagation();
                    onclose.call(());
                }
            },
            header { class: "drawer__header",
                h2 { id: "{id}-titulo", class: "drawer__title", "{title}" }
                button {
                    r#type: "button",
                    class: "drawer__close-button",
                    aria_label: "Cerrar",
                    title: "Cerrar",
                    onclick: move |_| onclose.call(()),
                    Cross {}
                }
            }
            div { class: "drawer__body", {children} }
        }
    }
}

#[component]
pub fn Modal(title: String, onclose: EventHandler<()>, children: Element) -> Element {
    let id = use_uid("ventana");
    rsx! {
        dialog {
            id: "{id}",
            class: "modal__card",
            aria_labelledby: "{id}-titulo",
            onmounted: use_native_dialog(id.clone()),
            onkeydown: move |e| {
                if e.key() == Key::Escape {
                    e.prevent_default();
                    e.stop_propagation();
                    onclose.call(());
                }
            },
            h2 { id: "{id}-titulo", class: "modal__title", "{title}" }
            div { class: "modal__body", {children} }
        }
    }
}

/// Pregunta pendiente de `app.ask(..)`. La dibuja el marco de la app.
#[component]
pub fn ConfirmHost() -> Element {
    let mut app = use_app();
    let Some(c) = app.confirm.read().clone() else { return rsx! {} };
    rsx! {
        Modal { title: c.title, onclose: move |_| app.confirm.set(None),
            p { class: "use-confirm__message", "{c.message}" }
            div { class: "use-confirm__actions",
                Button { variant: Variant::Secondary, onclick: move |_| app.confirm.set(None), "Cancelar" }
                Button {
                    variant: Variant::Danger,
                    onclick: move |_| {
                        app.confirm.set(None);
                        (c.on_confirm)();
                    },
                    "{c.action}"
                }
            }
        }
    }
}

/// Aviso de `app.notify(..)`. Se va solo; los errores esperan a que los cierren.
#[component]
pub fn NoticeHost() -> Element {
    let mut app = use_app();
    use_effect(move || {
        let Some(n) = app.notice.read().clone() else { return };
        if n.error {
            return;
        }
        spawn(async move {
            // Con "Deshacer" hace falta más tiempo para llegar al botón.
            let secs = if n.action.is_some() { 8 } else { 4 };
            tokio::time::sleep(std::time::Duration::from_secs(secs)).await;
            if app.notice.peek().as_ref().is_some_and(|x| x.id == n.id) {
                app.notice.set(None);
            }
        });
    });
    let notice = app.notice.read().clone();
    rsx! {
        div { class: "notify__region", role: "status", aria_live: "polite",
            if let Some(n) = notice {
                div { key: "{n.id}", class: cx(&[("notify__notice", true), ("notify__error", n.error)]),
                    span { class: "notify__message", "{n.text}" }
                    if let Some((text, on_click)) = n.action {
                        button {
                            r#type: "button",
                            class: "notify__action",
                            onclick: move |_| {
                                app.notice.set(None);
                                on_click();
                            },
                            "{text}"
                        }
                    }
                    button {
                        r#type: "button",
                        class: "notify__close",
                        aria_label: "Cerrar aviso",
                        onclick: move |_| app.notice.set(None),
                        Cross {}
                    }
                }
            }
        }
    }
}

// Meses y gráficos -----------------------------------------------------------------------

/// Qué mes se mira, con flechas y vuelta al actual. `children` es el nombre del
/// período. `None` = no es un mes suelto: las flechas no tienen de dónde partir.
#[component]
pub fn PeriodNav(month: Option<Period>, current: Period, onchange: EventHandler<Period>, children: Element) -> Element {
    let step = move |by: i32| {
        if let Some(p) = month {
            onchange.call(p.shift(by));
        }
    };
    use_command(move |c| match c {
        Command::PreviousMonth => step(-1),
        Command::NextMonth => step(1),
        Command::ThisMonth => onchange.call(current),
        _ => {}
    });
    rsx! {
        div { class: "month-nav__month-nav", role: "group", aria_label: "Período",
            IconButton { label: "Mes anterior", d: "M12.5 5l-5 5 5 5", disabled: month.is_none(), onclick: move |()| step(-1) }
            {children}
            IconButton { label: "Mes siguiente", d: "M7.5 5l5 5-5 5", disabled: month.is_none(), onclick: move |()| step(1) }
            button {
                r#type: "button",
                class: "month-nav__today",
                disabled: month == Some(current),
                onclick: move |_| onchange.call(current),
                "Este mes"
            }
        }
    }
}

/// Lista de meses para un `SelectField`, del más nuevo al más viejo.
pub fn month_options(newest: Period, count: i32) -> Vec<(String, String)> {
    (0..count).map(|i| newest.shift(-i)).map(|p| (p.to_string(), format!("{} {}", MONTHS[p.month as usize - 1], p.year))).collect()
}

#[component]
pub fn StatCard(label: String, amount: String, #[props(default)] tone: Tone) -> Element {
    let class = match tone {
        Tone::Income => "stat-card__card stat-card__income",
        Tone::Expense => "stat-card__card",
        Tone::Positive => "stat-card__card stat-card__positive",
        Tone::Negative => "stat-card__card stat-card__negative",
    };
    rsx! {
        div { class,
            span { class: "stat-card__label", "{label}" }
            span { class: "stat-card__amount", "{amount}" }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Default)]
pub enum Tone {
    Income,
    Expense,
    #[default]
    Positive,
    Negative,
}

#[derive(Clone, PartialEq)]
pub struct Bar {
    pub key: String,
    pub label: String,
    pub value: Cents,
    pub color: String,
}

/// Barras horizontales ordenadas. Con `onselect`, cada fila es un botón.
#[component]
pub fn BarChart(data: Vec<Bar>, currency: Currency, #[props(default)] onselect: Option<EventHandler<String>>) -> Element {
    let max = data.iter().map(|d| d.value.0).max().unwrap_or(0).max(1);
    rsx! {
        div { class: "bar-chart__chart",
            for d in data {
                {
                    // Un mínimo de 4 % para que lo pequeño no desaparezca.
                    let width = (d.value.0 as f64 / max as f64 * 100.0).max(4.0);
                    let amount = caudal_core::money::format_money(currency, d.value);
                    let row = rsx! {
                        span { class: "bar-chart__label", "{d.label}" }
                        span { class: "bar-chart__track",
                            span { class: "bar-chart__bar", style: "width:{width:.1}%;background:{d.color}" }
                        }
                        span { class: "bar-chart__value", "{amount}" }
                    };
                    match onselect {
                        Some(h) => rsx! {
                            button { key: "{d.key}", r#type: "button", class: "bar-chart__row", aria_label: "{d.label}: {amount}", onclick: move |_| h.call(d.key.clone()), {row} }
                        },
                        None => rsx! { div { key: "{d.key}", class: "bar-chart__row", {row} } },
                    }
                }
            }
        }
    }
}

#[derive(Clone, PartialEq)]
pub struct Series {
    pub name: String,
    pub color: String,
    /// Color de los valores negativos, si es otro.
    pub negative: Option<String>,
    pub values: Vec<Cents>,
}

/// Columnas por mes. Lo negativo baja de la línea de cero.
#[component]
pub fn ColumnChart(
    periods: Vec<Period>,
    series: Vec<Series>,
    currency: Currency,
    #[props(default)] active: Option<Period>,
    #[props(default)] onselect: Option<EventHandler<Period>>,
    #[props(default = 168)] height: u32,
) -> Element {
    let values = || series.iter().flat_map(|s| s.values.iter().map(|v| v.0));
    let up = values().max().unwrap_or(0).max(0);
    let down = -values().min().unwrap_or(0).min(0);
    let positive = if up + down == 0 { 1.0 } else { up as f64 / (up + down) as f64 };
    let bar = move |v: i64| {
        let reference = if v > 0 { up } else { down };
        if v == 0 || reference == 0 { 0.0 } else { (v.abs() as f64 / reference as f64 * 100.0).max(2.0) }
    };
    let above = positive * 100.0;
    let below = 100.0 - above;
    rsx! {
        div { class: "column-chart__chart",
            if series.len() > 1 {
                div { class: "column-chart__legend",
                    for s in series.iter() {
                        span { key: "{s.name}", class: "column-chart__legend-item",
                            span { class: "column-chart__legend-dot", style: "background:{s.color}" }
                            "{s.name}"
                        }
                    }
                }
            }
            div { class: "column-chart__plot", style: "height:{height}px",
                div { class: "column-chart__zero-line", style: "top:{above:.2}%" }
                div { class: "column-chart__columns",
                    for (i, p) in periods.iter().copied().enumerate() {
                        {
                            let readout = series
                                .iter()
                                .map(|s| format!("{}: {}", s.name, caudal_core::money::format_money(currency, s.values.get(i).copied().unwrap_or_default())))
                                .collect::<Vec<_>>()
                                .join(", ");
                            let class = cx(&[
                                ("column-chart__column", true),
                                ("column-chart__clickable", onselect.is_some()),
                                ("column-chart__active", active == Some(p)),
                            ]);
                            rsx! {
                                button {
                                    key: "{p}",
                                    r#type: "button",
                                    class,
                                    title: "{p.label()} · {readout}",
                                    aria_label: "{p.label()}. {readout}",
                                    disabled: onselect.is_none(),
                                    onclick: move |_| if let Some(h) = onselect { h.call(p) },
                                    span { class: "column-chart__above", style: "height:{above:.2}%",
                                        for s in series.iter() {
                                            {
                                                let v = s.values.get(i).map_or(0, |v| v.0);
                                                rsx! {
                                                    span { key: "{s.name}", class: "column-chart__bar-slot",
                                                        if v > 0 { span { class: "column-chart__bar-up", style: "height:{bar(v):.1}%;background:{s.color}" } }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    span { class: "column-chart__below", style: "height:{below:.2}%",
                                        for s in series.iter() {
                                            {
                                                let v = s.values.get(i).map_or(0, |v| v.0);
                                                let color = s.negative.as_ref().unwrap_or(&s.color);
                                                rsx! {
                                                    span { key: "{s.name}", class: "column-chart__bar-slot",
                                                        if v < 0 { span { class: "column-chart__bar-down", style: "height:{bar(v):.1}%;background:{color}" } }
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
            div { class: "column-chart__axis",
                for p in periods {
                    span { key: "{p}", class: cx(&[("column-chart__axis-label", true), ("column-chart__axis-label-active", active == Some(p))]), "{p.abbrev()}" }
                }
            }
        }
    }
}

/// Avance de 0 a 1; `None` = no se sabe cuánto falta.
#[component]
pub fn ProgressBar(value: Option<f64>, label: String) -> Element {
    let percent = value.map(|v| (v.clamp(0.0, 1.0) * 100.0).round() as i64);
    rsx! {
        div { class: "progress-bar__wrap",
            p { class: "progress-bar__label", "{label}" }
            div { class: "progress-bar__track", role: "progressbar", aria_label: "{label}", aria_valuemin: 0, aria_valuemax: 100, aria_valuenow: percent,
                match percent {
                    Some(p) => rsx! { div { class: "progress-bar__fill", style: "width:{p}%" } },
                    None => rsx! { div { class: "progress-bar__indeterminate" } },
                }
            }
        }
    }
}

#[component]
pub fn Logo(#[props(default = 22)] size: u32) -> Element {
    rsx! {
        svg { width: "{size}", height: "{size}", view_box: "0 0 32 32", fill: "none", "aria-hidden": "true",
            rect { width: "32", height: "32", rx: "7", fill: "#a85639" }
            g { stroke: "#ffffff", stroke_width: "3.6", stroke_linecap: "round",
                path { d: "M7.5 8C13 8 13 16 17 16" }
                path { d: "M7.5 24C13 24 13 16 17 16" }
                path { d: "M16.5 16H24.5", stroke_width: "4.4" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn la_coma_decimal_no_multiplica_el_monto_por_cien() {
        let cents = |text| parse_amount(text).map(|c| c.0);
        assert_eq!(cents("750,50"), Some(75_050));
        assert_eq!(cents("S/ 750,5"), Some(75_050));
        assert_eq!(cents("1.500,50"), Some(150_050));
        assert_eq!(cents("1,500"), Some(150_000));
        assert_eq!(cents("US$ 1,500.50"), Some(150_050));
        assert_eq!(cents("25.50"), Some(2_550));
        assert_eq!((cents("0"), cents("nada"), cents("")), (None, None, None));
        assert_eq!(parse_rate("3,75"), parse_rate("3.75"));
        assert!(parse_rate("3.75").is_some());
    }
}
