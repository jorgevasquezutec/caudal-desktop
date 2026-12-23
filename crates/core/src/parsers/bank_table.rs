//! La tabla de movimientos que da un banco por su web, en CSV o texto separado.
//!
//! Cada banco pone sus columnas a su manera: aquí se adivina cuál es cuál y la
//! persona lo corrige. Lo que no se pudo leer se dice, nunca se calla.

use super::spanish_dates::{month_by_abbrev, number};
use super::{re, StatementLine};
use crate::money::{Cents, Currency};
use crate::text::fold;
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

/// Hasta dónde puede estar la cabecera: antes van el titular, la cuenta, las fechas.
const HEADER_WITHIN: usize = 40;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    pub header: Vec<String>,
    pub rows: Vec<Vec<String>>,
    /// Lo que dice antes de la cabecera, que suele nombrar la moneda.
    above: String,
}

/// Qué hay en cada columna.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Columns {
    pub date: usize,
    pub description: usize,
    /// Un solo monto: con signo, o con otra columna que dice si entra o sale.
    pub amount: Option<usize>,
    pub kind: Option<usize>,
    /// O un monto en cada columna, según salga o entre.
    pub out: Option<usize>,
    pub into: Option<usize>,
    pub balance: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reading {
    /// De la más antigua a la más nueva.
    pub lines: Vec<StatementLine>,
    /// Lo que había antes y lo que quedó, si trae el saldo.
    pub balance: Option<(Cents, Cents)>,
    /// Filas con algo escrito que no se entendieron.
    pub skipped: Vec<String>,
}

/// UTF-8, UTF-16 (el "texto Unicode" de Excel) o el juego de Windows en español.
fn decode(bytes: &[u8]) -> String {
    let wide = |of: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = bytes[2..].as_chunks::<2>().0.iter().map(|b| of(*b)).collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xFF, 0xFE, ..] => wide(u16::from_le_bytes),
        [0xFE, 0xFF, ..] => wide(u16::from_be_bytes),
        _ => match std::str::from_utf8(bytes) {
            Ok(text) => text.trim_start_matches('\u{feff}').to_owned(),
            Err(_) => bytes.iter().map(|b| char::from(*b)).collect(),
        },
    }
}

/// Separa las celdas; entre comillas puede haber separadores y saltos de línea.
fn split(text: &str, separator: char) -> Vec<Vec<String>> {
    let (mut rows, mut row, mut cell) = (vec![], Vec::<String>::new(), String::new());
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                cell.push('"');
            }
            '"' if quoted => quoted = false,
            '"' if cell.trim().is_empty() => {
                quoted = true;
                cell.clear();
            }
            '\r' if !quoted => {}
            '\n' if !quoted => {
                row.push(std::mem::take(&mut cell).trim().to_owned());
                rows.push(std::mem::take(&mut row));
            }
            c if c == separator && !quoted => row.push(std::mem::take(&mut cell).trim().to_owned()),
            c => cell.push(c),
        }
    }
    if !cell.is_empty() || !row.is_empty() {
        row.push(cell.trim().to_owned());
        rows.push(row);
    }
    rows
}

/// "S/ 1,234.56", "1.234,56", "-12", "(12.00)" o "12.00-".
fn amount(text: &str) -> Option<Cents> {
    let c = re!(
        r"(?i)^(\()?\s*([+\-−])?\s*(?:S/\.?|US\$|USD|PEN|\$)?\s*([+\-−])?\s*([0-9][0-9.,]*)\s*([+\-−])?\s*(?:S/\.?|US\$|USD|PEN)?\s*\)?$"
    )
    .captures(text.trim())?;
    let negative = c.get(1).is_some() || [2, 3, 5].iter().any(|g| c.get(*g).is_some_and(|s| s.as_str() != "+"));
    let digits = &c[4];
    // El último separador es el decimal si deja una o dos cifras.
    let (whole, decimals) = match digits.rfind([',', '.']) {
        Some(at) if (1..=2).contains(&(digits.len() - at - 1)) => (&digits[..at], &digits[at + 1..]),
        _ => (digits, ""),
    };
    let mut groups = whole.split([',', '.']);
    let first = groups.next()?;
    if whole.contains([',', '.']) && (first.len() > 3 || groups.any(|g| g.len() != 3)) {
        return None;
    }
    let whole: String = whole.chars().filter(char::is_ascii_digit).collect();
    if whole.len() > 12 {
        return None;
    }
    let cents: i64 = format!("{whole}{decimals:0<2}").parse().ok()?;
    Some(Cents(if negative { -cents } else { cents }))
}

