//! Todo lo que se puede pedir desde el chat. Cada operación usa los mismos
//! servicios que las pantallas, y cuenta qué cambió para mostrarlo antes de
//! confirmar.

use super::Effect;
use crate::dates::{lima_date, lima_noon, short_date, Period};
use crate::error::{Error, Result};
use crate::models::{DeductionConcept, ExclusionReason, Movement, MovementKind, Part};
use crate::money::{format_money, Cents, Currency, FxRate, Percent};
use crate::services::accounts::{self, AccountKind, BalanceSource, Transfer};
use crate::services::allocations::{self, Allocation, IncomeScope, Mark};
use crate::services::movements::{self, Bulk, Filter, NewMovement, Patch};
use crate::services::names::{category_id, means_none, pick, tag_id, Named};
use crate::services::people::{self, LinkKind};
use crate::services::proposals::{self, Payload};
use crate::services::receivables::{self, InstallmentStatus, Receivable};
use crate::services::rhe::{self, DocType, DraftStatus, NewDraft};
use crate::services::{budgets, categories, deductions, documents, exclusion, recurring, reports, rules, tags, taxes};
use crate::text::{clean, fold};
use crate::Db;
use chrono::{DateTime, NaiveDate, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Desde cuántos movimientos un cambio cuenta como masivo.
pub(super) const MANY: usize = 6;
/// Cuántas líneas de detalle caben en la tarjeta.
const MAX_LINES: usize = 8;

/// Argumentos de una herramienta: rechaza los nombres que no conoce, para que un
/// dato mal escrito no se pierda en silencio.
macro_rules! args {
    ($(#[$extra:meta])* $name:ident { $($body:tt)* }) => {
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        $(#[$extra])*
        pub struct $name { $($body)* }
    };
}
macro_rules! actions {
    ($name:ident { $($variant:ident),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
        #[serde(rename_all = "snake_case")]
        #[schemars(inline)]
        pub enum $name { $($variant),+ }
    };
}

args!(CreateMovement {
    /// income = ingreso, expense = gasto.
    pub kind: MovementKind,
    /// Siempre positivo, en la moneda del movimiento.
    pub amount: Cents,
    /// Por defecto, soles.
    pub currency: Option<Currency>,
    /// Día en que ocurrió, AAAA-MM-DD. Por defecto, hoy.
    pub date: Option<NaiveDate>,
    /// Comercio o persona.
    pub counterparty: Option<String>,
    pub note: Option<String>,
    /// Banco, tarjeta o billetera, solo si la persona lo dijo. Si no dijo cómo pagó, omítelo.
    pub provider: Option<String>,
    /// Nombre de una categoría existente. Sin ella, la ponen las reglas.
    pub category: Option<String>,
    /// Nombres de etiquetas existentes.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Soles por dólar, solo si la persona lo dijo.
    pub fx_rate: Option<FxRate>,
    /// Nombre de una de sus cuentas o tarjetas (ver «cuentas»), si dijo con cuál.
    pub account: Option<String>,
    /// En cuántas cuotas, si fue con tarjeta de crédito.
    pub installments: Option<u32>,
});

args!(#[schemars(inline)] PartArg {
    /// Nombre de una categoría existente.
    pub category: String,
    pub amount: Cents,
});

args!(EditMovements {
    /// Ids de los movimientos (ver buscar_movimientos).
    pub ids: Vec<String>,
    /// Solo con un movimiento.
    pub amount: Option<Cents>,
    /// AAAA-MM-DD. Solo con un movimiento.
    pub date: Option<NaiveDate>,
    /// Texto vacío = quitarlo.
    pub counterparty: Option<String>,
    /// Texto vacío = quitarla.
    pub note: Option<String>,
    /// Banco o billetera. Texto vacío = quitarlo.
    pub provider: Option<String>,
    /// Nombre de una categoría existente, o «Sin categoría».
    pub category: Option<String>,
    #[serde(default)]
    pub add_tags: Vec<String>,
    #[serde(default)]
    pub remove_tags: Vec<String>,
    /// true = no contar en los totales; false = volver a contar.
    pub excluded: Option<bool>,
    /// true = sacarlo de Por revisar.
    pub reviewed: Option<bool>,
    /// Soles por dólar. Solo con un movimiento en dólares.
    pub fx_rate: Option<FxRate>,
    /// Si se registró con el tipo equivocado. Solo con un movimiento.
    pub kind: Option<MovementKind>,
    /// Si se registró en la moneda equivocada. Solo con un movimiento.
    pub currency: Option<Currency>,
    /// De qué cuenta o tarjeta suya es (ver «cuentas»).
    pub account: Option<String>,
    /// A qué cuenta suya llegó, si fue un pase o el pago de una tarjeta: deja de contar como gasto. Texto vacío = quitarla.
    pub to_account: Option<String>,
    /// En cuántas cuotas se compró; 1 = sin cuotas.
    pub installments: Option<u32>,
    /// Para repartir una compra entre categorías: cuánto va a cada una de las otras. Lo que queda es de su categoría
    /// principal («category»). Lista vacía = ya no está repartida. Solo con un movimiento.
    pub parts: Option<Vec<PartArg>>,
    /// Si este ingreso es la devolución de una compra: el id de la compra. Deja de contar como ingreso y la compra
    /// cuenta por menos. Texto vacío = no es una devolución. Solo con un movimiento.
    pub refund_of: Option<String>,
});

args!(DeleteMovements {
    /// Ids de los movimientos (ver buscar_movimientos).
    pub ids: Vec<String>,
});

actions!(InboxAction { RevisarTodo, AprobarPropuestas, RechazarPropuestas, ExcluirDetectados });
args!(ChangeInbox {
    /// revisar_todo: da el visto bueno a todo lo de Por revisar. aprobar_propuestas y rechazar_propuestas: lo que un
    /// agente dejó por aprobar. excluir_detectados: deja de contar los pagos de tarjeta y las transferencias propias.
    pub action: InboxAction,
    /// Ids de las propuestas (ver pendientes_y_ajustes). Sin ellos, todas.
    #[serde(default)]
    pub ids: Vec<String>,
});

actions!(EntityAction { Crear, Editar, Eliminar });
args!(ChangeCategory {
    pub action: EntityAction,
    /// Nombre actual, o el de la nueva.
    pub name: String,
    /// Hace falta al crear, y si el nombre existe para ingresos y para gastos.
    pub kind: Option<MovementKind>,
    /// Al editar: el nombre nuevo.
    pub new_name: Option<String>,
    /// Concepto de la deducción de 3 UIT al que corresponde.
    pub deduction: Option<DeductionConcept>,
    /// Al editar: que ya no sea deducible.
    #[serde(default)]
    pub not_deductible: bool,
});
args!(ChangeTag {
    pub action: EntityAction,
    pub name: String,
    pub new_name: Option<String>,
});

actions!(RuleAction { Crear, Editar, Eliminar, Aplicar });
args!(ChangeRule {
    /// aplicar: pasa las reglas por los movimientos que ya existen; sin «keyword», todas.
    pub action: RuleAction,
    /// Texto que aparece en el comercio o la nota. Mínimo 3 letras.
    pub keyword: Option<String>,
    pub new_keyword: Option<String>,
    /// Nombre de una categoría existente, o «Sin categoría» si solo pone etiquetas.
    pub category: Option<String>,
    /// Hace falta si la categoría existe para ingresos y para gastos.
    pub kind: Option<MovementKind>,
    /// Etiquetas que pone; reemplazan a las que tenía.
    pub tags: Option<Vec<String>>,
    /// Aplicarla también a los movimientos que ya existen y no tienen categoría.
    #[serde(default)]
    pub apply_to_existing: bool,
});

actions!(RecurringAction { Crear, Editar, Terminar, Eliminar });
args!(ChangeRecurring {
    /// terminar: deja de repetirse y conserva lo creado. eliminar: borra la plantilla; sus movimientos se quedan.
    pub action: RecurringAction,
    /// Cuál, si ya existe: su comercio, nota o id.
    pub which: Option<String>,
    /// Solo al crear.
    pub kind: Option<MovementKind>,
    pub amount: Option<Cents>,
    pub currency: Option<Currency>,
    pub counterparty: Option<String>,
    pub note: Option<String>,
    /// Nombre de una categoría existente, o «Sin categoría».
    pub category: Option<String>,
    /// De 1 a 31.
    pub day_of_month: Option<u32>,
    /// Primer mes, AAAA-MM. Por defecto, el actual; si es pasado, crea los meses que falten.
    pub start_period: Option<Period>,
});

actions!(ReceivableAction {
    Crear, Editar, RegistrarCobro, VincularCobro, DesvincularCobro, PosponerCuota, Cerrar, Reabrir, Eliminar, DesdeIngreso,
});
args!(#[schemars(inline)] Due {
    /// AAAA-MM-DD.
    pub due_on: NaiveDate,
    pub amount: Cents,
});
args!(ChangeReceivable {
    /// registrar_cobro: le pagaron; crea el ingreso. vincular_cobro: el ingreso ya está registrado (movementId).
    /// desvincular_cobro: quita ese enlace. posponer_cuota: anota la nueva fecha que prometieron. cerrar: ya no van a
    /// pagar. desde_ingreso: un ingreso registrado (movementId) que en verdad todavía no pagan.
    pub action: ReceivableAction,
    /// Cuál, si ya existe: quién debe, la descripción o el id.
    pub which: Option<String>,
    /// Quién debe. Al crear es obligatorio.
    pub counterparty: Option<String>,
    pub description: Option<String>,
    pub currency: Option<Currency>,
    /// Categoría de ingreso con la que entrarán los cobros.
    pub category: Option<String>,
    /// Cuotas, en orden. Al editar reemplazan a todas las que tenía.
    #[serde(default)]
    pub installments: Vec<Due>,
    /// Monto del cobro (por defecto, todo lo que falta) o del por cobrar si es de una sola cuota.
    pub amount: Option<Cents>,
    /// Día del cobro (por defecto, hoy), en que vence la única cuota o la nueva fecha prometida. AAAA-MM-DD.
    pub date: Option<NaiveDate>,
    /// Banco o billetera donde entró el cobro.
    pub provider: Option<String>,
    pub movement_id: Option<String>,
    /// Número de cuota, desde 1. Por defecto, la primera sin pagar.
    pub installment: Option<usize>,
});

actions!(AllocationAction { Crear, Editar, Eliminar, Marcar, Desmarcar });
args!(ChangeAllocation {
    /// marcar: «ya lo aparté» por fuera de los bancos registrados, en un mes. desmarcar: quita esa marca.
    pub action: AllocationAction,
    pub name: String,
    pub new_name: Option<String>,
    /// Porcentaje de cada ingreso, de 0 a 100.
    pub percent: Option<Percent>,
    pub enabled: Option<bool>,
    /// Primer mes que cuenta, AAAA-MM. Por defecto, el actual.
    pub starts_on: Option<Period>,
    /// Solo sobre ingresos con recibo por honorarios.
    pub only_receipts: Option<bool>,
    /// Descontar el impuesto del recibo antes de aplicar el porcentaje.
    pub after_tax: Option<bool>,
    /// Categorías de ingreso que no cuentan; reemplazan a las que tenía.
    pub excluded_income_categories: Option<Vec<String>>,
    /// Gastos de estas categorías cuentan como apartado; reemplazan a las que tenía.
    pub payment_categories: Option<Vec<String>>,
    /// Gastos cuyo comercio contiene uno de estos textos cuentan como apartado; reemplazan a los que tenía.
    pub payment_counterparties: Option<Vec<String>>,
    /// Los pagos y retenciones de renta también cuentan.
    pub count_sunat_payments: Option<bool>,
    /// Lugar en la lista, desde 1.
    pub position: Option<usize>,
    /// Con marcar y desmarcar: mes AAAA-MM. Por defecto, el actual.
    pub period: Option<Period>,
    /// Con marcar: cuánto se apartó.
    pub amount: Option<Cents>,
    pub currency: Option<Currency>,
    pub note: Option<String>,
});

actions!(TaxAction {
    MarcarPagado, DesmarcarPagado, Ruc, Suspension, QuitarSuspension, Uit, ComercioDeducible, ComercioNoDeducible,
    OlvidarComercio,
});
args!(ChangeTax {
    /// marcar_pagado: el pago a cuenta mensual de un período. ruc, suspension (constancia, con date) y uit (con year y
    /// amount): datos del contribuyente. comercio_*: si lo gastado en un comercio cuenta para la deducción de 3 UIT.
    pub action: TaxAction,
    /// Mes AAAA-MM del pago a cuenta.
    pub period: Option<Period>,
    /// Lo pagado (por defecto, lo estimado) o el valor de la UIT.
    pub amount: Option<Cents>,
    /// Día del pago (por defecto, hoy) o de la constancia. AAAA-MM-DD.
    pub date: Option<NaiveDate>,
    pub year: Option<i32>,
    pub ruc: Option<String>,
    pub merchant: Option<String>,
    pub concept: Option<DeductionConcept>,
});

actions!(ReceiptAction { Crear, MarcarEmitido, Descartar, AntiguosPagados, AntiguosPorCobrar, AntiguosOmitir });
args!(ChangeReceipt {
    /// Recibos por honorarios por emitir. Caudal no emite en SUNAT: crear deja el recordatorio y registra el dinero.
    /// antiguos_*: qué pasó con los recibos ya emitidos hace tiempo y sin ingreso (ver oldReceipts en
    /// pendientes_y_ajustes): se los pagaron, todavía se los deben, o no quiere registrarlos.
    pub action: ReceiptAction,
    /// Con antiguos_*: ids de los recibos. Sin ellos, todos los que esperan respuesta.
    #[serde(default)]
    pub ids: Vec<String>,
    /// Cuál, si ya existe: el cliente, la descripción o el id.
    pub which: Option<String>,
    pub client_name: Option<String>,
    /// Por defecto SIN_DOCUMENTO.
    pub client_doc_type: Option<DocType>,
    pub client_doc_number: Option<String>,
    /// El servicio.
    pub description: Option<String>,
    /// Honorarios completos, antes de la retención.
    pub gross_amount: Option<Cents>,
    /// Si el cliente retiene el 8 %.
    #[serde(default)]
    pub withholding: bool,
    /// true = ya pagaron (registra el ingreso); false = queda por cobrar.
    #[serde(default)]
    pub paid: bool,
    /// Cuándo pagaron o cuándo se espera el pago, AAAA-MM-DD. Por defecto, hoy.
    pub date: Option<NaiveDate>,
    pub category: Option<String>,
    /// Con marcar_emitido: el número que dio SUNAT, como E001-22.
    pub number: Option<String>,
});

impl ReceiptAction {
    fn is_about_old(self) -> bool {
        matches!(self, Self::AntiguosPagados | Self::AntiguosPorCobrar | Self::AntiguosOmitir)
    }
}

actions!(PersonAction { Juntar, Separar });
args!(ChangePerson {
    /// juntar: dos nombres son la misma persona. separar: uno de sus nombres es de otra.
    pub action: PersonAction,
    /// Nombre como aparece en «personas».
    pub name: String,
    /// El otro nombre.
    pub other: String,
});

args!(#[schemars(inline)] Destination {
    /// Banco desde el que sale.
    pub from: String,
    /// Banco propio al que llega.
    pub to: String,
});
args!(ChangeOwnAccounts {
    /// Cómo aparece la persona en sus bancos, para no contar lo que se envía a sí misma. Lista completa: reemplaza.
    pub own_names: Option<Vec<String>>,
    /// A qué banco propio llega lo que sale de cada uno. Lista completa: reemplaza.
    pub destinations: Option<Vec<Destination>>,
});

actions!(BudgetAction { Poner, Quitar });
args!(ChangeBudget {
    /// poner: lo crea o cambia su monto, desde «from» en adelante.
    pub action: BudgetAction,
    /// Categoría de gasto. Sin ella, es el presupuesto de todo el mes.
    pub category: Option<String>,
    /// Cuánto al mes. Hace falta al poner.
    pub amount: Option<Cents>,
    /// Por defecto, soles.
    pub currency: Option<Currency>,
    /// true = lo que sobra o se gasta de más pasa al mes siguiente.
    pub carry: Option<bool>,
    /// AAAA-MM. Por defecto, este mes.
    pub from: Option<Period>,
});

actions!(AccountAction { Crear, Editar, Eliminar, Saldo, Pase });
args!(ChangeAccount {
    /// saldo: anota cuánto hay (balance) hoy o en «date». pase: mueve plata de una cuenta a otra suya, o paga una
    /// tarjeta (de «name» a «to», con «amount»); no es un gasto.
    pub action: AccountAction,
    /// Nombre actual (ver «cuentas») o el de la nueva.
    pub name: String,
    pub new_name: Option<String>,
    /// Hace falta al crear.
    pub kind: Option<AccountKind>,
    /// Una cuenta de banco es de una sola moneda (por defecto, soles). Una tarjeta o el efectivo llevan las dos.
    pub currency: Option<Currency>,
    /// Banco con el que llegan sus movimientos: BCP, Interbank, iO…
    pub provider: Option<String>,
    /// Al crear y con saldo: cuánto hay. En una tarjeta, cuánto se debe, en positivo.
    pub balance: Option<Cents>,
    /// Tarjeta: día del mes en que cierra, de 1 a 31.
    pub closing_day: Option<u32>,
    /// Tarjeta: día del mes en que se paga, de 1 a 31.
    pub due_day: Option<u32>,
    /// Con pase: la cuenta o tarjeta que recibe.
    pub to: Option<String>,
    /// Con pase: cuánto.
    pub amount: Option<Cents>,
    /// Día del saldo o del pase, AAAA-MM-DD. Por defecto, hoy.
    pub date: Option<NaiveDate>,
});

/// Una operación pedida desde el chat, tal como se guarda hasta que se confirma.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", content = "args", rename_all = "snake_case")]
pub enum Change {
    CreateMovement(CreateMovement),
    EditMovements(EditMovements),
    DeleteMovements(DeleteMovements),
    Inbox(ChangeInbox),
    Category(ChangeCategory),
    Tag(ChangeTag),
    Rule(ChangeRule),
    Recurring(ChangeRecurring),
    Receivable(ChangeReceivable),
    Allocation(ChangeAllocation),
    Tax(ChangeTax),
    Receipt(ChangeReceipt),
    Person(ChangePerson),
    OwnAccounts(ChangeOwnAccounts),
    Account(ChangeAccount),
    Budget(ChangeBudget),
}

impl Change {
    /// Fija lo que se dejó abierto. «Hoy» es el día en que se pidió, aunque se confirme
    /// pasada la medianoche; «todo» es lo que había entonces, no lo que llegue después.
    pub(super) fn pin(&mut self, db: &Db) -> Result<()> {
        let today = db.today();
        match self {
            Self::Inbox(a) => a.ids = inbox_ids(db, a)?,
            Self::CreateMovement(a) => drop(a.date.get_or_insert(today)),
            Self::Receivable(a) if a.action == ReceivableAction::RegistrarCobro => drop(a.date.get_or_insert(today)),
            Self::Receipt(a) if a.action == ReceiptAction::Crear => drop(a.date.get_or_insert(today)),
            Self::Receipt(a) if a.ids.is_empty() && a.action.is_about_old() => {
                a.ids = rhe::unsettled(db)?.into_iter().map(|r| r.id).collect();
            }
            Self::Tax(a) if a.action == TaxAction::MarcarPagado => drop(a.date.get_or_insert(today)),
            Self::Account(a) if a.action == AccountAction::Pase => drop(a.date.get_or_insert(today)),
            Self::Budget(a) => drop(a.from.get_or_insert(Period::of_date(today))),
            _ => {}
        }
        Ok(())
    }

    /// De qué trata lo que se agrega. Dos iguales por confirmar suelen ser una
    /// corrección que olvidó retirar lo anterior.
    fn subject(&self) -> Option<(String, String)> {
        let (what, who) = match self {
            Self::CreateMovement(a) => (format!("{:?}", a.kind), &a.counterparty),
            Self::Receivable(a) if a.action == ReceivableAction::Crear => ("receivable".into(), &a.counterparty),
            Self::Recurring(a) if a.action == RecurringAction::Crear => ("recurring".into(), &a.counterparty),
            _ => return None,
        };
        who.as_ref().map(|w| (what, fold(w.trim())))
    }
    pub(super) fn resembles(&self, other: &Self) -> bool {
        self.subject().is_some_and(|s| other.subject() == Some(s))
    }

    pub(super) fn apply(&self, db: &Db) -> Result<Effect> {
        match self {
            Self::CreateMovement(a) => create_movement(db, a),
            Self::EditMovements(a) => edit_movements(db, a),
            Self::DeleteMovements(a) => delete_movements(db, a),
            Self::Inbox(a) => inbox(db, a),
            Self::Category(a) => category(db, a),
            Self::Tag(a) => tag(db, a),
            Self::Rule(a) => rule(db, a),
            Self::Recurring(a) => recurring(db, a),
            Self::Receivable(a) => receivable(db, a),
            Self::Allocation(a) => allocation(db, a),
            Self::Tax(a) => tax(db, a),
            Self::Receipt(a) => receipt(db, a),
            Self::Person(a) => person(db, a),
            Self::OwnAccounts(a) => own_accounts(db, a),
            Self::Account(a) => account(db, a),
            Self::Budget(a) => budget(db, a),
        }
    }
}

// Lo que comparten -------------------------------------------------------------------

fn need<T: Clone>(value: &Option<T>, field: &str) -> Result<T> {
    value.clone().ok_or_else(|| Error::invalid(format!("Falta «{field}»")))
}

/// Hoy conserva la hora, para que quede en orden; otro día va al mediodía.
fn instant(db: &Db, date: Option<NaiveDate>) -> DateTime<Utc> {
    match date {
        Some(d) if d != db.today() => lima_noon(d),
        _ => db.now(),
    }
}

fn category_or_none(db: &Db, name: &str, kind: Option<MovementKind>) -> Result<Option<String>> {
    if means_none(name) { Ok(None) } else { category_id(db, name, kind).map(Some) }
}

fn tag_ids(db: &Db, names: &[String]) -> Result<Vec<String>> {
    names.iter().map(|t| tag_id(db, t)).collect()
}

fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}
fn moves(n: usize) -> String {
    count(n, "movimiento", "movimientos")
}

