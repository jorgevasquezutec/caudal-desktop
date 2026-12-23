//! Estados de cuenta de AHORROS en PDF, ya convertidos con `pdftotext -layout`.
//! No llegan por correo: el usuario los sube.
//!
//! Se devuelven todas las líneas con signo y se verifica el cuadre contra los
//! totales que imprime el banco. Si no cuadra, falla: un estado leído a medias es
//! peor que ninguno, porque lo que falta no se nota.

use super::bank_table::currency_named;
use super::email_text::cents;
use super::spanish_dates::{month_by_abbrev, number};
use super::{re, AccountBank, AccountStatement, StatementLine};
use crate::money::{Cents, Currency};
use crate::text::fold;
use chrono::{Datelike, NaiveDate};

/// Reconoce el banco y lee el estado. `None` = no es uno que conozcamos.
pub fn parse_account_statement(text: &str) -> Option<Result<AccountStatement, String>> {
    if re!("(?i)Estado de Cuenta de Ahorros").is_match(text)
        && re!(r"(?-u:\b)BCP(?-u:\b)").is_match(text)
        && text.contains("CARGOS / DEBE")
    {
        return Some(parse_bcp(text));
    }
    if re!(r"EMPEZASTE \S+ CON").is_match(text)
        && text.contains("SALDO CONTABLE AL")
        && re!("(?i)Interbank").is_match(text)
    {
        return Some(parse_interbank(text));
    }
    None
}

/// Lo que el banco imprime y las líneas leídas deben explicar.
struct Printed {
    debits: Cents,
    credits: Cents,
}

fn check_balance(s: AccountStatement, (opening, closing): (Cents, Cents), printed: Printed) -> Result<AccountStatement, String> {
    let bank = s.bank.name();
    let sum = |positive: bool| -> Cents {
        s.lines.iter().map(|l| l.amount).filter(|a| a.is_positive() == positive).sum()
    };
    let (credits, debits) = (sum(true), -sum(false));
    if credits != printed.credits || debits != printed.debits {
        return Err(format!(
            "No se pudieron leer todas las líneas del estado {bank}: los totales no coinciden con los del PDF"
        ));
    }
    if opening + credits - debits != closing {
        return Err(format!("El estado {bank} no cuadra: saldo inicial + abonos - cargos ≠ saldo final"));
    }
    Ok(AccountStatement { balance: Some((opening, closing)), ..s })
}

/// El monto con el que termina la línea.
fn trailing_amount(line: &str) -> Option<Cents> {
    cents(&re!(r"(-?[0-9,]+\.[0-9]{2})\s*$").captures(line)?[1])
}

// BCP: "Estado de Cuenta de Ahorros Cuenta Digital BCP" -------------------------