/// `month_first`: 01/31/2026, como lo escribe un programa en inglés.
fn date(text: &str, month_first: bool) -> Option<NaiveDate> {
    let text = text.trim();
    let full = |year: &str| year.parse::<i32>().ok().map(|y| if y < 100 { 2000 + y } else { y });
    if let Some(c) = re!(r"^([0-9]{4})[-/.]([0-9]{1,2})[-/.]([0-9]{1,2})(?:[T\s,].*)?$").captures(text) {
        return NaiveDate::from_ymd_opt(full(&c[1])?, number(&c, 2)?, number(&c, 3)?);
    }
    if let Some(c) = re!(r"^([0-9]{1,2})[-/.]([0-9]{1,2})[-/.]([0-9]{4}|[0-9]{2})(?:[\s,].*)?$").captures(text) {
        let (day, month) = if month_first { (2, 1) } else { (1, 2) };
        return NaiveDate::from_ymd_opt(full(&c[3])?, number(&c, month)?, number(&c, day)?);
    }
    let c = re!(r"^([0-9]{1,2})[-/\s]?(?:de\s+)?(\p{L}{3,})\.?[-/\s]?(?:de\s+)?([0-9]{4}|[0-9]{2})(?:[\s,].*)?$").captures(text)?;
    NaiveDate::from_ymd_opt(full(&c[3])?, month_by_abbrev(&c[2])?, number(&c, 1)?)
}

/// ¿El mes va primero? Solo si alguna fecha no se puede leer de otra forma.
fn month_first(cells: &[&str]) -> bool {
    let unread = |month_first: bool| cells.iter().filter(|c| !c.is_empty() && date(c, month_first).is_none()).count();
    unread(true) < unread(false)
}

fn has(title: &str, words: &[&str]) -> bool {
    words.iter().any(|w| title.contains(w))
}
const OUT: [&str; 7] = ["cargo", "debito", "debe", "egreso", "retiro", "gasto", "salida"];
const INTO: [&str; 6] = ["abono", "credito", "haber", "ingreso", "deposito", "entrada"];

impl Table {
    /// `None` = no parece una tabla con fechas y montos.
    pub fn read(bytes: &[u8]) -> Option<Self> {
        let text = decode(bytes);
        [';', '\t', ',', '|'].into_iter().filter_map(|s| Self::find(split(&text, s))).max_by_key(|t| t.rows.len() * t.header.len())
    }

    fn find(mut all: Vec<Vec<String>>) -> Option<Self> {
        let dated = |row: &Vec<String>| -> bool {
            row.iter().any(|c| date(c, false).or_else(|| date(c, true)).is_some()) && row.iter().any(|c| amount(c).is_some())
        };
        let first = all.iter().take(HEADER_WITHIN).position(|r| r.len() >= 3 && dated(r))?;
        let width = all[first].len();
        // La cabecera es la última fila con texto en casi todas las columnas.
        let filled = |r: &Vec<String>| r.iter().filter(|c| !c.is_empty()).count();
        let header = (0..first).rev().find(|i| filled(&all[*i]) >= 3 && all[*i].len().abs_diff(width) <= 1);
        let mut rows = all.split_off(first);
        rows.retain(|r| r.iter().any(|c| !c.is_empty()));
        let width = width.max(header.map_or(0, |i| all[i].len()));
        rows.iter_mut().for_each(|r| r.resize(width.max(r.len()), String::new()));
        let above = all[..header.unwrap_or(all.len())].iter().flatten().fold(String::new(), |t, c| t + c + " ");
        let mut header = header.map(|i| all.swap_remove(i)).unwrap_or_default();
        header.resize(width, String::new());
        for (i, title) in header.iter_mut().enumerate().filter(|(_, t)| t.is_empty()) {
            *title = format!("Columna {}", i + 1);
        }
        Some(Self { header, rows, above })
    }