fn kind_name(kind: MovementKind) -> &'static str {
    match kind {
        MovementKind::Income => "ingreso",
        MovementKind::Expense => "gasto",
    }
}

/// "S/ 25.50 · Taxi · 22 dic 2026".
fn heading(m: &Movement) -> String {
    let who = m.counterparty.as_deref().or(m.note.as_deref());
    [Some(format_money(m.currency, m.amount)), who.map(Into::into), Some(short_date(lima_date(m.occurred_at)))]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ")
}

fn headings(list: &[Movement]) -> Vec<String> {
    let mut lines: Vec<_> = list.iter().take(MAX_LINES).map(heading).collect();
    if list.len() > MAX_LINES {
        lines.push(format!("y {} más", list.len() - MAX_LINES));
    }
    lines
}

/// Los datos de un movimiento, con el nombre que se les da en pantalla.
fn facts(db: &Db, m: &Movement) -> Result<Vec<(&'static str, String)>> {
    let names = reports::category_names(db)?;
    let text = |s: &Option<String>| s.clone().unwrap_or_else(|| "—".into());
    let account = |id: &Option<String>| -> Result<String> {
        id.as_deref().map_or(Ok("—".into()), |id| accounts::get(db, id).map(|a| a.name))
    };
    let yes = |b: bool| if b { "sí" } else { "no" }.to_owned();
    let named = |id: Option<&str>| id.and_then(|id| names.get(id)).map_or("Sin categoría", String::as_str).to_owned();
    // Repartido, cada categoría con lo suyo.
    let category = if m.parts.is_empty() {
        named(m.category_id.as_deref())
    } else {
        let each = m.shares().into_iter().map(|(c, a)| format!("{} {}", named(c), format_money(m.currency, a)));
        each.collect::<Vec<_>>().join(" + ")
    };
    let purchase = m.refund_of.as_deref().map(|id| movements::get(db, id)).transpose()?;
    let tags: Vec<_> = m.tags.iter().map(|t| t.name.as_str()).collect();
    Ok(vec![
        ("Monto", format_money(m.currency, m.amount)),
        ("Fecha", short_date(lima_date(m.occurred_at))),
        ("Comercio o persona", text(&m.counterparty)),
        ("Nota", text(&m.note)),
        ("Banco", text(&m.provider)),
        ("Categoría", category),
        ("Etiquetas", if tags.is_empty() { "—".into() } else { tags.join(", ") }),
        ("Cuenta en los totales", yes(!m.excluded)),
        ("Revisado", yes(m.reviewed)),
        ("Tipo de cambio", m.fx_rate.map_or_else(|| "—".into(), FxRate::short)),
        ("Tipo", kind_name(m.kind).to_owned()),
        ("Cuenta", account(&m.account_id)?),
        ("Llegó a", account(&m.to_account_id)?),
        ("Cuotas", m.installments.map_or_else(|| "—".into(), |n| n.to_string())),
        ("Devuelve", purchase.as_ref().map_or_else(|| "—".into(), heading)),
    ])
}

