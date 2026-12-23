//! Tipos del dominio compartidos por servicios, interfaz y MCP.

use crate::money::{Cents, Currency, FxRate};
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

/// Enum guardado como texto en SQLite y JSON, con conversión en ambos sentidos.
macro_rules! text_enum {
    ($(#[$doc:meta])* $name:ident { $($(#[$vdoc:meta])* $variant:ident = $text:literal),+ $(,)? }) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
        #[schemars(inline)]
        pub enum $name { $($(#[$vdoc])* #[serde(rename = $text)] $variant),+ }
        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];
            pub fn as_str(self) -> &'static str { match self { $(Self::$variant => $text),+ } }
            pub fn parse(s: &str) -> Option<Self> { match s { $($text => Some(Self::$variant),)+ _ => None } }
        }
        impl rusqlite::ToSql for $name {
            fn to_sql(&self, a: rusqlite::types::Assign) -> rusqlite::Result<()> { self.as_str().to_sql(a) }
        }
        impl rusqlite::types::FromSql for $name {
            fn column_result(v: rusqlite::types::ValueRef<'_>) -> rusqlite::types::FromSqlResult<Self> {
                Self::parse(v.as_str()?).ok_or(rusqlite::types::FromSqlError::InvalidType)
            }
        }
    };
}
#[allow(unused_imports)]
pub(crate) use text_enum;

text_enum!(MovementKind { Income = "income", Expense = "expense" });
text_enum!(MovementSource {
    Manual = "manual",
    Email = "email",
    AndroidNotification = "android_notification",
    Statement = "statement",
    Agent = "agent",
});
text_enum!(
    /// Por qué la detección automática sacó un movimiento de los totales.
    ExclusionReason { CardPayment = "card_payment", OwnTransfer = "own_transfer" }
);
text_enum!(
    /// Conceptos de la deducción adicional de 3 UIT (art. 46 LIR).
    DeductionConcept {
        RestaurantesHoteles = "restaurantes_hoteles",
        ServiciosMedicos = "servicios_medicos",
        ServiciosProfesionales = "servicios_profesionales",
        Alquiler = "alquiler",
        EssaludHogar = "essalud_hogar",
    }
);

impl rusqlite::ToSql for Currency {
    fn to_sql(&self, a: rusqlite::types::Assign) -> rusqlite::Result<()> {
        self.code().to_sql(a)
    }
}
impl rusqlite::types::FromSql for Currency {
    fn column_result(v: rusqlite::types::ValueRef<'_>) -> rusqlite::types::FromSqlResult<Self> {
        Self::parse(v.as_str()?).ok_or(rusqlite::types::FromSqlError::InvalidType)
    }
}

macro_rules! integer_column {
    ($($t:ty),+) => {$(
        impl rusqlite::ToSql for $t {
            fn to_sql(&self, a: rusqlite::types::Assign) -> rusqlite::Result<()> { a.assign_int(self.0) }
        }
        impl rusqlite::types::FromSql for $t {
            fn column_result(v: rusqlite::types::ValueRef<'_>) -> rusqlite::types::FromSqlResult<Self> {
                v.as_i64().map(Self)
            }
        }
    )+};
}
integer_column!(Cents, FxRate, crate::money::Percent);

impl rusqlite::ToSql for crate::dates::Period {
    fn to_sql(&self, a: rusqlite::types::Assign) -> rusqlite::Result<()> {
        self.to_string().to_sql(a)
    }
}
impl rusqlite::types::FromSql for crate::dates::Period {
    fn column_result(v: rusqlite::types::ValueRef<'_>) -> rusqlite::types::FromSqlResult<Self> {
        Self::parse(v.as_str()?).ok_or(rusqlite::types::FromSqlError::InvalidType)
    }
}

/// Instante ISO guardado como texto.
pub fn instant_column(row: &rusqlite::Row<'_>, name: &str) -> rusqlite::Result<DateTime<Utc>> {
    let s: String = row.get(name)?;
    crate::dates::from_iso(&s).ok_or_else(|| bad_column(name))
}
/// Fecha "AAAA-MM-DD" guardada como texto.
pub fn date_column(row: &rusqlite::Row<'_>, name: &str) -> rusqlite::Result<NaiveDate> {
    let s: String = row.get(name)?;
    crate::dates::parse_date(&s).ok_or_else(|| bad_column(name))
}
/// Lista guardada como JSON.
pub fn json_column<T: serde::de::DeserializeOwned>(row: &rusqlite::Row<'_>, name: &str) -> rusqlite::Result<T> {
    let s: String = row.get(name)?;
    serde_json::from_str(&s).map_err(|_| bad_column(name))
}
fn bad_column(name: &str) -> rusqlite::Error {
    rusqlite::Error::InvalidColumnType(0, name.to_owned(), rusqlite::types::Type::Text)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tag {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Category {
    pub id: String,
    pub name: String,
    pub kind: MovementKind,
    pub is_default: bool,
    pub deduction_concept: Option<DeductionConcept>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Movement {
    pub id: String,
    pub kind: MovementKind,
    pub amount: Cents,
    pub currency: Currency,
    pub source: MovementSource,
    pub provider: Option<String>,
    pub counterparty: Option<String>,
    pub note: Option<String>,
    pub category_id: Option<String>,
    pub tags: Vec<Tag>,
    pub occurred_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
    pub reviewed: bool,
    pub excluded: bool,
    pub excluded_reason: Option<ExclusionReason>,
    pub fx_rate: Option<FxRate>,
    pub fx_rate_date: Option<NaiveDate>,
    pub recurring_id: Option<String>,
    pub transfer_of: Option<String>,
    pub account_id: Option<String>,
    /// La cuenta propia a la que llegó, si fue un pase o el pago de una tarjeta.
    pub to_account_id: Option<String>,
    /// En cuántas cuotas se compró; `None` = una.
    pub installments: Option<u32>,
    /// Lo que es de otras categorías. El resto es de `category_id`.
    pub parts: Vec<Part>,
    /// La compra que devuelve, si es una devolución.
    pub refund_of: Option<String>,
    /// Cuánto de esta compra devolvieron.
    pub refunded: Cents,
}

/// Una parte de un movimiento repartido entre categorías.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Part {
    pub category_id: Option<String>,
    pub amount: Cents,
}

impl Movement {
    /// Monto en soles; `None` si es en dólares y no se conoce la tasa.
    pub fn amount_pen(&self) -> Option<Cents> {
        match self.currency {
            Currency::Pen => Some(self.amount),
            Currency::Usd => self.fx_rate.map(|r| self.amount.convert(r)),
        }
    }
    /// Lo que de verdad entró o salió: sin lo que devolvieron.
    pub fn net(&self) -> Cents {
        (self.amount - self.refunded).max(Cents::ZERO)
    }
    /// `net` en soles; `None` si es en dólares y no se conoce la tasa.
    pub fn net_pen(&self) -> Option<Cents> {
        match self.currency {
            Currency::Pen => Some(self.net()),
            Currency::Usd => self.fx_rate.map(|r| self.net().convert(r)),
        }
    }
    /// Cuánto es de cada categoría; suma `net`. Una devolución sale primero de la
    /// categoría principal y después de las partes, de la última a la primera.
    pub fn shares(&self) -> Vec<(Option<&str>, Cents)> {
        let parted: Cents = self.parts.iter().map(|p| p.amount).sum();
        let mut left = self.amount - self.net();
        let mut take = |amount: Cents| {
            let off = amount.min(left);
            left -= off;
            amount - off
        };
        let main = take(self.amount - parted);
        let mut parts: Vec<_> = self.parts.iter().rev().map(|p| (p.category_id.as_deref(), take(p.amount))).collect();
        parts.reverse();
        let mut out = vec![(self.category_id.as_deref(), main)];
        for (category, amount) in parts {
            match out.iter_mut().find(|(c, _)| *c == category) {
                Some((_, sum)) => *sum += amount,
                None => out.push((category, amount)),
            }
        }
        if out.len() > 1 {
            out.retain(|(_, a)| a.is_positive());
        }
        if out.is_empty() {
            out.push((self.category_id.as_deref(), Cents::ZERO));
        }
        out
    }
}
