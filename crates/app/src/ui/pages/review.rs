//! Por revisar: lo que llegó solo y falta confirmar. Todo cuenta en los totales,
//! revisado o no; aquí se corrige la categoría o se le da el visto bueno.

use super::movements::{apply_bulk, MovementsTabs};
use super::rules::plural;
use crate::ui::kit::{cx, provider_color, Button, Variant};
use crate::ui::pickers::{offer_rule, CategoryChips, RuleOffer, RuleOfferBar, TagPicker};
use crate::ui::state::{use_app, App, Route};
use caudal_core::dates::{lima_date, lima_time, short_date};
use caudal_core::models::{Category, ExclusionReason, Movement, MovementKind, MovementSource};
use caudal_core::money::{format_money, Cents, Currency};
use caudal_core::services::movements::{self, Bulk, Filter};
use caudal_core::services::receivables::{self, Receivable, Status};
use caudal_core::services::repeated::{self, Pair};
use caudal_core::services::{categories, changes, exclusion};
use caudal_core::text::fold;
use dioxus::prelude::*;

const PAGE: usize = 50;
const CARDS_DISMISSED: &str = "ui.card_payments_dismissed";

fn title_of(m: &Movement) -> String {
    m.counterparty.clone().or_else(|| m.note.clone()).unwrap_or_else(|| "Sin detalle".into())
}

/// Nombre sin tildes, signos ni espacios de más, para comparar.
fn plain_name(text: &str) -> String {
    fold(text).split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}

/// Los seguidos del mismo comercio se revisan juntos, si están en lo mismo:
/// tipo, moneda, categoría y si cuentan o no.
fn group(items: Vec<Movement>) -> Vec<Vec<Movement>> {
    let mut groups: Vec<Vec<Movement>> = vec![];
    for m in items {
        let name = |m: &Movement| plain_name(m.counterparty.as_deref().unwrap_or_default());
        match groups.last_mut() {
            Some(g)
                if !name(&m).is_empty()
                    && name(&g[0]) == name(&m)
                    && (g[0].kind, g[0].currency, g[0].excluded) == (m.kind, m.currency, m.excluded)
                    && g[0].category_id == m.category_id =>
            {
                g.push(m)
            }
            _ => groups.push(vec![m]),
        }
    }
    groups
}

/// El por cobrar que este ingreso parece pagar: mismo cliente (la primera
/// palabra de su nombre) o justo el monto que toca.
fn owed_by<'a>(m: &Movement, open: &'a [Receivable]) -> Option<&'a Receivable> {
    if m.kind != MovementKind::Income || m.excluded {
        return None;
    }
    let who = plain_name(m.counterparty.as_deref().unwrap_or_default());
    open.iter().find(|r| {
        let name = plain_name(&r.counterparty);
        let word = name.split(' ').find(|w| w.chars().count() >= 3);
        r.currency == m.currency && (r.next_amount == Some(m.amount) || word.is_some_and(|w| who.contains(w)))
    })
}