/// "Monto: S/ 20.00 → S/ 25.50", solo de lo que cambió.
fn differences(before: &[(&'static str, String)], after: &[(&'static str, String)]) -> Vec<String> {
    let changed = before.iter().zip(after).filter(|(b, a)| b.1 != a.1);
    changed.map(|((name, b), (_, a))| format!("{name}: {b} → {a}")).collect()
}

fn find_all(db: &Db, ids: &[String]) -> Result<Vec<Movement>> {
    if ids.is_empty() {
        return Err(Error::invalid("Indica al menos un movimiento en «ids» (búscalo con buscar_movimientos)"));
    }
    let mut seen = std::collections::HashSet::new();
    ids.iter().filter(|id| seen.insert(id.as_str())).map(|id| movements::get(db, id)).collect()
}

// Movimientos --------------------------------------------------------------------------

fn create_movement(db: &Db, a: &CreateMovement) -> Result<Effect> {
    let currency = a.currency.unwrap_or(Currency::Pen);
    let at = instant(db, a.date);
    if lima_date(at) > db.today() {
        return Err(Error::invalid("Esa fecha todavía no llega. Si es algo que se repite, usa recurrente; si te deben, por cobrar"));
    }
    let similar = documents::similar(db, a.kind, a.amount, currency, at)?;
    let category = a.category.as_deref().map(|c| category_or_none(db, c, Some(a.kind))).transpose()?.flatten();
    let m = movements::create(db, NewMovement {
        currency,
        provider: a.provider.clone(),
        counterparty: a.counterparty.clone(),
        note: a.note.clone(),
        category_id: category,
        tag_ids: tag_ids(db, &a.tags)?,
        occurred_at: Some(at),
        fx_rate: a.fx_rate,
        account_id: a.account.as_deref().map(|n| accounts::find(db, n)).transpose()?.map(|a| a.id),
        ..NewMovement::new(a.kind, a.amount)
    })?;
    let m = match a.installments {
        Some(n) => movements::update(db, &m.id, Patch { installments: Some(Some(n)), ..Default::default() })?,
        None => m,
    };
    let shown = facts(db, &m)?;
    let lines = shown.into_iter().skip(1).filter(|(name, value)| {
        value != "—" && !matches!(*name, "Cuenta en los totales" | "Revisado" | "Tipo")
    });
    Ok(Effect {
        warning: similar.first().map(|s| format!("Se parece a uno que ya tienes: {}", heading(s))),
        ..Effect::new(
            format!("Registrar {} de {}", kind_name(a.kind), format_money(currency, a.amount)),
            lines.map(|(name, value)| format!("{name}: {value}")).collect(),
        )
    })
}

fn edit_movements(db: &Db, a: &EditMovements) -> Result<Effect> {
    let before = find_all(db, &a.ids)?;
    let one_only = a.amount.is_some() || a.date.is_some() || a.fx_rate.is_some() || a.kind.is_some() || a.currency.is_some()
        || a.parts.is_some() || a.refund_of.is_some();
    if before.len() > 1 && one_only {
        return Err(Error::invalid(
            "El monto, la fecha, el tipo, la moneda, el tipo de cambio, el reparto y la devolución se cambian de uno en uno",
        ));
    }
    let shown = before.iter().map(|m| facts(db, m)).collect::<Result<Vec<_>>>()?;
    let (add, remove) = (tag_ids(db, &a.add_tags)?, tag_ids(db, &a.remove_tags)?);
    let text = |s: &Option<String>| s.as_ref().map(|s| clean(Some(s)));
    let account = |name: &Option<String>| -> Result<Option<Option<String>>> {
        let named = |n: &String| if n.trim().is_empty() { Ok(None) } else { accounts::find(db, n).map(|a| Some(a.id)) };
        name.as_ref().map(named).transpose()
    };
    let (account_id, to_account_id) = (account(&a.account)?, account(&a.to_account)?);
    let parts = |kind: MovementKind| -> Result<Option<Vec<Part>>> {
        let part = |p: &PartArg| Ok(Part { category_id: category_or_none(db, &p.category, Some(kind))?, amount: p.amount });
        a.parts.as_ref().map(|list| list.iter().map(part).collect()).transpose()
    };
    for m in &before {
        // La hora se conserva si el día es el mismo.
        let day = a.date.filter(|d| *d != lima_date(m.occurred_at));
        movements::update(db, &m.id, Patch {
            amount: a.amount,
            occurred_at: day.map(lima_noon),
            counterparty: text(&a.counterparty),
            note: text(&a.note),
            provider: text(&a.provider),
            category_id: a.category.as_deref().map(|c| category_or_none(db, c, Some(a.kind.unwrap_or(m.kind)))).transpose()?,
            fx_rate: a.fx_rate.map(Some),
            kind: a.kind,
            currency: a.currency,
            account_id: account_id.clone(),
            to_account_id: to_account_id.clone(),
            installments: a.installments.map(Some),
            parts: parts(a.kind.unwrap_or(m.kind))?,
            refund_of: text(&a.refund_of),
            ..Default::default()
        })?;
    }
    let ids: Vec<_> = before.iter().map(|m| m.id.clone()).collect();
    let mut frees_debt = false;
    if a.excluded == Some(true) {
        for m in before.iter().filter(|m| !m.excluded) {
            frees_debt |= receivables::is_payment(db, &m.id)?;
        }
    }
    let warning = frees_debt.then(|| "Uno es el cobro de un por cobrar: volverá a figurar como pendiente.".to_owned());
    let rest = Bulk { add_tag_ids: add, remove_tag_ids: remove, excluded: a.excluded, reviewed: a.reviewed, ..Default::default() };
    movements::bulk(db, &ids, &rest)?;

    let mut changed = vec![];
    for (m, old) in before.iter().zip(&shown) {
        let lines = differences(old, &facts(db, &movements::get(db, &m.id)?)?);
        if !lines.is_empty() {
            changed.push((m, lines));
        }
    }
    match changed.as_slice() {
        [] => Err(Error::invalid("Eso ya está así: no hay nada que cambiar")),
        [(m, lines)] => Ok(Effect { warning, ..Effect::new(format!("Cambiar {}", heading(m)), lines.clone()) }),
        many => {
            let mut lines: Vec<_> =
                many.iter().take(MAX_LINES).map(|(m, l)| format!("{}: {}", heading(m), l.join("; "))).collect();
            if many.len() > MAX_LINES {
                lines.push(format!("y {} más", many.len() - MAX_LINES));
            }
            Ok(Effect { careful: many.len() >= MANY, warning, ..Effect::new(format!("Cambiar {}", moves(many.len())), lines) })
        }
    }
}

