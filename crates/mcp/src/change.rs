//! Cambios pedidos en el chat de Caudal. Solo existen dentro de esa conversación
//! y ninguno toca las cuentas: quedan ensayados y a la vista, por confirmar.

use crate::Caudal;
use caudal_core::error::{Error, Result};
use caudal_core::services::changes::{self, Change, ChangeStatus, Entry};
use caudal_core::services::{exclusion, proposals, reports, rhe, rules, tags};
use caudal_core::Db;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::{schemars, tool, tool_router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;

const NEXT: &str = "Quedó en una tarjeta de la app, donde la persona lo confirma. No está hecho todavía: descríbelo sin decir que ya se hizo.";
const MAX_LISTED: usize = 60;

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WithdrawArgs {
    /// Los «pendingId» que ya no van.
    ids: Vec<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AmendArgs {
    /// Cuál. Se puede omitir si solo hay uno por confirmar.
    pending_id: Option<String>,
    /// Solo los datos que cambian, con los nombres de la herramienta con que lo pediste. Por ejemplo {"amount": 32}.
    fields: serde_json::Map<String, Value>,
}

fn pending(e: &Entry) -> Value {
    let mut v = json!({"pendingId": e.id, "title": e.effect.title, "details": e.effect.lines, "next": NEXT});
    if let Some(warning) = &e.effect.warning {
        v["warning"] = json!(warning);
    }
    v
}

fn withdraw(db: &Db, turn: &str, ids: &[String]) -> Result<Value> {
    let known = changes::of_turn(db, turn)?;
    if let Some(id) = ids.iter().find(|id| !known.iter().any(|e| e.id == **id && e.status == ChangeStatus::Pending)) {
        return Err(Error::not_found(format!("No hay ningún cambio por confirmar con el id «{id}»")));
    }
    for id in ids {
        changes::cancel(db, turn, Some(id))?;
    }
    let left = changes::of_turn(db, turn)?.iter().filter(|e| e.status == ChangeStatus::Pending).count();
    Ok(json!({
        "withdrawn": ids.len(),
        "stillPending": left,
    }))
}

fn to_decide(db: &Db) -> Result<Value> {
    let waiting = proposals::pending(db)?;
    let list = waiting
        .iter()
        .take(MAX_LISTED)
        .map(|p| {
            let text = changes::proposal_line(db, &p.payload)?;
            Ok(json!({"id": p.id, "text": text, "reason": p.reason, "warning": proposals::warning(db, p)?}))
        })
        .collect::<Result<Vec<_>>>()?;
    let categories = reports::category_names(db)?;
    let tag_names: HashMap<_, _> = tags::list(db)?.into_iter().map(|t| (t.tag.id, t.tag.name)).collect();
    let rules: Vec<_> = rules::list(db)?
        .iter()
        .map(|r| {
            let category = r.category_id.as_ref().and_then(|id| categories.get(id));
            let tags: Vec<_> = r.tag_ids.iter().filter_map(|id| tag_names.get(id)).collect();
            json!({"keyword": r.keyword, "category": category, "tags": tags})
        })
        .collect();
    let receipts: Vec<_> = rhe::drafts(db, Some(rhe::DraftStatus::Pending))?
        .iter()
        .map(|d| json!({"id": d.id, "client": d.client_name, "description": d.description, "gross": d.gross_amount}))
        .collect();
    let old = rhe::unsettled(db)?;
    let old_receipts: Vec<_> = old
        .iter()
        .take(MAX_LISTED)
        .map(|r| json!({"id": r.id, "number": r.serie_numero, "client": r.client_name, "issuedOn": r.issued_on, "net": r.net_amount, "currency": r.currency}))
        .collect();
    Ok(json!({
        "oldReceipts": {"total": old.len(), "list": old_receipts},
        "proposals": {"total": waiting.len(), "list": list},
        "receiptsToIssue": receipts,
        "rules": rules,
        "ownNames": exclusion::own_names(db)?,
        "transferDestinations": exclusion::destinations(db)?,
    }))
}

impl Caudal {
    fn change(&self, change: Change) -> CallToolResult {
        self.json(|db| {
            let entry = changes::propose(db, &self.turn, change)?;
            let mut v = pending(&entry);
            if let Some(twin) = changes::twin(&changes::of_turn(db, &self.turn)?, &entry) {
                v["alsoPending"] = json!(format!(
                    "También sigue por confirmar «{}» (pendingId {}). Si este lo corrige, llama ahora a quitar_pendientes con ese id: si no, se harían los dos.",
                    twin.effect.title, twin.id
                ));
            }
            Ok(v)
        })
    }
}

/// Una herramienta por operación: el nombre y la descripción son lo único que cambia.
macro_rules! change_tools {
    ($($fn:ident($args:ident) => $variant:ident, $name:literal, $title:literal, $destructive:literal, $description:literal;)+) => {
        #[tool_router(router = change_tools, vis = "pub(crate)")]
        impl Caudal {
            $(
                #[tool(
                    name = $name,
                    description = $description,
                    annotations(title = $title, read_only_hint = false, destructive_hint = $destructive, open_world_hint = false)
                )]
                fn $fn(&self, Parameters(a): Parameters<changes::$args>) -> CallToolResult {
                    self.change(Change::$variant(a))
                }
            )+

            #[tool(
                name = "corregir_pendiente",
                description = "Corrige un cambio que sigue por confirmar («fueron 32», «fue ayer», «con Yape»). Queda corregido en la misma tarjeta.",
                annotations(title = "Corregir un cambio por confirmar", read_only_hint = false, destructive_hint = false, open_world_hint = false)
            )]
            fn amend(&self, Parameters(a): Parameters<AmendArgs>) -> CallToolResult {
                self.json(|db| changes::amend(db, &self.turn, a.pending_id.as_deref(), a.fields).map(|e| pending(&e)))
            }

            #[tool(
                name = "quitar_pendientes",
                description = "Retira cambios que pediste y siguen por confirmar, si la persona ya no los quiere.",
                annotations(title = "Retirar cambios por confirmar", read_only_hint = false, destructive_hint = false, open_world_hint = false)
            )]
            fn withdraw(&self, Parameters(a): Parameters<WithdrawArgs>) -> CallToolResult {
                self.json(|db| withdraw(db, &self.turn, &a.ids))
            }

            #[tool(
                name = "pendientes_y_ajustes",
                description = "Lo que espera una decisión y lo configurado: propuestas por aprobar, recibos por honorarios por emitir y los antiguos que no se sabe si se cobraron, reglas, nombres propios en los bancos y a qué banco propio llega cada transferencia.",
                annotations(title = "Pendientes y ajustes", read_only_hint = true, open_world_hint = false)
            )]
            fn to_decide(&self) -> CallToolResult {
                self.json(to_decide)
            }
        }
    };
}