    fn cells(&self, column: usize) -> Vec<&str> {
        self.rows.iter().map(|r| r.get(column).map_or("", String::as_str)).collect()
    }

    /// Casi todo lo escrito en la columna cumple; al pie puede haber un total.
    fn mostly(&self, column: usize, test: impl Fn(&str) -> bool) -> bool {
        let cells = self.cells(column);
        let written = cells.iter().filter(|c| !c.is_empty()).count();
        written > 0 && cells.iter().filter(|c| !c.is_empty() && test(c)).count() * 10 >= written * 7
    }

    /// Qué columna es cada cosa, por su título y por lo que contiene.
    pub fn guess(&self) -> Option<Columns> {
        let titles: Vec<String> = self.header.iter().map(|t| fold(t)).collect();
        let all = 0..titles.len();
        let is_date = |i: &usize| self.mostly(*i, |c| date(c, false).or_else(|| date(c, true)).is_some());
        let is_amount = |i: &usize| self.mostly(*i, |c| amount(c).is_some());
        let is_text = |i: &usize| self.mostly(*i, |c| c.chars().any(char::is_alphabetic)) && !is_date(i) && !is_amount(i);
        let date = all.clone().filter(is_date).max_by_key(|i| (has(&titles[*i], &["fecha", "date"]), std::cmp::Reverse(*i)))?;
        let numeric: Vec<usize> = all.clone().filter(|i| is_amount(i) && !is_date(i)).collect();
        let titled = |words: &[&str], not: &[&str]| numeric.iter().copied().find(|i| has(&titles[*i], words) && !has(&titles[*i], not));
        let balance = titled(&["saldo", "balance"], &[]);
        let (out, into) = match (titled(&OUT, &INTO), titled(&INTO, &OUT)) {
            (Some(out), Some(into)) => (Some(out), Some(into)),
            _ => (None, None),
        };
        let amount = if out.is_some() {
            None
        } else {
            let left = || numeric.iter().copied().filter(|i| Some(*i) != balance);
            let cents = |i: &usize| self.mostly(*i, |c| re!(r"[.,][0-9]{2}\D*$").is_match(c));
            Some(titled(&["monto", "importe", "amount"], &["saldo"]).or_else(|| left().find(cents)).or_else(|| left().next())?)
        };
        let kind = all.clone().filter(is_text).find(|i| amount.is_some() && self.kinds(*i).is_some());
        let texts: Vec<usize> = all.filter(|i| is_text(i) && Some(*i) != kind).collect();
        let named = ["descripcion", "concepto", "glosa", "detalle", "description", "comercio", "movimiento", "operacion", "referencia"];
        let length = |i: &usize| self.cells(*i).iter().map(|c| c.chars().count()).sum::<usize>();
        let description = named
            .iter()
            .find_map(|w| texts.iter().copied().find(|i| titles[*i].contains(w)))
            .or_else(|| texts.iter().copied().max_by_key(length))?;
        Some(Columns { date, description, amount, kind, out, into, balance })
    }