fn delete_movements(db: &Db, a: &DeleteMovements) -> Result<Effect> {
    let list = find_all(db, &a.ids)?;
    let mut warnings = vec![];
    for m in &list {
        if receivables::is_payment(db, &m.id)? {
            warnings.push("Uno es el cobro de un por cobrar: volverá a figurar como pendiente.");
        }
        if m.refunded.is_positive() {
            warnings.push("Uno tiene una devolución: volverá a contar como ingreso.");
        }
        movements::delete(db, &m.id)?;
    }
    warnings.dedup();
    Ok(Effect {
        warning: warnings.first().map(|w| (*w).to_owned()),
        careful: true,
        ..Effect::new(format!("Eliminar {}", moves(list.len())), headings(&list))
    })
}

/// A qué se refiere «todo» en este momento.
fn inbox_ids(db: &Db, a: &ChangeInbox) -> Result<Vec<String>> {
    let ids = |list: Vec<Movement>| list.into_iter().map(|m| m.id).collect();
    Ok(match a.action {
        InboxAction::RevisarTodo => ids(to_review(db)?),
        InboxAction::ExcluirDetectados => {
            ids([exclusion::card_payment_candidates(db)?, exclusion::own_transfer_candidates(db)?].concat())
        }
        _ if !a.ids.is_empty() => a.ids.clone(),
        InboxAction::RechazarPropuestas => proposals::pending(db)?.into_iter().map(|p| p.id).collect(),
        // Lo dudoso se aprueba mirándolo, de a uno.
        InboxAction::AprobarPropuestas => {
            let mut out = vec![];
            for p in proposals::pending(db)? {
                if proposals::warning(db, &p)?.is_none() {
                    out.push(p.id);
                }
            }
            out
        }
    })
}

fn to_review(db: &Db) -> Result<Vec<Movement>> {
    movements::list(db, &Filter { reviewed: Some(false), ..Default::default() })
}

fn inbox(db: &Db, a: &ChangeInbox) -> Result<Effect> {
    let nothing = |what: &str| Err(Error::invalid(format!("No hay {what}")));
    let only = |mut list: Vec<Movement>| {
        list.retain(|m| a.ids.contains(&m.id));
        list
    };
    match a.action {
        InboxAction::RevisarTodo => {
            let list = only(to_review(db)?);
            if list.is_empty() {
                return nothing("nada por revisar");
            }
            movements::set_reviewed(db, &list.iter().map(|m| m.id.clone()).collect::<Vec<_>>(), true)?;
            Ok(Effect { careful: list.len() >= MANY, ..Effect::new(format!("Dar por revisados {}", moves(list.len())), headings(&list)) })
        }
        InboxAction::AprobarPropuestas | InboxAction::RechazarPropuestas => {
            let approve = a.action == InboxAction::AprobarPropuestas;
            let (mut list, mut doubtful, mut left_out) = (vec![], 0, 0);
            for p in proposals::pending(db)? {
                let asked = a.ids.contains(&p.id);
                if approve && proposals::warning(db, &p)?.is_some() {
                    *(if asked { &mut doubtful } else { &mut left_out }) += 1;
                }
                if asked {
                    list.push(p);
                }
            }
            if list.is_empty() && left_out > 0 {
                return Err(Error::invalid("Lo que falta aprobar viene de correos que pueden ser falsos: míralo en Por revisar, o di cuál apruebas"));
            }
            if list.is_empty() {
                return nothing("propuestas pendientes con esos ids");
            }
            let mut lines = list.iter().take(MAX_LINES).map(|p| proposal_line(db, &p.payload)).collect::<Result<Vec<_>>>()?;
            if list.len() > MAX_LINES {
                lines.push(format!("y {} más", list.len() - MAX_LINES));
            }
            if left_out > 0 {
                lines.push(format!("Aparte queda{} por mirar, de correos que pueden ser falsos", if left_out == 1 { " 1".into() } else { format!("n {left_out}") }));
            }
            let warning = match doubtful {
                0 => None,
                1 if list.len() == 1 => Some("Tu correo no pudo comprobar que lo mandó quien dice: puede ser falso.".to_owned()),
                n => Some(format!("{n} de estas vienen de correos que pueden ser falsos: tu correo no pudo comprobar quién los mandó.")),
            };
            let ids: Vec<_> = list.iter().map(|p| p.id.clone()).collect();
            let (verb, n) = if approve { ("Aprobar", proposals::approve(db, &ids)?) } else { ("Rechazar", proposals::reject(db, &ids)?) };
            Ok(Effect { careful: true, warning, ..Effect::new(format!("{verb} {}", count(n, "propuesta", "propuestas")), lines) })
        }
        InboxAction::ExcluirDetectados => {
            let (cards, own) = (only(exclusion::card_payment_candidates(db)?), only(exclusion::own_transfer_candidates(db)?));
            let ids = |list: &[Movement]| list.iter().map(|m| m.id.clone()).collect::<Vec<_>>();
            let n = exclusion::exclude(db, &ids(&cards), ExclusionReason::CardPayment)?
                + exclusion::exclude(db, &ids(&own), ExclusionReason::OwnTransfer)?;
            if n == 0 {
                return nothing("pagos de tarjeta ni transferencias propias que sigan contando");
            }
            let lines = headings(&[cards, own].concat());
            Ok(Effect { careful: n >= MANY, ..Effect::new(format!("Dejar de contar {}", moves(n)), lines) })
        }
    }
}

/// Una propuesta en una línea.
pub fn proposal_line(db: &Db, payload: &Payload) -> Result<String> {
    let names = reports::category_names(db)?;
    let name = |id: &str| names.get(id).cloned().unwrap_or_default();
    Ok(match payload {
        Payload::Movement(d) => {
            let who = d.counterparty.as_deref().unwrap_or(kind_name(d.kind));
            format!("{} de {} · {who} · {}", kind_name(d.kind), format_money(d.currency, d.amount), short_date(d.date))
        }
        Payload::Categorize { movement_id, category_id } => {
            format!("{} → {}", heading(&movements::get(db, movement_id)?), name(category_id))
        }
        Payload::Rule { keyword, category_id } => format!("Regla: «{keyword}» → {}", name(category_id)),
    })
}

// Categorías, etiquetas y reglas ---------------------------------------------------------

fn category(db: &Db, a: &ChangeCategory) -> Result<Effect> {
    if a.action == EntityAction::Crear {
        let kind = need(&a.kind, "kind")?;
        let c = categories::create(db, &a.name, kind)?;
        let mut lines = vec![format!("Para {}s", kind_name(kind))];
        if let Some(concept) = a.deduction {
            categories::set_deduction(db, &c.id, Some(concept))?;
            lines.push("Cuenta para la deducción de 3 UIT".into());
        }
        return Ok(Effect::new(format!("Crear la categoría «{}»", c.name), lines));
    }
    let id = category_id(db, &a.name, a.kind)?;
    let c = categories::get(db, &id)?;
    if a.action == EntityAction::Eliminar {
        let d = categories::delete(db, &id)?;
        let mut lines = vec![];
        if d.movements_unassigned > 0 {
            lines.push(format!("{} quedará sin categoría", moves(d.movements_unassigned)).replace("movimientos quedará", "movimientos quedarán"));
        }
        if d.rules_deleted > 0 {
            lines.push(format!("Se borra también {}", count(d.rules_deleted, "regla", "reglas")));
        }
        return Ok(Effect { careful: true, ..Effect::new(format!("Eliminar la categoría «{}»", c.name), lines) });
    }
    let mut lines = vec![];
    if let Some(name) = &a.new_name {
        lines.push(format!("Nombre: {} → {}", c.name, categories::rename(db, &id, name)?.name));
    }
    if a.deduction.is_some() || a.not_deductible {
        categories::set_deduction(db, &id, a.deduction)?;
        let yes = |c: Option<DeductionConcept>| c.map_or_else(|| "no".into(), |c| deductions::label(c).to_owned());
        lines.push(format!("Deducible: {} → {}", yes(c.deduction_concept), yes(a.deduction)));
    }
    edited(format!("Cambiar la categoría «{}»", c.name), lines)
}