fn parse_bcp(text: &str) -> Result<AccountStatement, String> {
    const NO_HEADER: &str = "No se encontró la cuenta o el periodo del estado BCP";
    let account = re!("[0-9]{3}-[0-9]{8}-[0-9]-[0-9]{2}").find(text).ok_or(NO_HEADER)?;
    let period = re!(
        r"DEL\s+([0-9]{2})/([0-9]{2})/([0-9]{2})\s+AL\s+([0-9]{2})/([0-9]{2})/([0-9]{2})"
    )
    .captures(text)
    .ok_or(NO_HEADER)?;
    let day_of = |group: usize| {
        NaiveDate::from_ymd_opt(
            2000 + period[group + 2].parse::<i32>().ok()?,
            number(&period, group + 1)?,
            number(&period, group)?,
        )
    };
    let start = day_of(1).ok_or(NO_HEADER)?;
    let end = day_of(4).ok_or(NO_HEADER)?;
    // La moneda va junto a la cuenta; si no, la dice su penúltimo grupo: 0 soles, 1 dólares.
    let beside = text.lines().find(|l| l.contains(account.as_str())).unwrap_or_default();
    let currency = currency_named(&fold(beside))
        .or_else(|| currency_named(&fold(text.split("CARGOS / DEBE").next().unwrap_or_default())))
        .or(match account.as_str().as_bytes()[13] {
            b'0' => Some(Currency::Pen),
            b'1' => Some(Currency::Usd),
            _ => None,
        })
        .ok_or("No se encontró si la cuenta BCP es en soles o en dólares")?;

    let mut lines = Vec::new();
    let (mut opening, mut closing, mut totals) = (None, None, None);
    // Cargos y abonos se distinguen solo por la columna. El umbral es el punto medio
    // entre los finales de las dos cabeceras; se guarda la suma para no partir en dos.
    let mut threshold: Option<usize> = None;
    let rows: Vec<&str> = text.lines().collect();
    for (i, row) in rows.iter().enumerate() {
        let end_of = |title: &str| row.find(title).map(|at| row[..at].chars().count() + title.len());
        if let (Some(debit), Some(credit)) = (end_of("CARGOS / DEBE"), end_of("ABONOS / HABER")) {
            threshold = Some(debit + credit);
        } else if row.contains("SALDO ANTERIOR") {
            opening = trailing_amount(row).or(opening);
        } else if row.contains("TOTAL MOVIMIENTO") {
            let mut amounts = re!(r"[0-9,]+\.[0-9]{2}").find_iter(row).map(|m| cents(m.as_str()));
            if let (Some(Some(debits)), Some(Some(credits))) = (amounts.next(), amounts.next()) {
                totals = Some((debits, credits));
            }
        } else if row.trim() == "SALDO" {
            closing = rows.iter().skip(i + 1).take(2).find_map(|r| trailing_amount(r)).or(closing);
        } else if let Some(threshold) = threshold {
            // "  03ENE 03ENE Pago YAPE a 123456          ...          10.00"
            let row_pattern =
                re!(r"^\s*([0-9]{2})([A-Z]{3})\s+[0-9]{2}[A-Z]{3}\s+(.+?)\s{2,}.*?([0-9,]+\.[0-9]{2})\s*$");
            let Some(c) = row_pattern.captures(row) else { continue };
            let Some(month) = month_by_abbrev(&c[2]) else { continue };
            // Un periodo cruza a lo más un cambio de año (diciembre -> enero).
            let year = if month == start.month() { start.year() } else { end.year() };
            let date = number(&c, 1).and_then(|day| NaiveDate::from_ymd_opt(year, month, day));
            let (Some(date), Some(amount)) = (date, cents(&c[4])) else {
                return Err("No se pudo leer la fecha o el monto de una línea del estado BCP".into());
            };
            let is_credit = 2 * row.trim_end().chars().count() > threshold;
            lines.push(StatementLine {
                date,
                description: c[3].trim().to_owned(),
                amount: if is_credit { amount } else { -amount },
            });
        }
    }

    let (Some(opening), Some(closing), Some((debits, credits))) = (opening, closing, totals) else {
        return Err("No se encontró el saldo anterior, el saldo final o los totales del estado BCP".into());
    };
    let statement = AccountStatement {
        bank: AccountBank::Bcp,
        account: account.as_str().to_owned(),
        currency,
        period_start: start,
        period_end: end,
        balance: None,
        lines,
        table: false,
        account_id: None,
    };
    check_balance(statement, (opening, closing), Printed { debits, credits })
}

// Interbank: "ESTADO DE CUENTA ... AHORRO SUELDO SOLES" -------------------------