    /// Por fila, si sale (`true`) o entra. `None` = la columna no dice eso.
    fn kinds(&self, column: usize) -> Option<Vec<Option<bool>>> {
        let cells: Vec<String> = self.cells(column).iter().map(|c| fold(c)).collect();
        // "C" es cargo si va con "A" de abono, y crédito si va con "D" de débito.
        let with_a = cells.iter().any(|c| c == "a");
        let out = |c: &String| match c.as_str() {
            "d" | "-" => Some(true),
            "a" | "h" | "+" => Some(false),
            "c" => Some(with_a),
            c if c.chars().count() > 24 => None,
            c => match (has(c, &OUT) || c.starts_with("deb"), has(c, &INTO) || c.starts_with("cred")) {
                (true, false) => Some(true),
                (false, true) => Some(false),
                _ => None,
            },
        };
        let written = cells.iter().filter(|c| !c.is_empty()).count();
        let all: Vec<_> = cells.iter().map(out).collect();
        (written > 0 && all.iter().flatten().count() * 10 >= written * 9).then_some(all)
    }

    /// La moneda que nombra el archivo, si nombra una sola.
    pub fn currency(&self) -> Option<Currency> {
        let text = fold(&format!("{} {}", self.above, self.header.join(" ")));
        let sample = self.rows.iter().take(20).flatten().map(|c| fold(c)).collect::<Vec<_>>().join(" ");
        currency_named(&text).or_else(|| currency_named(&sample))
    }

    /// Lo que distingue a los archivos de un mismo banco, para recordar sus columnas.
    pub fn signature(&self) -> String {
        self.header.iter().map(|t| fold(t)).collect::<Vec<_>>().join("|")
    }

    pub fn lines(&self, columns: &Columns) -> Result<Reading, String> {
        let kinds = match columns.kind {
            Some(k) => Some(self.kinds(k).ok_or("La columna elegida para «Entra o sale» no lo dice: debería tener cargo o abono")?),
            None => None,
        };
        if columns.amount.is_none() && (columns.out.is_none() || columns.into.is_none()) {
            return Err("Elige la columna del monto, o una para lo que sale y otra para lo que entra".into());
        }
        let month_first = month_first(&self.cells(columns.date));
        let (mut lines, mut balances, mut skipped) = (vec![], vec![], vec![]);
        for (i, row) in self.rows.iter().enumerate() {
            let cell = |column: usize| row.get(column).map_or("", String::as_str);
            let value = match (columns.amount, columns.out, columns.into) {
                (Some(a), ..) => match &kinds {
                    None => amount(cell(a)),
                    Some(k) => amount(cell(a)).zip(k[i]).map(|(a, out)| if out { -a.abs() } else { a.abs() }),
                },
                (None, Some(out), Some(into)) => {
                    let side = |c: usize| if cell(c).trim_matches(['-', ' ']).is_empty() { Some(Cents::ZERO) } else { amount(cell(c)) };
                    let written = !(cell(out).is_empty() && cell(into).is_empty());
                    side(out).zip(side(into)).filter(|_| written).map(|(out, into)| into.abs() - out.abs())
                }
                _ => None,
            };
            let (Some(date), Some(amount)) = (date(cell(columns.date), month_first), value) else {
                skipped.push(row.iter().filter(|c| !c.is_empty()).cloned().collect::<Vec<_>>().join(" · "));
                continue;
            };
            let words = cell(columns.description).split_whitespace().collect::<Vec<_>>().join(" ");
            let description = if words.is_empty() { "Sin descripción".into() } else { words };
            lines.push(StatementLine { date, description, amount });
            balances.push(columns.balance.and_then(|b| self::amount(cell(b))));
        }
        if lines.is_empty() {
            return Err("Con esas columnas no se pudo leer ninguna operación".into());
        }
        // Los bancos suelen poner lo último primero.
        if lines[0].date > lines[lines.len() - 1].date {
            lines.reverse();
            balances.reverse();
        }
        let balance = match columns.balance {
            None => None,
            Some(_) => Some(chain(&mut lines, balances)?),
        };
        lines.sort_by_key(|l| l.date);
        lines.retain(|l| l.amount != Cents::ZERO);
        Ok(Reading { lines, balance, skipped })
    }
}