/// Editar sin decir qué cambia es un error, no una tarjeta vacía.
fn edited(title: String, lines: Vec<String>) -> Result<Effect> {
    if lines.is_empty() {
        return Err(Error::invalid("Falta decir qué cambia"));
    }
    Ok(Effect::new(title, lines))
}

fn tag(db: &Db, a: &ChangeTag) -> Result<Effect> {
    if a.action == EntityAction::Crear {
        if tag_id(db, &a.name).is_ok() {
            return Err(Error::invalid(format!("Ya existe la etiqueta «{}»", a.name.trim())));
        }
        return Ok(Effect::new(format!("Crear la etiqueta «{}»", tags::create(db, &a.name)?.name), vec![]));
    }
    let id = tag_id(db, &a.name)?;
    let used = movements::count(db, &Filter { tag: Some(movements::Pick::Is(id.clone())), ..Default::default() })?;
    if a.action == EntityAction::Eliminar {
        tags::delete(db, &id)?;
        let lines = if used > 0 { vec![format!("Se quita de {}", moves(used))] } else { vec![] };
        return Ok(Effect { careful: true, ..Effect::new(format!("Eliminar la etiqueta «{}»", a.name.trim()), lines) });
    }
    let new = tags::rename(db, &id, &need(&a.new_name, "newName")?)?;
    edited(format!("Cambiar la etiqueta «{}»", a.name.trim()), vec![format!("Nombre: {} → {}", a.name.trim(), new.name)])
}

fn rule_line(db: &Db, r: &rules::Rule) -> Result<String> {
    let names = reports::category_names(db)?;
    let tags = tags::list(db)?;
    let category = r.category_id.as_ref().and_then(|id| names.get(id)).cloned();
    let tagged = tags.iter().filter(|t| r.tag_ids.contains(&t.tag.id)).map(|t| format!("#{}", t.tag.name));
    Ok(category.into_iter().chain(tagged).collect::<Vec<_>>().join(", "))
}

fn applied_lines(done: rules::Applied) -> Vec<String> {
    let mut lines = vec![];
    if done.categorized > 0 {
        lines.push(format!("Pone categoría a {} que no tenían", moves(done.categorized)));
    }
    if done.tagged > 0 {
        lines.push(format!("Etiqueta {}", moves(done.tagged)));
    }
    lines
}

fn rule(db: &Db, a: &ChangeRule) -> Result<Effect> {
    let all = rules::list(db)?;
    let find = || -> Result<rules::Rule> {
        let named: Vec<_> = all
            .iter()
            .map(|r| Ok(Named { id: r.id.clone(), names: vec![r.keyword.clone()], label: format!("«{}» → {}", r.keyword, rule_line(db, r)?) }))
            .collect::<Result<_>>()?;
        let id = pick("la regla", &need(&a.keyword, "keyword")?, &named)?;
        rules::get(db, &id)
    };
    let new_category = a.category.as_deref().map(|c| category_or_none(db, c, a.kind)).transpose()?;
    let new_tags = a.tags.as_deref().map(|t| tag_ids(db, t)).transpose()?;
    match a.action {
        RuleAction::Crear => {
            let keyword = need(&a.keyword, "keyword")?;
            if all.iter().any(|r| fold(&r.keyword) == fold(keyword.trim())) {
                return Err(Error::invalid(format!("Ya hay una regla para «{keyword}»: edítala")));
            }
            let r = rules::create(db, &keyword, new_category.flatten().as_deref(), &new_tags.unwrap_or_default())?;
            let mut lines = vec![format!("Pone: {}", rule_line(db, &r)?)];
            let mut careful = false;
            if a.apply_to_existing {
                let done = rules::apply(db, Some(&r.id))?;
                careful = done.categorized.max(done.tagged) >= MANY;
                lines.extend(applied_lines(done));
            }
            Ok(Effect { careful, ..Effect::new(format!("Crear una regla para «{}»", r.keyword), lines) })
        }
        RuleAction::Editar => {
            let old = find()?;
            let r = rules::update(
                db,
                &old.id,
                a.new_keyword.as_deref().unwrap_or(&old.keyword),
                new_category.unwrap_or_else(|| old.category_id.clone()).as_deref(),
                &new_tags.unwrap_or_else(|| old.tag_ids.clone()),
            )?;
            let before = [("Palabra", old.keyword.clone()), ("Pone", rule_line(db, &old)?)];
            let after = [("Palabra", r.keyword.clone()), ("Pone", rule_line(db, &r)?)];
            edited(format!("Cambiar la regla de «{}»", old.keyword), differences(&before, &after))
        }
        RuleAction::Eliminar => {
            let old = find()?;
            let line = format!("Ya no pondrá: {}", rule_line(db, &old)?);
            rules::delete(db, &old.id)?;
            Ok(Effect { careful: true, ..Effect::new(format!("Eliminar la regla de «{}»", old.keyword), vec![line]) })
        }
        RuleAction::Aplicar => {
            let only = a.keyword.is_some().then(find).transpose()?;
            let done = rules::apply(db, only.as_ref().map(|r| r.id.as_str()))?;
            if done == rules::Applied::default() {
                return Err(Error::invalid("Las reglas no cambiarían ningún movimiento"));
            }
            let title = only.map_or_else(|| "Aplicar todas las reglas".into(), |r| format!("Aplicar la regla de «{}»", r.keyword));
            Ok(Effect { careful: done.categorized.max(done.tagged) >= MANY, ..Effect::new(title, applied_lines(done)) })
        }
    }
}

// Recurrentes ----------------------------------------------------------------------------

fn recurring_facts(db: &Db, r: &recurring::Recurring) -> Result<Vec<(&'static str, String)>> {
    let names = reports::category_names(db)?;
    let text = |s: &Option<String>| s.clone().unwrap_or_else(|| "—".into());
    Ok(vec![
        ("Monto", format_money(r.currency, r.amount)),
        ("Día de cada mes", r.day_of_month.to_string()),
        ("Comercio o persona", text(&r.counterparty)),
        ("Nota", text(&r.note)),
        ("Categoría", r.category_id.as_ref().and_then(|id| names.get(id)).cloned().unwrap_or_else(|| "Sin categoría".into())),
    ])
}

fn recurring(db: &Db, a: &ChangeRecurring) -> Result<Effect> {
    let wanted = |kind| a.category.as_deref().map(|c| category_or_none(db, c, Some(kind))).transpose();
    if a.action == RecurringAction::Crear {
        let kind = need(&a.kind, "kind")?;
        let input = recurring::Input {
            kind,
            amount: need(&a.amount, "amount")?,
            currency: a.currency.unwrap_or(Currency::Pen),
            counterparty: a.counterparty.clone(),
            note: a.note.clone(),
            category_id: wanted(kind)?.flatten(),
            day_of_month: need(&a.day_of_month, "dayOfMonth")?,
            start_period: a.start_period.unwrap_or_else(|| Period::of_date(db.today())),
        };
        if input.counterparty.is_none() && input.note.is_none() {
            return Err(Error::invalid("Falta «counterparty» o «note»: con qué nombre reconocerlo"));
        }
        let preview = recurring::preview(db, &input)?;
        let (r, created) = recurring::create(db, &input)?;
        let shown = recurring_facts(db, &r)?.into_iter().skip(1).filter(|(_, v)| v != "—");
        let mut lines: Vec<_> = shown.map(|(name, value)| format!("{name}: {value}")).collect();
        if created > 0 {
            lines.push(format!("Crea ya {} desde {}", moves(created), input.start_period.label().to_lowercase()));
        }
        let warning = (preview.similar > 0).then(|| format!("En esos meses ya hay {} parecidos: quedarían repetidos.", moves(preview.similar)));
        let title = format!("Repetir cada mes un {} de {}", kind_name(kind), format_money(r.currency, r.amount));
        return Ok(Effect { warning, careful: created >= MANY, ..Effect::new(title, lines) });
    }
    let named: Vec<_> = recurring::list(db)?
        .iter()
        .map(|r| {
            let names: Vec<_> = [&r.counterparty, &r.note].into_iter().flatten().cloned().collect();
            let state = if r.ended { ", terminado" } else { "" };
            let label = format!("{} de {}, día {}{state}", names.join(" · "), format_money(r.currency, r.amount), r.day_of_month);
            Named { id: r.id.clone(), names, label }
        })
        .collect();
    let old = recurring::get(db, &pick("el recurrente", &need(&a.which, "which")?, &named)?)?;
    let name = old.counterparty.clone().or(old.note.clone()).unwrap_or_else(|| kind_name(old.kind).into());
    let kept = format!("Conserva {} ya creados", moves(old.generated_count as usize));
    match a.action {
        RecurringAction::Terminar => {
            if old.ended {
                return Err(Error::invalid("Ese recurrente ya terminó"));
            }
            recurring::end(db, &old.id)?;
            Ok(Effect::new(format!("Terminar el recurrente «{name}»"), vec!["Este mes es el último".into(), kept]))
        }
        RecurringAction::Eliminar => {
            recurring::delete(db, &old.id)?;
            Ok(Effect { careful: true, ..Effect::new(format!("Eliminar el recurrente «{name}»"), vec![kept]) })
        }
        _ => {
            let before = recurring_facts(db, &old)?;
            let input = recurring::Input {
                kind: old.kind,
                amount: a.amount.unwrap_or(old.amount),
                currency: a.currency.unwrap_or(old.currency),
                counterparty: a.counterparty.clone().or(old.counterparty),
                note: a.note.clone().or(old.note),
                category_id: wanted(old.kind)?.unwrap_or(old.category_id),
                day_of_month: a.day_of_month.unwrap_or(old.day_of_month),
                start_period: old.start_period,
            };
            let (new, _) = recurring::update(db, &old.id, &input, false)?;
            edited(format!("Cambiar el recurrente «{name}»"), differences(&before, &recurring_facts(db, &new)?))
        }
    }
}

// Por cobrar -----------------------------------------------------------------------------

