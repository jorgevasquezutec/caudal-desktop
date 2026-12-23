//! Dinero en enteros: céntimos para montos, diezmilésimas para el tipo de cambio
//! y centésimas de punto para porcentajes. Nunca `f64`.

use serde::{de, Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::iter::Sum;
use std::ops::{Add, AddAssign, Neg, Sub, SubAssign};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, schemars::JsonSchema)]
#[schemars(inline)]
pub enum Currency {
    #[serde(rename = "PEN")]
    Pen,
    #[serde(rename = "USD")]
    Usd,
}

impl Currency {
    /// Soles siempre antes que dólares.
    pub const ALL: [Currency; 2] = [Currency::Pen, Currency::Usd];

    pub fn code(self) -> &'static str {
        match self {
            Self::Pen => "PEN",
            Self::Usd => "USD",
        }
    }
    pub fn symbol(self) -> &'static str {
        match self {
            Self::Pen => "S/",
            Self::Usd => "US$",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "PEN" => Some(Self::Pen),
            "USD" => Some(Self::Usd),
            _ => None,
        }
    }
}

/// División entera redondeando la mitad lejos de cero.
fn div_round(n: i128, d: i128) -> i64 {
    let half = d / 2;
    let q = if n >= 0 { (n + half) / d } else { (n - half) / d };
    q as i64
}

/// Las comas solo separan miles: "12,50" no son mil doscientos cincuenta.
fn thousands_ok(int: &str) -> bool {
    let mut groups = int.split(',');
    let first = groups.next().unwrap_or_default();
    let mut rest = groups.peekable();
    rest.peek().is_none() || ((1..=3).contains(&first.len()) && rest.all(|g| g.len() == 3))
}

/// Lee un decimal exacto con `scale` decimales. Acepta separador de miles con
/// coma ("1,234.56") y redondea los decimales de más.
fn parse_scaled(s: &str, scale: u32) -> Option<i64> {
    let s = s.trim();
    let (neg, s) = match s.strip_prefix('-') {
        Some(rest) => (true, rest.trim_start()),
        None => (false, s),
    };
    let (int, frac) = s.split_once('.').unwrap_or((s, ""));
    if !thousands_ok(int) {
        return None;
    }
    let int: String = int.chars().filter(|c| *c != ',').collect();
    if int.is_empty() && frac.is_empty() {
        return None;
    }
    if !int.bytes().all(|b| b.is_ascii_digit()) || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut n: i64 = if int.is_empty() { 0 } else { int.parse().ok()? };
    let digits = frac.as_bytes();
    for i in 0..scale as usize {
        let d = digits.get(i).map_or(0, |b| i64::from(b - b'0'));
        n = n.checked_mul(10)?.checked_add(d)?;
    }
    if digits.get(scale as usize).is_some_and(|b| *b >= b'5') {
        n = n.checked_add(1)?;
    }
    Some(if neg { -n } else { n })
}

fn format_scaled(n: i64, scale: u32) -> String {
    let base = 10_u64.pow(scale);
    let abs = n.unsigned_abs();
    format!(
        "{}{}.{:0width$}",
        if n < 0 { "-" } else { "" },
        abs / base,
        abs % base,
        width = scale as usize
    )
}

macro_rules! decimal_type {
    ($(#[$doc:meta])* $name:ident, $scale:expr) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
        pub struct $name(pub i64);

        impl $name {
            pub fn parse(s: &str) -> Option<Self> {
                parse_scaled(s, $scale).map(Self)
            }
            /// Sin ceros de más, para leer: "3.75", "8".
            pub fn short(self) -> String {
                self.to_string().trim_end_matches('0').trim_end_matches('.').to_owned()
            }
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&format_scaled(self.0, $scale))
            }
        }
        /// A los agentes se les pide un número; el texto también se entiende.
        impl schemars::JsonSchema for $name {
            fn inline_schema() -> bool {
                true
            }
            fn schema_name() -> std::borrow::Cow<'static, str> {
                stringify!($name).into()
            }
            fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
                schemars::json_schema!({"type": "number"})
            }
        }
        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.collect_str(self)
            }
        }
        impl<'de> Deserialize<'de> for $name {
            /// Acepta texto ("12.50") o número JSON (12.5).
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                let v = serde_json::Value::deserialize(d)?;
                let text = match &v {
                    serde_json::Value::String(s) => s.clone(),
                    serde_json::Value::Number(n) => n.to_string(),
                    _ => return Err(de::Error::custom("se esperaba un número decimal")),
                };
                Self::parse(&text).ok_or_else(|| de::Error::custom(format!("decimal inválido: {text}")))
            }
        }
    };
}

decimal_type!(
    /// Monto en céntimos.
    Cents, 2
);
decimal_type!(
    /// Tipo de cambio (soles por dólar) con cuatro decimales.
    FxRate, 4
);
decimal_type!(
    /// Porcentaje con dos decimales: `Percent(1000)` es 10 %.
    Percent, 2
);