/// Cada saldo tiene que ser el anterior más el monto. Si no, hay un signo al revés
/// o falta una fila, y es mejor saberlo antes de agregar nada.
fn chain(lines: &mut [StatementLine], balances: Vec<Option<Cents>>) -> Result<(Cents, Cents), String> {
    const OFF: &str = "El saldo del archivo no cuadra con los montos: puede haber una columna equivocada o faltar una fila. \
                       Revisa las columnas, o elige «No usar» en Saldo";
    let mut balances = balances.into_iter().collect::<Option<Vec<_>>>().ok_or(OFF)?;
    let holds = |lines: &[StatementLine], b: &[Cents]| (1..lines.len()).all(|i| b[i - 1] + lines[i].amount == b[i]);
    if !holds(lines, &balances) {
        // Todo del mismo día: las fechas no dicen el orden, pero el saldo sí.
        lines.reverse();
        balances.reverse();
        if !holds(lines, &balances) {
            return Err(OFF.into());
        }
    }
    Ok((balances[0] - lines[0].amount, balances[balances.len() - 1]))
}

/// La moneda que nombra un texto ya sin tildes ni mayúsculas, si nombra una sola.
pub(super) fn currency_named(text: &str) -> Option<Currency> {
    let soles = re!(r"(?-u:\b)(soles|pen)(?-u:\b)|(?-u:\b)s/").is_match(text);
    let dollars = re!(r"(?-u:\b)(dolares|usd)(?-u:\b)|us\$").is_match(text);
    match (soles, dollars) {
        (true, false) => Some(Currency::Pen),
        (false, true) => Some(Currency::Usd),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> (Table, Columns, Result<Reading, String>) {
        let t = Table::read(text.as_bytes()).expect("es una tabla");
        let c = t.guess().expect("se entiende");
        let r = t.lines(&c);
        (t, c, r)
    }
    fn lines(r: &Reading) -> Vec<(String, &str, i64)> {
        r.lines.iter().map(|l| (l.date.to_string(), l.description.as_str(), l.amount.0)).collect()
    }
    fn line(date: &str, description: &'static str, amount: i64) -> (String, &'static str, i64) {
        (date.to_owned(), description, amount)
    }

    #[test]
    fn un_monto_con_signo_y_lo_ultimo_primero() {
        let (t, c, r) = read(
            "Cuenta;Ahorro Soles;;\nTitular;Ana Torres;;\n\nFecha;Descripción;Monto;Saldo\n\
             06/01/2026;\"BODEGA; NORTE\";-60.00;1,040.00\n05/01/2026;ABONO SUELDO;1,000.00;1,100.00\n",
        );
        assert_eq!((c.date, c.description, c.amount, c.balance), (0, 1, Some(2), Some(3)));
        assert_eq!((t.currency(), t.signature().as_str()), (Some(Currency::Pen), "fecha|descripcion|monto|saldo"));
        let r = r.unwrap();
        assert_eq!(lines(&r), [line("2026-01-05", "ABONO SUELDO", 100_000), line("2026-01-06", "BODEGA; NORTE", -6_000)]);
        assert_eq!((r.balance, r.skipped.len()), (Some((Cents(10_000), Cents(104_000))), 0));
    }

    #[test]
    fn cargos_y_abonos_en_columnas_y_un_total_al_pie() {
        let (_, c, r) = read(
            "Fecha operación,Fecha valor,N° operación,Concepto,Cargo,Abono\n\
             05 Ene 2026,06 Ene 2026,000123,TAXI,12.50,\n07 Ene 2026,07 Ene 2026,000124,PLIN ANA,,\"1,200.00\"\n,,,TOTAL,12.50,\"1,200.00\"\n",
        );
        assert_eq!((c.date, c.description, c.amount, c.out, c.into), (0, 3, None, Some(4), Some(5)));
        let r = r.unwrap();
        assert_eq!(lines(&r), [line("2026-01-05", "TAXI", -1_250), line("2026-01-07", "PLIN ANA", 120_000)]);
        assert_eq!(r.skipped, ["TOTAL · 12.50 · 1,200.00"], "lo que no se leyó se dice");
    }

    #[test]
    fn otra_columna_dice_si_entra_o_sale() {
        let (_, c, r) = read("Fecha\tTipo\tDetalle\tImporte\n2026-01-05\tC\tTAXI\t12,50\n2026-01-06\tA\tANA\t1.200,00\n");
        assert_eq!((c.kind, c.amount), (Some(1), Some(3)));
        assert_eq!(lines(&r.unwrap()), [line("2026-01-05", "TAXI", -1_250), line("2026-01-06", "ANA", 120_000)]);
        let (_, _, r) = read("Fecha,Tipo,Detalle,Importe\n01/31/2026,Débito,TAXI,5.00\n02/01/2026,Crédito,ANA,7.00\n");
        assert_eq!(lines(&r.unwrap()), [line("2026-01-31", "TAXI", -500), line("2026-02-01", "ANA", 700)]);
    }

    #[test]
    fn si_el_saldo_no_cuadra_no_se_lee_a_medias() {
        let (t, c, r) = read("Fecha,Detalle,Monto,Saldo\n05/01/2026,A,10.00,90.00\n06/01/2026,B,20.00,70.00\n");
        assert!(r.unwrap_err().contains("no cuadra"));
        let without = t.lines(&Columns { balance: None, ..c }).unwrap();
        assert_eq!((without.lines.len(), without.balance), (2, None));
    }

    #[test]
    fn todo_del_mismo_dia_se_ordena_por_el_saldo() {
        let (_, _, r) = read("Fecha,Detalle,Monto,Saldo\n05/01/2026,B,-20.00,70.00\n05/01/2026,A,-10.00,90.00\n");
        assert_eq!(r.unwrap().balance, Some((Cents(10_000), Cents(7_000))));
    }

    #[test]
    fn montos_y_fechas_de_cada_banco() {
        for (text, cents) in [
            ("S/ 1,234.56", 123_456), ("1.234,56", 123_456), ("-12", -1_200), ("(12.00)", -1_200), ("12.00-", -1_200),
            ("US$ -5.5", -550), ("+14.00", 1_400), ("1,234", 123_400), ("S/. 8.00", 800), ("0.05", 5),
        ] {
            assert_eq!(amount(text), Some(Cents(cents)), "{text}");
        }
        for text in ["", "abc", "12/01", "1,23,4.00", "99999999999999999", "191-0000", "12 34"] {
            assert_eq!(amount(text), None, "{text}");
        }
        for text in ["05/01/2026", "2026-01-05", "5-1-26", "05 Ene 2026", "05ENE26", "5 de enero de 2026", "05/01/2026 14:30", "2026-01-05T10:00:00Z"] {
            assert_eq!(date(text, false).map(|d| d.to_string()).as_deref(), Some("2026-01-05"), "{text}");
        }
        for text in ["31/02/2026", "100.00", "", "05/01"] {
            assert_eq!(date(text, false), None, "{text}");
        }
    }

    #[test]
    fn acepta_lo_que_guarda_excel_y_no_confunde_un_texto() {
        let latin: Vec<u8> = "Fecha;Descripción;Monto\n05/01/2026;PEÑA;-5.00\n".chars().map(|c| c as u8).collect();
        assert_eq!(Table::read(&latin).unwrap().rows[0][1], "PEÑA");
        let utf16: Vec<u8> = "\u{feff}Fecha\tDetalle\tMonto\n05/01/2026\tPEÑA\t-5.00\n".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(Table::read(&utf16).unwrap().rows[0][1], "PEÑA");
        for text in ["", "Recibimos tu pago de S/ 45.00 por el taller, el 05/01/2026, gracias.", "a,b,c\n1,2,3\n"] {
            assert_eq!(Table::read(text.as_bytes()), None, "{text}");
        }
    }
}