#[component]
pub fn Review() -> Element {
    let app = use_app();
    let mut shown = use_signal(|| PAGE);
    let offer = use_signal(|| None::<RuleOffer>);
    let pending = Filter { reviewed: Some(false), ..Default::default() };
    let total = app.read(|db| movements::count(db, &pending))?;
    let items = app.read(|db| movements::list(db, &Filter { limit: Some(shown()), ..pending.clone() }))?;
    let suggested = app.read(|db| movements::suggest_categories(db, &items))?;
    let all_categories = app.read(categories::list)?;
    let receivables = app.read(receivables::list)?;
    let repeated = app.read(repeated::pairs)?;
    let linked = |m: &Movement| receivables.iter().any(|r| r.payments.iter().any(|p| p.movement_id == m.id));
    let open: Vec<Receivable> = receivables.iter().filter(|r| r.status == Status::Open).cloned().collect();
    let more = total > items.len();
    let groups: Vec<_> = group(items)
        .into_iter()
        .map(|items| {
            let id = items.iter().find_map(|m| suggested.get(&m.id));
            let category = all_categories.iter().find(|c| Some(&c.id) == id).cloned();
            let owed = match items.as_slice() {
                [only] if !linked(only) => owed_by(only, &open).cloned(),
                _ => None,
            };
            (items, category, owed)
        })
        .collect();

    let mark_all = move |_| {
        let what = if total == 1 { "revisado" } else { "revisados" };
        app.ask(
            "Marcar todo como revisado",
            format!("¿Marcar {total} como {what}? Seguirán contando en tus totales; podrás deshacerlo."),
            "Marcar todo",
            move || {
                let Some(ids) = app.write(movements::review_all) else { return };
                let text = plural(ids.len(), "movimiento marcado como revisado.", "movimientos marcados como revisados.");
                app.notify_action(text, "Deshacer", move || {
                    app.write(|db| movements::set_reviewed(db, &ids, false));
                });
            },
        );
    };
    rsx! {
        div { class: "review__page",
            div { class: "review__page-head", h1 { "Movimientos" } }
            MovementsTabs { active: Route::Review }
            CardPayments {}
            if !repeated.is_empty() {
                Repeated { pairs: repeated.clone() }
            }
            if total == 0 && repeated.is_empty() {
                div { class: "review__empty",
                    h2 { "Todo revisado" }
                    p { "Los movimientos nuevos de tus correos aparecerán acá para que los confirmes." }
                }
            } else if total > 0 {
                div { class: "review__list-head",
                    p { class: "review__hint",
                        "Elige la categoría correcta o toca «Listo» si está bien. Todo cuenta en tus totales, lo hayas revisado o no."
                    }
                    Button { variant: Variant::Secondary, onclick: mark_all, "Marcar todo como revisado" }
                }
                ul { class: "review__list",
                    for (items, suggested, owed) in groups {
                        Group { key: "{items[0].id}", items, suggested, owed, offer }
                    }
                }
                if more {
                    div { class: "review__load-more",
                        Button { variant: Variant::Secondary, onclick: move |_| shown += PAGE, "Cargar más" }
                    }
                }
            }
            if offer.read().is_some() {
                div { class: "review__offer-dock", RuleOfferBar { offer } }
            }
        }
    }
}

/// Pagos de tarjeta antiguos que todavía suman como gasto. Nada cambia hasta
/// que la persona lo pide.
#[component]
fn CardPayments() -> Element {
    let app = use_app();
    if app.read(|db| db.setting(CARDS_DISMISSED))? == Some(true) {
        return rsx! {};
    }
    let found = app.read(exclusion::card_payment_candidates)?;
    if found.is_empty() {
        return rsx! {};
    }
    let count = found.len();
    let what = if count == 1 { "pago de tarjeta que suma" } else { "pagos de tarjeta que suman" };
    let sums: Vec<String> = Currency::ALL
        .into_iter()
        .filter_map(|c| {
            let sum: Cents = found.iter().filter(|m| m.currency == c).map(|m| m.amount).sum();
            sum.is_positive().then(|| format_money(c, sum))
        })
        .collect();
    let sums = sums.join(" + ");
    let ids = ids_of(&found);
    let exclude = move |_| {
        let ids = ids.clone();
        if app.write(|db| exclusion::exclude(db, &ids, ExclusionReason::CardPayment)).is_none() {
            return;
        }
        let text = plural(ids.len(), "pago salió de los totales.", "pagos salieron de los totales.");
        app.notify_action(text, "Deshacer", move || {
            app.write(|db| exclusion::include(db, &ids));
        });
    };
    rsx! {
        section { class: "review__notice", aria_label: "Pagos de tarjeta encontrados",
            div { class: "review__notice-text",
                p { class: "review__notice-title", "Encontramos {count} {what} {sums} a tus gastos" }
                p { class: "review__notice-detail",
                    "Pagar la tarjeta no es un gasto nuevo: las compras ya se contaron cuando las hiciste. Puedes deshacerlo después."
                }
            }
            div { class: "review__notice-actions",
                Button { onclick: exclude, {if count == 1 { "Sacarlo de los totales" } else { "Sacarlos de los totales" }} }
                button {
                    r#type: "button",
                    class: "review__link-button",
                    onclick: move |_| {
                        app.write(|db| db.set_setting(CARDS_DISMISSED, &true));
                    },
                    "Ahora no"
                }
            }
        }
    }
}