fn parse_interbank(text: &str) -> Result<AccountStatement, String> {
    const NO_BALANCE: &str = "No se encontró el saldo inicial o el final del estado Interbank";
    // Después del primer "SALDO CONTABLE AL" el PDF trae una guía con un estado de
    // EJEMPLO, de otra persona y con otras cifras: de ahí no se lee nada.
    let (body, footer) = text.split_once("SALDO CONTABLE AL").ok_or(NO_BALANCE)?;
    let footer = footer.lines().next().unwrap_or_default();

    let account = re!(r"(?-u:\b)[0-9]{3}-[0-9]{10}(?-u:\b)")
        .find(body)
        .ok_or("No se encontró el número de cuenta del estado Interbank")?;
    let head = body.split("EMPEZASTE").next().unwrap_or_default();
    let currency =
        currency_named(&fold(head)).ok_or("No se encontró si la cuenta Interbank es en soles o en dólares")?;
    let opening = re!(r"EMPEZASTE \S+ CON\s+(?:S/|US\$)?\s*(-?[0-9,]+\.[0-9]{2})").captures(body).ok_or(NO_BALANCE)?;
    // "SALDO CONTABLE AL 30/01   +14.00   -110.00   4.00"
    let totals = re!(
        r"^\s+([0-9]{2})/([0-9]{2})\s+\+([0-9,]+\.[0-9]{2})\s+-([0-9,]+\.[0-9]{2})\s+(-?[0-9,]+\.[0-9]{2})"
    )
    .captures(footer)
    .ok_or(NO_BALANCE)?;
    let printed = Printed {
        debits: cents(&totals[4]).ok_or(NO_BALANCE)?,
        credits: cents(&totals[3]).ok_or(NO_BALANCE)?,
    };

    // "05/01/2026   Iglesia Adv              -50.00        64.00"
    let row_pattern = re!(
        r"^\s*([0-9]{2})/([0-9]{2})/([0-9]{4})\s+(.+?)\s+([+-])([0-9,]+\.[0-9]{2})\s+-?[0-9,]+\.[0-9]{2}\s*$"
    );
    let mut lines = Vec::new();
    for c in body.lines().filter_map(|row| row_pattern.captures(row)) {
        let date = NaiveDate::from_ymd_opt(
            c[3].parse().unwrap_or_default(),
            number(&c, 2).unwrap_or_default(),
            number(&c, 1).unwrap_or_default(),
        );
        let (Some(date), Some(amount)) = (date, cents(&c[6])) else {
            return Err("No se pudo leer la fecha o el monto de una línea del estado Interbank".into());
        };
        lines.push(StatementLine {
            date,
            description: c[4].trim().to_owned(),
            amount: if &c[5] == "-" { -amount } else { amount },
        });
    }

    let first = lines.iter().map(|l| l.date).min();
    let period_end = interbank_period_end(body, lines.iter().map(|l| l.date).max(), number(&totals, 1), number(&totals, 2))
        .ok_or("No se encontró hasta qué fecha llega el estado Interbank")?;
    let statement = AccountStatement {
        bank: AccountBank::Interbank,
        account: account.as_str().to_owned(),
        currency,
        period_start: first.unwrap_or(period_end),
        period_end,
        balance: None,
        lines,
        table: false,
        account_id: None,
    };
    let balance = (cents(&opening[1]).ok_or(NO_BALANCE)?, cents(&totals[5]).ok_or(NO_BALANCE)?);
    check_balance(statement, balance, printed)
}