change_tools! {
    create_movement(CreateMovement) => CreateMovement, "registrar_movimiento", "Registrar un movimiento", false,
        "Registra un gasto o un ingreso. Si le pagaron algo que le debían, usa por_cobrar_cambiar con registrar_cobro.";
    edit_movements(EditMovements) => EditMovements, "editar_movimientos", "Editar movimientos", false,
        "Cambia uno o varios movimientos: monto, moneda, tipo (gasto o ingreso), fecha, comercio, nota, banco, categoría, etiquetas, si cuenta en los totales y si está revisado. Manda solo lo que cambia.";
    delete_movements(DeleteMovements) => DeleteMovements, "eliminar_movimientos", "Eliminar movimientos", true,
        "Elimina uno o varios movimientos por su id, que da buscar_movimientos. Si solo no debe contar en los totales, usa editar_movimientos con excluded.";
    change_inbox(ChangeInbox) => Inbox, "revisar_bandeja", "Revisar lo pendiente", false,
        "Da el visto bueno a lo pendiente: lo de Por revisar, las propuestas de un agente, o los pagos de tarjeta y transferencias propias que todavía cuentan.";
    change_category(ChangeCategory) => Category, "categoria_cambiar", "Cambiar categorías", true,
        "Crea, edita o elimina una categoría.";
    change_tag(ChangeTag) => Tag, "etiqueta_cambiar", "Cambiar etiquetas", true, "Crea, renombra o elimina una etiqueta.";
    change_rule(ChangeRule) => Rule, "regla_cambiar", "Cambiar reglas", true,
        "Crea, edita, elimina o aplica una regla: lo que contenga la palabra clave recibe esa categoría o esas etiquetas.";
    change_recurring(ChangeRecurring) => Recurring, "recurrente_cambiar", "Cambiar recurrentes", true,
        "Crea, edita, termina o elimina algo que se repite cada mes: alquiler, sueldo, suscripciones.";
    change_receivable(ChangeReceivable) => Receivable, "por_cobrar_cambiar", "Cambiar lo que le deben", true,
        "Lo que le deben a la persona: anotarlo, editarlo, registrar que pagaron, posponer una cuota, cerrarlo o eliminarlo.";
    change_allocation(ChangeAllocation) => Allocation, "apartado_cambiar", "Cambiar apartados", true,
        "Crea, edita o elimina un apartado (parte de cada ingreso que se reserva), o marca un mes como ya apartado.";
    change_tax(ChangeTax) => Tax, "impuesto_cambiar", "Cambiar impuestos", false,
        "Pagos a cuenta de renta, RUC, suspensión de retenciones, valor de la UIT y qué comercios son deducibles.";
    change_receipt(ChangeReceipt) => Receipt, "recibo_cambiar", "Cambiar recibos por honorarios", false,
        "Recibos por honorarios: crear uno por emitir, anotar el número con que se emitió o descartarlo, y decir si los antiguos ya se cobraron. No emite en SUNAT.";
    change_person(ChangePerson) => Person, "persona_cambiar", "Juntar o separar personas", false,
        "Junta dos nombres que son la misma persona, o los separa.";
    change_own_accounts(ChangeOwnAccounts) => OwnAccounts, "cuentas_propias_cambiar", "Cambiar cuentas propias", false,
        "Los nombres de la persona en sus bancos y a qué banco propio llega lo que se transfiere.";
    change_budget(ChangeBudget) => Budget, "presupuesto_cambiar", "Cambiar el presupuesto", false,
        "Poner, cambiar o quitar cuánto se quiere gastar al mes en una categoría o en total.";
    change_account(ChangeAccount) => Account, "cuenta_cambiar", "Cambiar cuentas y tarjetas", true,
        "Cuentas, efectivo y tarjetas de crédito: crear, editar o eliminar una, anotar su saldo, pasar plata entre ellas y pagar una tarjeta. Pagar una tarjeta propia va aquí, con pase, y no en registrar_movimiento.";
}