/// Cuántos pares se muestran a la vez.
const PAIRS: usize = 5;

/// El mismo pago, anotado y avisado por el banco: suman los dos hasta que la
/// persona decide.
#[component]
fn Repeated(pairs: Vec<Pair>) -> Element {
    let app = use_app();
    let count = pairs.len();
    let named = |m: &Movement| format!("«{}» del {}", title_of(m), short_date(lima_date(m.occurred_at)));
    let join = move |p: &Pair| {
        let joined = app.write(|db| changes::undoable(db, || repeated::merge(db, &p.from_bank.id, &p.noted.id)));
        if let Some((kept, undo)) = joined {
            app.notify_action(format!("«{}» quedó una sola vez.", title_of(&kept)), "Deshacer", move || {
                app.write(|db| undo.apply(db));
            });
        }
    };
    let keep = move |p: &Pair| {
        let (bank, noted) = (p.from_bank.id.clone(), p.noted.id.clone());
        if app.write(|db| repeated::keep_both(db, &bank, &noted)).is_some() {
            app.notify_action("Quedan los dos: son pagos distintos.", "Deshacer", move || {
                app.write(|db| repeated::ask_again(db, &bank, &noted));
            });
        }
    };
    rsx! {
        section { class: "review__notice", aria_label: "Pagos que pueden estar repetidos",
            div { class: "review__notice-text",
                p { class: "review__notice-title",
                    if count == 1 { "Puede que un pago esté dos veces" } else { "Puede que {count} pagos estén dos veces" }
                }
                p { class: "review__notice-detail", "Ya lo tenías anotado y también llegó de tu banco. Mientras no decidas, suman los dos." }
            }
            ul { class: "review__pairs",
                for p in pairs.into_iter().take(PAIRS) {
                    li { key: "{p.from_bank.id}", class: "review__pair",
                        span { "{named(&p.noted)} y {named(&p.from_bank)}, por {format_money(p.noted.currency, p.noted.amount)}" }
                        span { class: "review__notice-actions",
                            button {
                                r#type: "button",
                                class: "review__link-button",
                                onclick: {
                                    let p = p.clone();
                                    move |_| join(&p)
                                },
                                "Es el mismo"
                            }
                            button { r#type: "button", class: "review__link-button", onclick: move |_| keep(&p), "Son distintos" }
                        }
                    }
                }
            }
        }
    }
}

/// Quien usa el teclado sigue en la tarjeta de al lado cuando esta se va.
fn focus_next() {
    document::eval(
        "const row = document.activeElement?.closest('.review__row');
         (row?.nextElementSibling || row?.previousElementSibling)?.querySelector('button')?.focus({ preventScroll: true });",
    );
}

/// Pone la categoría y da por revisado. Tocar la que ya tenía solo confirma.
fn assign(app: App, items: &[Movement], category_id: &str, mut offer: Signal<Option<RuleOffer>>) {
    let Some(category) = app.peek(|db| categories::get(db, category_id)) else { return };
    let (lead, ids) = (&items[0], ids_of(items));
    let text = match items.len() {
        1 => format!("«{}» quedó en {}.", title_of(lead), category.name),
        n => format!("{n} movimientos de «{}» quedaron en {}.", title_of(lead), category.name),
    };
    let change = Bulk { category_id: Some(Some(category.id)), reviewed: Some(true), ..Default::default() };
    focus_next();
    if apply_bulk(app, &ids, &change, text) && lead.category_id.as_deref() != Some(category_id) {
        offer.set(offer_rule(app, lead, category_id));
    }
}

fn ids_of(items: &[Movement]) -> Vec<String> {
    items.iter().map(|m| m.id.clone()).collect()
}

fn when(m: &Movement) -> String {
    let day = short_date(lima_date(m.occurred_at));
    lima_time(m.occurred_at).map_or(day.clone(), |t| format!("{day} · {t}"))
}

/// Un movimiento, o varios seguidos del mismo comercio, por revisar.
#[component]
fn Group(
    items: Vec<Movement>,
    /// Categoría que se propone cuando no tiene.
    suggested: Option<Category>,
    owed: Option<Receivable>,
    offer: Signal<Option<RuleOffer>>,
) -> Element {
    let app = use_app();
    let mut open = use_signal(|| false);
    let lead = items[0].clone();
    let title = title_of(&lead);
    let count = items.len();
    let sign = if lead.kind == MovementKind::Expense { "-" } else { "+" };
    let total: Cents = items.iter().map(|m| m.amount).sum();
    let origin = lead.provider.clone().unwrap_or_else(|| {
        match lead.source {
            MovementSource::Manual => "Manual",
            MovementSource::Statement => "Estado de cuenta",
            MovementSource::Agent => "Asistente",
            MovementSource::Email | MovementSource::AndroidNotification => "Correo",
        }
        .to_owned()
    });
    let excluded = lead.excluded.then_some(match lead.excluded_reason {
        Some(ExclusionReason::CardPayment) => "No contabilizado: pago de tarjeta",
        Some(ExclusionReason::OwnTransfer) => "No contabilizado: transferencia propia",
        None => "No contabilizado",
    });
    // Las etiquetas que todos comparten: cambiar una no toca las demás de cada uno.
    let tag_ids: Vec<String> = lead
        .tags
        .iter()
        .map(|t| t.id.clone())
        .filter(|id| items.iter().all(|m| m.tags.iter().any(|t| t.id == *id)))
        .collect();
    let value = lead.category_id.clone().or_else(|| suggested.as_ref().map(|c| c.id.clone()));
    let done = suggested.as_ref().map_or("Listo".to_owned(), |c| format!("Listo · {}", c.name));

    let pick = {
        let (items, value) = (items.clone(), value.clone());
        move |id: Option<String>| {
            if let Some(id) = id.or(value.clone()) {
                assign(app, &items, &id, offer);
            }
        }
    };
    let retag = {
        let (ids, before) = (ids_of(&items), tag_ids.clone());
        move |after: Vec<String>| {
            let missing = |from: &[String], other: &[String]| from.iter().filter(|x| !other.contains(x)).cloned().collect();
            let change = Bulk {
                add_tag_ids: missing(&after, &before),
                remove_tag_ids: missing(&before, &after),
                ..Default::default()
            };
            app.write(|db| movements::bulk(db, &ids, &change));
        }
    };
    let count_it = {
        let ids = ids_of(&items);
        move |_| {
            app.write(|db| exclusion::include(db, &ids));
        }
    };
    let dont_count = {
        let (ids, title) = (ids_of(&items), title.clone());
        move |_| {
            let text = match count {
                1 => format!("«{title}» ya no cuenta en tus totales."),
                n => format!("{n} movimientos de «{title}» ya no cuentan en tus totales."),
            };
            focus_next();
            apply_bulk(app, &ids, &Bulk { excluded: Some(true), ..Default::default() }, text);
        }
    };
    let confirm = {
        let (items, suggested) = (items.clone(), suggested.clone());
        move |_| match &suggested {
            Some(c) => assign(app, &items, &c.id, offer),
            None => {
                focus_next();
                let change = Bulk { reviewed: Some(true), ..Default::default() };
                apply_bulk(app, &ids_of(&items), &change, "Marcado como revisado");
            }
        }
    };
    rsx! {
        li { class: "review__row",
            div { class: "review__row-top",
                span { class: "review__merchant",
                    "{title}"
                    if count > 1 {
                        span { class: "review__group-count", " · {count} movimientos" }
                    }
                }
                span { class: cx(&[("review__amount", true), ("review__struck", lead.excluded)]),
                    "{sign}{format_money(lead.currency, total)}"
                }
            }
            div { class: "review__meta",
                if count > 1 {
                    button {
                        r#type: "button",
                        class: "review__link-button",
                        aria_expanded: open(),
                        onclick: move |_| open.toggle(),
                        if open() { "Ocultar movimientos" } else { "Ver movimientos" }
                    }
                } else {
                    span { class: "review__time", "{when(&lead)}" }
                }
                Dot {}
                span {
                    class: "review__origin",
                    style: lead.provider.as_deref().map(|p| format!("color:{}", provider_color(p))),
                    "{origin}"
                }
                if let Some(c) = &suggested {
                    Dot {}
                    span { "Categoría sugerida: {c.name}" }
                } else if lead.category_id.is_none() {
                    Dot {}
                    span { class: "review__no-category", "Sin categoría" }
                }
                if let Some(label) = excluded {
                    Dot {}
                    span { "{label}" }
                    if lead.excluded_reason.is_some() {
                        button { r#type: "button", class: "review__link-button", onclick: count_it, "Contabilizar" }
                    }
                }
            }
            if open() && count > 1 {
                ul { class: "review__group-items",
                    for m in items.iter() {
                        li { key: "{m.id}", class: "review__group-item",
                            span { class: "review__time", "{when(m)}" }
                            span { class: "review__time", "{sign}{format_money(m.currency, m.amount)}" }
                        }
                    }
                }
            }
            div { class: "review__row-bottom",
                div { class: "review__chips-col",
                    CategoryChips { kind: lead.kind, value, onpick: pick }
                    TagPicker { selected: tag_ids, onchange: retag }
                }
                div { class: "review__row-actions",
                    if let Some(r) = owed {
                        button {
                            r#type: "button",
                            class: "review__dont-count",
                            title: "Lo vincula como cobro: baja lo que te deben",
                            onclick: {
                                let (r, m) = (r.clone(), lead.clone());
                                move |_| collect(app, &r, &m)
                            },
                            "Es un cobro de {r.counterparty}"
                        }
                    }
                    if !lead.excluded {
                        button {
                            r#type: "button",
                            class: "review__dont-count",
                            title: "Sigue en tus movimientos, pero no suma en totales ni reportes",
                            onclick: dont_count,
                            "No contar"
                        }
                    }
                    button { r#type: "button", class: "review__done", onclick: confirm, "{done}" }
                }
            }
        }
    }
}

#[component]
fn Dot() -> Element {
    rsx! { span { aria_hidden: true, "·" } }
}

/// Enlaza el ingreso como cobro y lo da por revisado.
fn collect(app: App, r: &Receivable, m: &Movement) {
    focus_next();
    let amount = m.amount.min(r.remaining);
    let linked = app.write(|db| {
        db.tx(|| {
            receivables::link_payment(db, &r.id, &m.id, Some(amount))?;
            movements::set_reviewed(db, std::slice::from_ref(&m.id), true)
        })
    });
    if linked.is_some() {
        app.notify(format!("Cobro de {} registrado: {}.", r.counterparty, format_money(m.currency, amount)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use caudal_core::services::movements::NewMovement;
    use caudal_core::Db;

    fn add(db: &Db, new: NewMovement, who: &str) -> Movement {
        movements::create(db, NewMovement { counterparty: Some(who.into()), ..new }).unwrap()
    }

    #[test]
    fn junta_solo_los_seguidos_del_mismo_comercio() {
        let db = Db::in_memory().unwrap();
        let spent = |who| add(&db, NewMovement::expense(Cents(1000)), who);
        let usd = add(&db, NewMovement { currency: Currency::Usd, ..NewMovement::expense(Cents(1000)) }, "Tienda José");
        let list = vec![spent("TIENDA JOSE"), spent("Tienda  José."), usd, spent("Otra"), spent("Tienda José")];
        let sizes: Vec<usize> = group(list).iter().map(Vec::len).collect();
        assert_eq!(sizes, [2, 1, 1, 1]);
        let nameless = vec![spent(""), spent("")];
        assert_eq!(group(nameless).len(), 2, "sin comercio no se sabe si son lo mismo");
    }

    #[test]
    fn reconoce_el_cobro_por_cliente_o_por_monto() {
        let db = Db::in_memory().unwrap();
        let due = vec![(db.today(), Cents(100_000)), (db.today(), Cents(100_000))];
        let open = vec![receivables::create(&db, &receivables::Input::new("Talleres Norte SAC", due)).unwrap()];
        let income = |cents, who| add(&db, NewMovement::income(Cents(cents)), who);
        assert!(owed_by(&income(5_000, "TALLERES NORTE"), &open).is_some());
        assert!(owed_by(&income(100_000, "Transferencia"), &open).is_some());
        assert!(owed_by(&income(5_500, "Otro cliente"), &open).is_none());
        assert!(owed_by(&add(&db, NewMovement::expense(Cents(100_000)), "Talleres Norte"), &open).is_none());
    }
}