fn receivable_facts(db: &Db, r: &Receivable) -> Result<Vec<(&'static str, String)>> {
    let names = reports::category_names(db)?;
    let dues: Vec<_> =
        r.installments.iter().map(|i| format!("{} el {}", format_money(r.currency, i.amount), short_date(i.due_on))).collect();
    Ok(vec![
        ("Quién debe", r.counterparty.clone()),
        ("Total", format_money(r.currency, r.total)),
        ("Descripción", r.description.clone().unwrap_or_else(|| "—".into())),
        ("Cuotas", dues.join(", ")),
        ("Categoría", r.category_id.as_ref().and_then(|id| names.get(id)).cloned().unwrap_or_else(|| "Sin categoría".into())),
    ])
}

fn find_receivable(db: &Db, a: &ChangeReceivable) -> Result<Receivable> {
    let list = receivables::list(db)?;
    let named = |open: bool| -> Vec<Named> {
        list.iter()
            .filter(|r| !open || r.status == receivables::Status::Open)
            .map(|r| Named {
                id: r.id.clone(),
                names: [Some(&r.counterparty), r.description.as_ref()].into_iter().flatten().cloned().collect(),
                label: format!(
                    "{}{}, faltan {}",
                    r.counterparty,
                    r.description.as_ref().map(|d| format!(" ({d})")).unwrap_or_default(),
                    format_money(r.currency, r.remaining)
                ),
            })
            .collect()
    };
    let which = a.which.clone().or_else(|| a.counterparty.clone());
    let which = need(&which, "which")?;
    // Entre dos de la misma persona, casi siempre se habla del que sigue abierto.
    let id = pick("el por cobrar", &which, &named(true)).or_else(|e| match e {
        Error::NotFound(_) => pick("el por cobrar", &which, &named(false)),
        e => Err(e),
    })?;
    receivables::get(db, &id)
}

fn receivable(db: &Db, a: &ChangeReceivable) -> Result<Effect> {
    use ReceivableAction as A;
    let income = Some(MovementKind::Income);
    let category = a.category.as_deref().map(|c| category_or_none(db, c, income)).transpose()?;
    let dues = |a: &ChangeReceivable| -> Vec<(NaiveDate, Cents)> { a.installments.iter().map(|d| (d.due_on, d.amount)).collect() };
    let owes = |r: &Receivable| format!("Falta cobrar: {}", format_money(r.currency, r.remaining));

    if a.action == A::Crear {
        let installments = match (a.installments.is_empty(), a.amount, a.date) {
            (false, ..) => dues(a),
            (true, Some(amount), Some(date)) => vec![(date, amount)],
            _ => return Err(Error::invalid("Faltan «installments», o «amount» y «date» si es un solo pago")),
        };
        let r = receivables::create(db, &receivables::Input {
            description: a.description.clone(),
            currency: a.currency.unwrap_or(Currency::Pen),
            category_id: category.flatten(),
            ..receivables::Input::new(need(&a.counterparty, "counterparty")?, installments)
        })?;
        let shown = receivable_facts(db, &r)?.into_iter().skip(2).filter(|(name, v)| v != "—" && (*name != "Categoría" || r.category_id.is_some()));
        let title = format!("Anotar que {} te debe {}", r.counterparty, format_money(r.currency, r.total));
        return Ok(Effect::new(title, shown.map(|(name, value)| format!("{name}: {value}")).collect()));
    }
    if a.action == A::DesdeIngreso {
        let m = movements::get(db, &need(&a.movement_id, "movementId")?)?;
        let r = receivables::from_movement(db, &m.id, need(&a.date, "date")?)?;
        let due = r.installments.first().map(|i| format!("Lo esperas para el {}", short_date(i.due_on)));
        let lines = [Some("Deja de contar como ingreso hasta que paguen".into()), due].into_iter().flatten().collect();
        return Ok(Effect::new(format!("Pasar a por cobrar {}", heading(&m)), lines));
    }

    let old = find_receivable(db, a)?;
    let who = old.counterparty.clone();
    match a.action {
        A::Editar => {
            let installments = match (a.installments.is_empty(), old.installments.as_slice()) {
                (false, _) => dues(a),
                (true, [only]) => vec![(a.date.unwrap_or(only.due_on), a.amount.unwrap_or(only.amount))],
                (true, list) if a.amount.is_none() && a.date.is_none() => list.iter().map(|i| (i.due_on, i.amount)).collect(),
                _ => return Err(Error::invalid("Tiene varias cuotas: envíalas todas en «installments»")),
            };
            let new = receivables::update(db, &old.id, &receivables::Input {
                counterparty: a.counterparty.clone().unwrap_or(old.counterparty.clone()),
                description: a.description.clone().or(old.description.clone()),
                currency: a.currency.unwrap_or(old.currency),
                category_id: category.unwrap_or(old.category_id.clone()),
                installments,
            })?;
            edited(format!("Cambiar lo que te debe {who}"), differences(&receivable_facts(db, &old)?, &receivable_facts(db, &new)?))
        }
        A::RegistrarCobro => {
            let (amount, date) = (a.amount.unwrap_or(old.remaining), a.date.unwrap_or_else(|| db.today()));
            if date > db.today() {
                return Err(Error::invalid("La fecha del cobro no puede ser futura"));
            }
            let new = receivables::add_payment(db, &old.id, amount, date, a.provider.as_deref())?;
            let mut lines = vec![format!("Crea el ingreso del {}", short_date(date)), owes(&new)];
            lines.extend(a.provider.as_ref().map(|p| format!("Banco: {p}")));
            Ok(Effect::new(format!("Registrar que {who} te pagó {}", format_money(old.currency, amount)), lines))
        }
        A::VincularCobro => {
            let m = movements::get(db, &need(&a.movement_id, "movementId")?)?;
            let new = receivables::link_payment(db, &old.id, &m.id, a.amount)?;
            Ok(Effect::new(format!("Vincular un cobro de {who}"), vec![heading(&m), owes(&new)]))
        }
        A::DesvincularCobro => {
            let payment = match (&a.movement_id, old.payments.as_slice()) {
                (Some(id), list) => list.iter().find(|p| p.movement_id == *id),
                (None, [only]) => Some(only),
                (None, list) => {
                    let ids: Vec<_> = list.iter().map(|p| format!("{} ({})", p.movement_id, format_money(old.currency, p.amount))).collect();
                    return Err(Error::invalid(format!("Indica cuál en «movementId»: {}", ids.join(", "))));
                }
            };
            let payment = payment.ok_or_else(|| Error::not_found("Ese ingreso no es un cobro de este por cobrar"))?;
            let new = receivables::unlink_payment(db, &old.id, &payment.id)?;
            let line = format!("El ingreso de {} se queda", format_money(old.currency, payment.movement_amount));
            Ok(Effect { careful: true, ..Effect::new(format!("Desvincular un cobro de {who}"), vec![line, owes(&new)]) })
        }
        A::PosponerCuota => {
            let found = match a.installment {
                Some(n) => old.installments.iter().find(|i| i.position == n as i64),
                None => old.installments.iter().find(|i| i.status != InstallmentStatus::Paid),
            };
            let i = found.ok_or_else(|| Error::not_found("No hay una cuota así por pagar"))?;
            receivables::set_promised_on(db, &old.id, &i.id, a.date)?;
            let day = |d: Option<NaiveDate>| d.map_or_else(|| "—".into(), short_date);
            let line = format!("Fecha prometida: {} → {}", day(i.promised_on), day(a.date));
            Ok(Effect::new(format!("Nueva fecha para la cuota {} de {who}", i.position), vec![line]))
        }
        A::Cerrar => {
            receivables::set_closed(db, &old.id, true)?;
            Ok(Effect::new(format!("Cerrar lo que te debe {who}"), vec![format!("Dejas de esperar {}", format_money(old.currency, old.remaining))]))
        }
        A::Reabrir => {
            let new = receivables::set_closed(db, &old.id, false)?;
            Ok(Effect::new(format!("Reabrir lo que te debe {who}"), vec![owes(&new)]))
        }
        A::Eliminar => {
            receivables::delete(db, &old.id)?;
            let mut lines = vec![owes(&old)];
            if !old.payments.is_empty() {
                lines.push("Los ingresos ya cobrados se quedan".into());
            }
            Ok(Effect { careful: true, ..Effect::new(format!("Eliminar lo que te debe {who}"), lines) })
        }
        A::Crear | A::DesdeIngreso => unreachable!("ya se atendieron"),
    }
}

// Apartados --------------------------------------------------------------------------------

fn allocation_facts(db: &Db, a: &Allocation) -> Result<Vec<(&'static str, String)>> {
    let names = reports::category_names(db)?;
    let list = |ids: &[String]| {
        let found: Vec<_> = ids.iter().filter_map(|id| names.get(id).cloned()).collect();
        if found.is_empty() { "—".into() } else { found.join(", ") }
    };
    let yes = |b: bool| if b { "sí" } else { "no" }.to_owned();
    let patterns = &a.payment_counterparty_patterns;
    Ok(vec![
        ("Nombre", a.name.clone()),
        ("Porcentaje", format!("{} %", a.percent.short())),
        ("Desde", a.starts_on.label().to_lowercase()),
        ("Activo", yes(a.enabled)),
        ("Solo ingresos con recibo", yes(a.income_scope == IncomeScope::RhOnly)),
        ("Descuenta antes el impuesto", yes(a.rh_tax_first)),
        ("Ingresos que no cuentan", list(&a.excluded_income_category_ids)),
        ("Gastos que cuentan como apartado", list(&a.payment_category_ids)),
        ("Comercios que cuentan como apartado", if patterns.is_empty() { "—".into() } else { patterns.join(", ") }),
        ("Cuenta los pagos a SUNAT", yes(a.count_sunat_payments)),
    ])
}