/// El pie solo dice día y mes. El año sale de la última línea o, en un mes sin
/// movimientos, del encabezado ("... AL 30 DE ENERO DEL 2026"), que a veces lo omite.
fn interbank_period_end(
    body: &str,
    last: Option<NaiveDate>,
    day: Option<u32>,
    month: Option<u32>,
) -> Option<NaiveDate> {
    let in_year = |year: i32| NaiveDate::from_ymd_opt(year, month?, day?);
    match last {
        // La última línea puede ser de diciembre y el periodo cerrar en enero.
        Some(last) => in_year(last.year()).filter(|end| *end >= last).or_else(|| in_year(last.year() + 1)),
        None => in_year(re!(r"DEL ([0-9]{4})(?-u:\b)").captures_iter(body).last()?[1].parse().ok()?),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Texto como lo deja `pdftotext -layout`, con datos inventados. En el BCP los
    // cargos terminan bajo "CARGOS / DEBE" (~col 150) y los abonos bajo "ABONOS / HABER" (~col 207).
    const HEADER: &str = "FECHA PROC.        FECHA VALOR                               DESCRIPCION                                                       CARGOS / DEBE                                             ABONOS / HABER";

    fn bcp_row(date: &str, description: &str, amount: &str, credit: bool) -> String {
        let end = if credit { 207 } else { 151 };
        let left = format!("  {date} {date} {description}");
        format!("{left:<width$}{amount}", width = end - amount.len())
    }

    fn bcp_text(period: &str, rows: &[String], [opening, debits, credits, closing]: [&str; 4]) -> String {
        [
            "Estado de Cuenta de Ahorros Cuenta Digital BCP".to_owned(),
            "TORRES CONDOR ANA                     193-12345678-0-11                    SOLES".to_owned(),
            period.to_owned(),
            HEADER.to_owned(),
            format!("{:<200}{opening}", "              SALDO ANTERIOR"),
            rows.join("\n"),
            String::new(),
            format!("{:<140}{debits:>10}{:47}{credits}", "                                      TOTAL MOVIMIENTO", ""),
            String::new(),
            "                                      SALDO".to_owned(),
            format!("{:200}{closing}", ""),
        ]
        .join("\n")
    }

    fn bcp() -> String {
        bcp_text(
            "  DEL            01/01/26                     AL          31/01/26",
            &[
                bcp_row("01ENE", "Pago YAPE de 12345", "10.00", true),
                bcp_row("03ENE", "Pago YAPE a 123456", "25.50", false),
                bcp_row("04ENE", "ABON PLIN-ANA ÑA", "100.00", true),
                bcp_row("30ENE", "MANT. CUENTA ENE26", "0.00", false),
            ],
            ["20.00", "25.50", "110.00", "104.50"],
        )
    }

    const INTERBANK: &str = "\
                                                    ESTADO DE CUENTA
                                                 AHORRO SUELDO SOLES
                                                          100-1234567890
                   DEL 31 DE DICIEMBRE DEL 2025 AL 30 DE ENERO DEL 2026
Torres Condor Ana
Fecha                      Concepto      Ingresos    Gastos      Saldo Contable
EMPEZASTE ENERO CON                                                 100.00
05/01/2026   TRANSF WEB/APP               +14.00                      114.00
05/01/2026   Iglesia Adv                             -50.00          64.00
06/01/2026   IO*ANA TORRES                           -60.00           4.00
SALDO CONTABLE AL 30/01              +14.00    -110.00       4.00
› Conoce todos tus beneficios a través de Cuenta Sueldo Interbank APP.
03/10/2021        Planilla                               +2,650.20                  6,890.79
SALDO CONTABLE AL 29/10                                 +2,670.20    -472.70        6,890.79";

    fn read(text: &str) -> Result<AccountStatement, String> {
        parse_account_statement(text).expect("formato conocido")
    }
    fn lines(s: &AccountStatement) -> Vec<(String, &str, i64)> {
        s.lines.iter().map(|l| (l.date.to_string(), l.description.as_str(), l.amount.0)).collect()
    }
    fn line(date: &str, description: &'static str, amount: i64) -> (String, &'static str, i64) {
        (date.to_owned(), description, amount)
    }

    #[test]
    fn bcp_lee_cuenta_periodo_y_lineas_con_signo() {
        let s = read(&bcp()).unwrap();
        assert_eq!((s.bank.clone(), s.account.as_str()), (AccountBank::Bcp, "193-12345678-0-11"));
        assert_eq!((s.period_start.to_string(), s.period_end.to_string()), ("2026-01-01".into(), "2026-01-31".into()));
        assert_eq!(s.period().to_string(), "2026-01");
        assert_eq!(
            lines(&s),
            [
                line("2026-01-01", "Pago YAPE de 12345", 1_000),
                line("2026-01-03", "Pago YAPE a 123456", -2_550),
                line("2026-01-04", "ABON PLIN-ANA ÑA", 10_000),
                line("2026-01-30", "MANT. CUENTA ENE26", 0),
            ]
        );
    }

    #[test]
    fn bcp_un_periodo_que_cruza_el_anio() {
        let text = bcp_text(
            "  DEL            15/12/25                     AL          14/01/26",
            &[bcp_row("20DIC", "COMPRA", "5.00", false), bcp_row("10ENE", "ABONO", "5.00", true)],
            ["20.00", "5.00", "5.00", "20.00"],
        );
        let s = read(&text).unwrap();
        assert_eq!(lines(&s), [line("2025-12-20", "COMPRA", -500), line("2026-01-10", "ABONO", 500)]);
    }

    #[test]
    fn bcp_falla_si_falta_una_linea_o_no_cuadra() {
        let sin_linea: String = bcp().lines().filter(|l| !l.contains("a 123456")).collect::<Vec<_>>().join("\n");
        assert!(read(&sin_linea).unwrap_err().contains("no coinciden"));
        assert!(read(&bcp().replace("104.50", "999.50")).unwrap_err().contains("no cuadra"));
    }

    #[test]
    fn bcp_dice_que_falta() {
        assert!(read(&bcp().replace("193-12345678-0-11", "")).unwrap_err().contains("cuenta"));
        assert!(read(&bcp().replace("01/01/26", "45/01/26")).unwrap_err().contains("periodo"));
        assert!(read(&bcp().replace("SALDO ANTERIOR", "")).unwrap_err().contains("saldo anterior"));
        assert!(read(&bcp().replace("03ENE", "39ENE")).unwrap_err().contains("fecha"));
    }

    #[test]
    fn las_cuentas_en_dolares_tambien() {
        let currency = |text: &str| read(text).unwrap().currency;
        assert_eq!((currency(&bcp()), currency(INTERBANK)), (Currency::Pen, Currency::Pen));
        for name in ["DOLARES", "DÓLARES", "US$"] {
            assert_eq!(currency(&bcp().replace("SOLES", name)), Currency::Usd, "{name}");
            assert_eq!(currency(&INTERBANK.replace("SOLES", name)), Currency::Usd, "{name}");
        }
        // Sin nombre, la cuenta BCP lo dice; si no hay cómo saberlo, no se supone.
        assert_eq!(currency(&bcp().replace("SOLES", "")), Currency::Pen);
        assert_eq!(currency(&bcp().replace("SOLES", "").replace("-0-11", "-1-11")), Currency::Usd);
        assert!(read(&INTERBANK.replace("SOLES", "")).unwrap_err().contains("en dólares"));
    }

    #[test]
    fn interbank_lee_hasta_antes_de_la_guia_de_ejemplo() {
        let s = read(INTERBANK).unwrap();
        assert_eq!((s.bank.clone(), s.account.as_str()), (AccountBank::Interbank, "100-1234567890"));
        assert_eq!((s.period_start.to_string(), s.period_end.to_string()), ("2026-01-05".into(), "2026-01-30".into()));
        assert_eq!(
            lines(&s),
            [
                line("2026-01-05", "TRANSF WEB/APP", 1_400),
                line("2026-01-05", "Iglesia Adv", -5_000),
                line("2026-01-06", "IO*ANA TORRES", -6_000),
            ]
        );
    }

    #[test]
    fn interbank_si_la_ultima_linea_es_de_diciembre_el_periodo_cierra_el_anio_siguiente() {
        let text = INTERBANK.replace("05/01/2026", "31/12/2025").replace("06/01/2026", "31/12/2025");
        let s = read(&text).unwrap();
        assert_eq!((s.period_start.to_string(), s.period_end.to_string()), ("2025-12-31".into(), "2026-01-30".into()));
    }

    #[test]
    fn interbank_un_mes_sin_movimientos_toma_el_anio_del_encabezado() {
        let text: String = INTERBANK
            .lines()
            .filter(|l| !l.contains("/01/2026"))
            .collect::<Vec<_>>()
            .join("\n")
            .replace("+14.00    -110.00       4.00", "+0.00    -0.00       100.00");
        let s = read(&text).unwrap();
        assert!(s.lines.is_empty());
        assert_eq!((s.period_start.to_string(), s.period_end.to_string()), ("2026-01-30".into(), "2026-01-30".into()));
    }

    #[test]
    fn interbank_falla_si_el_saldo_no_cuadra() {
        let text = INTERBANK.replace("-110.00       4.00", "-110.00       9.00");
        assert!(read(&text).unwrap_err().contains("no cuadra"));
    }

    #[test]
    fn un_pdf_desconocido_no_es_un_estado() {
        assert!(parse_account_statement("Factura electrónica\nTotal 100.00").is_none());
        assert!(parse_account_statement("").is_none());
    }

    #[test]
    fn cifras_desmesuradas_no_desbordan() {
        let text = INTERBANK.replace("+14.00                      114.00", "+99999999999999999.00     114.00");
        assert!(read(&text).is_err());
    }
}