impl Cents {
    pub const ZERO: Cents = Cents(0);

    pub fn abs(self) -> Self {
        Self(self.0.abs())
    }
    pub fn is_positive(self) -> bool {
        self.0 > 0
    }
    /// Convierte dólares a soles con el tipo de cambio guardado.
    pub fn convert(self, rate: FxRate) -> Self {
        Self(div_round(i128::from(self.0) * i128::from(rate.0), 10_000))
    }
    pub fn percent(self, p: Percent) -> Self {
        Self(div_round(i128::from(self.0) * i128::from(p.0), 10_000))
    }
    /// Proporción `self / total` entre 0 y 1, solo para dibujar barras.
    pub fn ratio(self, total: Cents) -> f64 {
        if total.0 == 0 {
            0.0
        } else {
            self.0 as f64 / total.0 as f64
        }
    }
}

impl Add for Cents {
    type Output = Self;
    fn add(self, o: Self) -> Self {
        Self(self.0 + o.0)
    }
}
impl Sub for Cents {
    type Output = Self;
    fn sub(self, o: Self) -> Self {
        Self(self.0 - o.0)
    }
}
impl Neg for Cents {
    type Output = Self;
    fn neg(self) -> Self {
        Self(-self.0)
    }
}
impl AddAssign for Cents {
    fn add_assign(&mut self, o: Self) {
        self.0 += o.0;
    }
}
impl SubAssign for Cents {
    fn sub_assign(&mut self, o: Self) {
        self.0 -= o.0;
    }
}
impl Sum for Cents {
    fn sum<I: Iterator<Item = Self>>(it: I) -> Self {
        it.fold(Self::ZERO, Add::add)
    }
}

/// "S/ 1,234.50", "US$ -12.00".
pub fn format_money(currency: Currency, value: Cents) -> String {
    let abs = value.0.unsigned_abs();
    let int = (abs / 100).to_string();
    let mut grouped = String::with_capacity(int.len() + int.len() / 3);
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(c);
    }
    format!(
        "{} {}{}.{:02}",
        currency.symbol(),
        if value.0 < 0 { "-" } else { "" },
        grouped,
        abs % 100
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_corta_sin_ceros_de_mas() {
        assert_eq!(FxRate(37_500).short(), "3.75");
        assert_eq!(Percent(800).short(), "8");
        assert_eq!(Percent(2950).short(), "29.5");
        assert_eq!(Cents(0).short(), "0");
    }

    #[test]
    fn lee_montos_sin_perder_centimos() {
        assert_eq!(Cents::parse("1,234.56"), Some(Cents(123_456)));
        assert_eq!(Cents::parse("0.1"), Some(Cents(10)));
        assert_eq!(Cents::parse("12"), Some(Cents(1_200)));
        assert_eq!(Cents::parse(".5"), Some(Cents(50)));
        assert_eq!(Cents::parse("-3.005"), Some(Cents(-301)));
        assert_eq!(Cents::parse("1,234,567"), Some(Cents(123_456_700)));
        for bad in ["", ".", "abc", "1.2.3", "1e5", "NaN", "--1", "12,50", "1,2345", "1,,234", ",123", "1.234,56"] {
            assert_eq!(Cents::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn suma_exacta_donde_f64_falla() {
        let total: Cents = std::iter::repeat_n(Cents::parse("0.10").unwrap(), 3).sum();
        assert_eq!(total.to_string(), "0.30");
    }

    #[test]
    fn formatea_con_miles() {
        assert_eq!(format_money(Currency::Pen, Cents(123_450)), "S/ 1,234.50");
        assert_eq!(format_money(Currency::Usd, Cents(-1_200)), "US$ -12.00");
        assert_eq!(format_money(Currency::Pen, Cents(100_000_000)), "S/ 1,000,000.00");
        assert_eq!(format_money(Currency::Pen, Cents(5)), "S/ 0.05");
    }

    #[test]
    fn convierte_y_aplica_porcentajes_redondeando() {
        assert_eq!(Cents(10_000).convert(FxRate::parse("3.7215").unwrap()), Cents(37_215));
        assert_eq!(Cents(333).percent(Percent(1_000)), Cents(33));
        assert_eq!(Cents(335).percent(Percent(1_000)), Cents(34));
    }

    #[test]
    fn json_acepta_texto_y_numero() {
        assert_eq!(serde_json::from_str::<Cents>("\"12.50\"").unwrap(), Cents(1_250));
        assert_eq!(serde_json::from_str::<Cents>("12.5").unwrap(), Cents(1_250));
        assert_eq!(serde_json::to_string(&Cents(1_250)).unwrap(), "\"12.50\"");
    }
}