fn allocation(db: &Db, a: &ChangeAllocation) -> Result<Effect> {
    use AllocationAction as A;
    let all = allocations::list(db)?;
    let mut target = if a.action == A::Crear {
        Allocation::draft(a.name.clone(), a.starts_on.unwrap_or_else(|| Period::of_date(db.today())))
    } else {
        let named: Vec<_> =
            all.iter().map(|x| Named { id: x.id.clone(), names: vec![x.name.clone()], label: x.name.clone() }).collect();
        allocations::get(db, &pick("el apartado", &a.name, &named)?)?
    };
    let old = target.clone();
    let period = a.period.unwrap_or_else(|| Period::of_date(db.today()));
    let currency = a.currency.unwrap_or(Currency::Pen);
    match a.action {
        A::Eliminar => {
            allocations::delete(db, &old.id)?;
            let lines = vec!["Tus movimientos no cambian; se pierden sus marcas de «ya lo aparté»".into()];
            return Ok(Effect { careful: true, ..Effect::new(format!("Eliminar el apartado «{}»", old.name), lines) });
        }
        A::Marcar => {
            let mark = Mark { period, currency, amount: need(&a.amount, "amount")?, note: a.note.clone() };
            allocations::set_mark(db, &old.id, &mark)?;
            let title = format!("Marcar {} como apartado para «{}»", format_money(currency, mark.amount), old.name);
            let line = format!("{}. Si ya había una marca de ese mes, la reemplaza", period.label());
            return Ok(Effect::new(title, vec![line]));
        }
        A::Desmarcar => {
            allocations::delete_mark(db, &old.id, period, currency)?;
            return Ok(Effect::new(format!("Quitar la marca de «{}»", old.name), vec![period.label()]));
        }
        A::Crear | A::Editar => {}
    }
    let ids = |names: &[String], kind| names.iter().map(|n| category_id(db, n, Some(kind))).collect::<Result<Vec<_>>>();
    if let Some(name) = &a.new_name {
        target.name = name.clone();
    }
    target.percent = a.percent.unwrap_or(target.percent);
    target.enabled = a.enabled.unwrap_or(target.enabled);
    target.starts_on = a.starts_on.unwrap_or(target.starts_on);
    if let Some(only) = a.only_receipts {
        target.income_scope = if only { IncomeScope::RhOnly } else { IncomeScope::All };
    }
    target.rh_tax_first = a.after_tax.unwrap_or(target.rh_tax_first);
    if let Some(names) = &a.excluded_income_categories {
        target.excluded_income_category_ids = ids(names, MovementKind::Income)?;
    }
    if let Some(names) = &a.payment_categories {
        target.payment_category_ids = ids(names, MovementKind::Expense)?;
    }
    if let Some(patterns) = &a.payment_counterparties {
        target.payment_counterparty_patterns = patterns.clone();
    }
    target.count_sunat_payments = a.count_sunat_payments.unwrap_or(target.count_sunat_payments);
    let new = if a.action == A::Crear { allocations::create(db, &target)? } else { allocations::update(db, &target)? };
    let mut moved = None;
    if let Some(position) = a.position {
        let mut order: Vec<_> = allocations::list(db)?.into_iter().map(|x| x.id).filter(|id| *id != new.id).collect();
        let at = position.saturating_sub(1).min(order.len());
        order.insert(at, new.id.clone());
        allocations::reorder(db, &order)?;
        moved = Some(format!("Lugar en la lista: {}", at + 1));
    }
    let after = allocation_facts(db, &new)?;
    if a.action == A::Crear {
        let shown = after.into_iter().skip(1).filter(|(_, v)| !matches!(v.as_str(), "—" | "no" | "sí"));
        let lines = shown.map(|(name, value)| format!("{name}: {value}")).chain(moved).collect();
        return Ok(Effect::new(format!("Crear el apartado «{}»", new.name), lines));
    }
    let mut lines = differences(&allocation_facts(db, &old)?, &after);
    lines.extend(moved);
    edited(format!("Cambiar el apartado «{}»", old.name), lines)
}

// Impuestos y recibos ------------------------------------------------------------------------

fn tax(db: &Db, a: &ChangeTax) -> Result<Effect> {
    use TaxAction as A;
    let period = || need(&a.period, "period");
    let merchant = || need(&a.merchant, "merchant");
    match a.action {
        A::MarcarPagado => {
            let period = period()?;
            taxes::mark_paid(db, period, a.amount, a.date)?;
            let paid = taxes::summary(db, period.year)?.months.into_iter().find(|m| m.period == period).and_then(|m| m.paid);
            let paid = paid.ok_or_else(|| Error::invalid("No se pudo marcar ese mes"))?;
            let lines = vec![format!("{} pagados el {}", format_money(Currency::Pen, paid.amount), short_date(paid.paid_on))];
            Ok(Effect::new(format!("Marcar pagado el impuesto de {}", period.label().to_lowercase()), lines))
        }
        A::DesmarcarPagado => {
            let period = period()?;
            taxes::unmark_paid(db, period)?;
            let title = format!("Quitar el pago del impuesto de {}", period.label().to_lowercase());
            Ok(Effect { careful: true, ..Effect::new(title, vec!["Vuelve a figurar como pendiente".into()]) })
        }
        A::Ruc => {
            let ruc = need(&a.ruc, "ruc")?;
            taxes::set_ruc(db, &ruc)?;
            Ok(Effect::new("Guardar tu RUC", vec![ruc.trim().to_owned()]))
        }
        A::Suspension => {
            let date = need(&a.date, "date")?;
            taxes::set_suspension(db, date)?;
            Ok(Effect::new("Guardar tu suspensión de retenciones", vec![format!("Constancia del {}", short_date(date))]))
        }
        A::QuitarSuspension => {
            use chrono::Datelike;
            let year = a.year.unwrap_or_else(|| db.today().year());
            taxes::clear_suspension(db, year)?;
            Ok(Effect { careful: true, ..Effect::new(format!("Quitar la suspensión de {year}"), vec![]) })
        }
        A::Uit => {
            let (year, value) = (need(&a.year, "year")?, need(&a.amount, "amount")?);
            taxes::set_uit(db, year, value)?;
            Ok(Effect::new(format!("Fijar la UIT de {year}"), vec![format_money(Currency::Pen, value)]))
        }
        A::ComercioDeducible => {
            let (merchant, concept) = (merchant()?, need(&a.concept, "concept")?);
            deductions::set_merchant(db, &merchant, Some(concept))?;
            Ok(Effect::new(format!("Contar «{merchant}» para la deducción de 3 UIT"), vec![deductions::label(concept).into()]))
        }
        A::ComercioNoDeducible => {
            let merchant = merchant()?;
            deductions::set_merchant(db, &merchant, None)?;
            Ok(Effect::new(format!("No contar «{merchant}» para la deducción de 3 UIT"), vec![]))
        }
        A::OlvidarComercio => {
            let merchant = merchant()?;
            deductions::clear_merchant(db, &merchant)?;
            Ok(Effect::new(format!("Volver a preguntar por «{merchant}»"), vec![]))
        }
    }
}

fn receipt(db: &Db, a: &ChangeReceipt) -> Result<Effect> {
    if a.action == ReceiptAction::Crear {
        let date = a.date.unwrap_or_else(|| db.today());
        let category = a.category.as_deref().map(|c| category_or_none(db, c, Some(MovementKind::Income))).transpose()?;
        let made = rhe::create_draft(db, &NewDraft {
            client_doc_type: a.client_doc_type.unwrap_or(DocType::SinDocumento),
            client_doc_number: a.client_doc_number.clone(),
            client_name: need(&a.client_name, "clientName")?,
            description: need(&a.description, "description")?,
            gross_amount: need(&a.gross_amount, "grossAmount")?,
            withholding: a.withholding,
            occurred_at: Some(instant(db, Some(date))),
            category_id: category.flatten(),
            paid: a.paid,
        })?;
        let (d, net) = (&made.draft, format_money(Currency::Pen, made.draft.net_amount));
        let money = if a.paid {
            format!("Registra el ingreso de {net} del {}", short_date(date))
        } else {
            format!("Deja por cobrar {net} para el {}", short_date(date))
        };
        let mut lines = vec![d.description.clone(), money];
        if d.withholding {
            lines.push("Con retención del 8 %".into());
        }
        lines.push("El recibo se emite en SUNAT, no aquí".into());
        let title = format!("Recibo por emitir a {} por {}", d.client_name, format_money(Currency::Pen, d.gross_amount));
        return Ok(Effect::new(title, lines));
    }
    let settle = match a.action {
        ReceiptAction::AntiguosPagados => Some((rhe::Settle::Paid, "Registrar como cobrados")),
        ReceiptAction::AntiguosPorCobrar => Some((rhe::Settle::Owed, "Pasar a Por cobrar")),
        ReceiptAction::AntiguosOmitir => Some((rhe::Settle::LeaveOut, "No registrar")),
        _ => None,
    };
    if let Some((how, title)) = settle {
        let mut old = rhe::unsettled(db)?;
        if !a.ids.is_empty() {
            old.retain(|r| a.ids.contains(&r.id));
        }
        if old.is_empty() {
            return Err(Error::invalid("No hay recibos antiguos que esperen respuesta"));
        }
        let ids: Vec<_> = old.iter().map(|r| r.id.clone()).collect();
        let done = rhe::settle_old(db, &ids, how)?;
        let line = |r: &rhe::Receipt| {
            let client = r.client_name.as_deref().unwrap_or("Sin nombre");
            format!("{} · {client} · {} · {}", r.serie_numero, format_money(r.currency, r.net_amount), short_date(r.issued_on))
        };
        let mut lines: Vec<_> = old.iter().take(MAX_LINES).map(line).collect();
        if old.len() > MAX_LINES {
            lines.push(format!("y {} más", old.len() - MAX_LINES));
        }
        let title = format!("{title} {}", count(done, "recibo antiguo", "recibos antiguos"));
        return Ok(Effect { careful: done >= MANY, ..Effect::new(title, lines) });
    }
    let pending = rhe::drafts(db, Some(DraftStatus::Pending))?;
    let named: Vec<_> = pending
        .iter()
        .map(|d| Named {
            id: d.id.clone(),
            names: vec![d.client_name.clone(), d.description.clone()],
            label: format!("{} por {} ({})", d.client_name, format_money(Currency::Pen, d.gross_amount), d.description),
        })
        .collect();
    let id = pick("el recibo por emitir", &need(&a.which, "which")?, &named)?;
    let label = named.into_iter().find(|n| n.id == id).map(|n| n.label).unwrap_or_default();
    if a.action == ReceiptAction::MarcarEmitido {
        let d = rhe::mark_emitted(db, &id, &need(&a.number, "number")?)?;
        return Ok(Effect::new(format!("Marcar emitido el recibo {}", d.serie_numero.unwrap_or_default()), vec![label]));
    }
    rhe::discard_draft(db, &id)?;
    Ok(Effect { careful: true, ..Effect::new("Descartar un recibo por emitir", vec![label, "El ingreso, si lo había, se queda".into()]) })
}

