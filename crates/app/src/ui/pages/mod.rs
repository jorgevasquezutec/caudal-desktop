//! Una pantalla por archivo.

pub mod accounts;
pub mod allocations;
pub mod budgets;
pub mod assistant;
pub mod dashboard;
pub mod deductions;
pub mod inbox;
pub mod movements;
pub mod people;
pub mod receivables;
pub mod recurring;
pub mod review;
pub mod rules;
pub mod settings;
pub mod taxes;

use crate::ui::state::{use_app, Route};
use dioxus::prelude::*;

/// Dibuja la pantalla de la ruta actual.
#[component]
pub fn Current() -> Element {
    let app = use_app();
    let route = app.route.read().clone();
    match route {
        Route::Movements(query) => rsx! { movements::Movements { query } },
        Route::Dashboard => rsx! { dashboard::Dashboard {} },
        Route::Review => rsx! { review::Review {} },
        Route::Budgets => rsx! { budgets::Budgets {} },
        Route::Accounts => rsx! { accounts::Accounts {} },
        Route::People => rsx! { people::People {} },
        Route::Receivables => rsx! { receivables::Receivables {} },
        Route::Allocations => rsx! { allocations::Allocations {} },
        Route::Taxes => rsx! { taxes::Taxes {} },
        Route::Deductions => rsx! { deductions::Deductions {} },
        Route::Inbox => rsx! { inbox::Inbox {} },
        Route::Rules => rsx! { rules::Rules {} },
        Route::Recurring => rsx! { recurring::Recurring {} },
        Route::Agents => rsx! { assistant::Assistant {} },
        Route::Settings => rsx! { settings::Settings {} },
    }
}