// Personas y cuentas propias --------------------------------------------------------------------

fn person(db: &Db, a: &ChangePerson) -> Result<Effect> {
    let (from, to) = (NaiveDate::from_ymd_opt(1990, 1, 1), NaiveDate::from_ymd_opt(2200, 1, 1));
    let report = people::report(db, from.unwrap_or_default(), to.unwrap_or_default())?;
    let mut keys: Vec<(String, String)> = vec![];
    for p in report.sent.iter().chain(&report.received) {
        let own = std::iter::once((p.key.clone(), p.name.clone()));
        for entry in own.chain(p.aliases.iter().map(|x| (x.key.clone(), x.name.clone()))) {
            if !keys.contains(&entry) {
                keys.push(entry);
            }
        }
    }
    let named: Vec<_> =
        keys.into_iter().map(|(id, name)| Named { id, names: vec![name.clone()], label: name }).collect();
    let find = |name: &str| -> Result<(String, String)> {
        let id = pick("la persona", name, &named)?;
        let label = named.iter().find(|n| n.id == id).map(|n| n.label.clone()).unwrap_or_default();
        Ok((id, label))
    };
    let ((alias, name), (key, other)) = (find(&a.name)?, find(&a.other)?);
    let (kind, title) = match a.action {
        PersonAction::Juntar => (LinkKind::Merge, format!("Juntar a {name} con {other}")),
        PersonAction::Separar => (LinkKind::Split, format!("Separar a {name} de {other}")),
    };
    people::add_link(db, kind, &alias, &key)?;
    Ok(Effect::new(title, vec!["Solo cambia cómo se agrupan en Personas".into()]))
}

fn own_accounts(db: &Db, a: &ChangeOwnAccounts) -> Result<Effect> {
    let mut lines = vec![];
    let show = |list: Vec<String>| if list.is_empty() { "—".into() } else { list.join(", ") };
    if let Some(names) = &a.own_names {
        let before = exclusion::own_names(db)?;
        lines.push(format!("Tus nombres: {} → {}", show(before), show(exclusion::set_own_names(db, names)?)));
    }
    if let Some(list) = &a.destinations {
        let text = |d: &exclusion::Destinations| show(d.iter().map(|(from, to)| format!("{from} a {to}")).collect());
        let before = exclusion::destinations(db)?;
        let new = list.iter().map(|d| (d.from.clone(), d.to.clone())).collect();
        lines.push(format!("Transferencias propias: {} → {}", text(&before), text(&exclusion::set_destinations(db, &new)?)));
    }
    edited("Cambiar cómo se reconocen tus cuentas propias".into(), lines)
}

fn account(db: &Db, a: &ChangeAccount) -> Result<Effect> {
    use AccountAction as A;
    // Lo que se debe se dice en positivo y se guarda en negativo.
    let signed = |kind: AccountKind, v: Cents| if kind == AccountKind::Card { -v.abs() } else { v };
    let says = |kind: AccountKind, currency: Currency, v: Cents| {
        let verb = if kind == AccountKind::Card { "Debes" } else { "Tienes" };
        format!("{verb} {}", format_money(currency, if kind == AccountKind::Card { v.abs() } else { v }))
    };
    let days = |closing: Option<u32>, due: Option<u32>| {
        closing.zip(due).map(|(c, d)| format!("Cierra el {c} y se paga el {d}"))
    };
    if a.action == A::Crear {
        let kind = need(&a.kind, "kind")?;
        let base = accounts::Input::new(a.name.clone(), kind);
        let currency = if kind == AccountKind::Bank { a.currency.or(base.currency) } else { None };
        let input = accounts::Input {
            currency,
            provider: a.provider.clone(),
            closing_day: a.closing_day,
            due_day: a.due_day,
            ..base
        };
        let main = a.currency.unwrap_or(Currency::Pen);
        let balances: Vec<_> = a.balance.map(|b| (main, signed(kind, b))).into_iter().collect();
        let made = accounts::create(db, &input, &balances)?;
        let lines = [
            made.provider.as_ref().map(|p| format!("Banco: {p}")),
            a.balance.map(|b| says(kind, main, b)),
            days(made.closing_day, made.due_day),
        ];
        let what = if made.is_card() { "la tarjeta" } else { "la cuenta" };
        return Ok(Effect::new(format!("Crear {what} «{}»", made.name), lines.into_iter().flatten().collect()));
    }
    let found = accounts::find(db, &a.name)?;
    let currency = a.currency.or(found.currency).unwrap_or(Currency::Pen);
    match a.action {
        A::Crear => unreachable!("ya se atendió"),
        A::Editar => {
            let input = accounts::Input {
                name: a.new_name.clone().unwrap_or_else(|| found.name.clone()),
                kind: a.kind.unwrap_or(found.kind),
                currency: a.currency.or(found.currency),
                provider: a.provider.clone().or_else(|| found.provider.clone()),
                number: found.number.clone(),
                closing_day: a.closing_day.or(found.closing_day),
                due_day: a.due_day.or(found.due_day),
            };
            let now = accounts::update(db, &found.id, &input)?;
            let shown = |x: &accounts::Account| {
                let text = |s: Option<String>| s.unwrap_or_else(|| "—".into());
                vec![
                    ("Nombre", x.name.clone()),
                    ("Banco", text(x.provider.clone())),
                    ("Ciclo", text(days(x.closing_day, x.due_day))),
                    ("Moneda", x.currency.map_or("Soles y dólares".into(), |c| c.code().to_owned())),
                ]
            };
            edited(format!("Cambiar «{}»", found.name), differences(&shown(&found), &shown(&now)))
        }
        A::Eliminar => {
            let filter = Filter { account: Some(movements::Pick::Is(found.id.clone())), ..Default::default() };
            let n = movements::count(db, &filter)?;
            accounts::delete(db, &found.id)?;
            let lines = if n == 0 { vec![] } else { vec![format!("Sin cuenta desde ahora: {}", moves(n))] };
            Ok(Effect { careful: true, ..Effect::new(format!("Eliminar la cuenta «{}»", found.name), lines) })
        }
        A::Saldo => {
            let balance = need(&a.balance, "balance")?;
            let at = accounts::moment(db, a.date);
            accounts::check(db, &found.id, currency, at, signed(found.kind, balance), BalanceSource::Manual)?;
            let mut lines = vec![says(found.kind, currency, balance), format!("Al {}", short_date(lima_date(at)))];
            let same = |c: &accounts::Checked| c.currency == currency && c.at == at;
            if let Some(gap) = accounts::history(db, &found.id)?.iter().find(|c| same(c)).and_then(|c| c.gap).filter(|g| *g != Cents::ZERO) {
                lines.push(format!("No calza por {} con lo que tienes anotado", format_money(currency, gap.abs())));
            }
            Ok(Effect::new(format!("Anotar el saldo de «{}»", found.name), lines))
        }
        A::Pase => {
            let (to, amount) = (accounts::find(db, &need(&a.to, "to")?)?, need(&a.amount, "amount")?);
            let at = instant(db, a.date);
            if lima_date(at) > db.today() {
                return Err(Error::invalid("Esa fecha todavía no llega"));
            }
            accounts::transfer(db, &Transfer { from: found.id.clone(), to: to.id.clone(), currency, amount, at })?;
            let title = if to.is_card() {
                format!("Pagar {} de «{}»", format_money(currency, amount), to.name)
            } else {
                format!("Pasar {} a «{}»", format_money(currency, amount), to.name)
            };
            Ok(Effect::new(title, vec![format!("Desde: {}", found.name), format!("Fecha: {}", short_date(lima_date(at))), "No cuenta como gasto".into()]))
        }
    }
}

fn budget(db: &Db, a: &ChangeBudget) -> Result<Effect> {
    let from = a.from.unwrap_or_else(|| Period::of_date(db.today()));
    let currency = a.currency.unwrap_or(Currency::Pen);
    let category = a.category.as_deref().map(|c| category_id(db, c, Some(MovementKind::Expense))).transpose()?;
    let find = || -> Result<Option<budgets::Progress>> {
        let same = |p: &budgets::Progress| p.budget.category_id == category && p.budget.currency == currency;
        Ok(budgets::progress(db, from)?.into_iter().find(same))
    };
    let before = find()?;
    let what = match &category {
        Some(id) => format!("«{}»", categories::get(db, id)?.name),
        None => "todo el mes".to_owned(),
    };
    let since = format!("Desde {}", from.label().to_lowercase());
    if a.action == BudgetAction::Quitar {
        budgets::remove(db, category.as_deref(), currency, from)?;
        return Ok(Effect::new(format!("Quitar el presupuesto de {what}"), vec![since]));
    }
    let amount = need(&a.amount, "amount")?;
    let carry = a.carry.unwrap_or(before.as_ref().is_some_and(|p| p.budget.carry));
    budgets::set(db, category.as_deref(), currency, amount, carry, from)?;
    let mut lines = vec![match &before {
        Some(p) => format!("Al mes: {} → {}", format_money(currency, p.budget.amount), format_money(currency, amount)),
        None => format!("Al mes: {}", format_money(currency, amount)),
    }];
    lines.push(since);
    if carry {
        lines.push("Lo que sobra o falta pasa al mes siguiente".into());
    }
    if let Some(p) = find()? {
        lines.push(format!("Llevas gastado {}", format_money(currency, p.spent)));
    }
    Ok(Effect::new(format!("Presupuesto de {what}"), lines))
}
