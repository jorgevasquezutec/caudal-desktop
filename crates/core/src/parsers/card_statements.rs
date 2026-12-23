//! Estados de cuenta de tarjeta de crédito en PDF (iO y Scotiabank), leídos del
//! texto de `pdftotext -layout`. Solo producen gastos: los pagos y abonos ya
//! entraron cuando se hizo la transferencia, y contarlos otra vez duplicaría.

use super::email_text::cents;
use super::spanish_dates::{month_by_abbrev, number};
use super::{first_pdf, is_from, re, CardContent, ParsedMovement, ParserDeps, RawEmail};
use crate::dates::lima_instant;
use crate::models::MovementKind;
use crate::money::{format_money, Cents, Currency};
use chrono::NaiveDate;

pub(super) struct CardStatement {
    pub name: &'static str,
    pub domain: &'static str,
    /// Con qué nombre se guarda la clave del PDF.
    secret: &'static str,
    issuer: &'static str,
    recognizes: fn(&str) -> bool,
    parse: fn(&str) -> Result<CardContent, String>,
}

pub(super) static CARD_STATEMENTS: [CardStatement; 2] = [
    CardStatement {
        name: "io-estado-cuenta",
        domain: "io.pe",
        secret: "io",
        issuer: "Tarjeta iO",
        recognizes: |text| text.lines().any(|l| l.trim().to_lowercase() == IO_PURCHASES),
        parse: parse_io,
    },
    CardStatement {
        name: "scotiabank-estado-cuenta",
        domain: "scotiabank.com.pe",
        secret: "scotiabank",
        issuer: "Scotiabank",
        recognizes: |text| {
            scotiabank_columns(text).is_some() && text.lines().any(|l| scotiabank_section(l).is_some())
        },
        parse: parse_scotiabank,
    },
];

impl CardStatement {
    pub fn matches(&self, email: &RawEmail) -> bool {
        is_from(email, self.domain)
            && re!("(?i)estado de cuenta").is_match(&email.subject)
            && first_pdf(email).is_some()
    }

    pub fn read(&self, email: &RawEmail, deps: &dyn ParserDeps) -> Result<CardContent, String> {
        let pdf = first_pdf(email).ok_or("El correo no trae el PDF adjunto")?;
        let secret = deps
            .statement_secret(self.secret)
            .ok_or_else(|| format!("No hay un DNI configurado para {}", self.issuer))?;
        self.parse(&deps.pdf_layout(&pdf.data, Some(&secret))?)
    }

    fn parse(&self, text: &str) -> Result<CardContent, String> {
        let card = (self.parse)(text)?;
        if card.movements.is_empty() {
            let nothing = || format!("No se encontraron consumos en el estado de cuenta de {}", self.issuer);
            return Err(card.notice.unwrap_or_else(nothing));
        }
        Ok(card)
    }
}

/// Estado de tarjeta subido como archivo. `None` = formato no reconocido.
pub fn parse_card_statement(text: &str) -> Option<Result<CardContent, String>> {
    CARD_STATEMENTS.iter().find(|s| (s.recognizes)(text)).map(|s| s.parse(text))
}

/// Dónde empiezan las columnas de soles y de dólares, contando caracteres: los
/// bytes no sirven porque una tilde ocupa dos.
#[derive(Clone, Copy)]
struct Columns {
    soles: usize,
    dolares: usize,
}

fn column(line: &str, byte: usize) -> usize {
    line[..byte].chars().count()
}

impl Columns {
    /// Cada fila tiene un solo monto; su moneda es la columna que le queda más cerca.
    fn currency_at(self, col: usize) -> Currency {
        if col.abs_diff(self.dolares) < col.abs_diff(self.soles) {
            Currency::Usd
        } else {
            Currency::Pen
        }
    }
}

/// Un consumo sin hora: medianoche de Lima del día impreso. `None` si es de cero.
fn purchase(
    date: Option<NaiveDate>,
    amount: &str,
    currency: Currency,
    description: &str,
    provider: &str,
) -> Result<Option<ParsedMovement>, String> {
    let bad = || format!("No se pudo leer la fecha o el monto de una fila del estado de cuenta de {provider}");
    let occurred_at = date.and_then(|d| lima_instant(d, 0, 0)).ok_or_else(bad)?;
    let amount = cents(amount).ok_or_else(bad)?;
    Ok(amount.is_positive().then(|| ParsedMovement {
        kind: MovementKind::Expense,
        amount,
        currency,
        counterparty: Some(description.trim().to_owned()),
        occurred_at,
        provider: provider.to_owned(),
    }))
}

// iO --------------------------------------------------------------------------

const IO_PURCHASES: &str = "consumos directos (sin cuotas)";
/// Llegó vacía en la única muestra real que se ha visto, así que su formato no está
/// verificado: si trae algo, se avisa en vez de callarlo o de adivinar.
const IO_INSTALLMENTS: &str = "consumos en cuotas";
const IO_PAYMENTS: &str = "abonos";

#[derive(Clone, Copy, PartialEq)]
enum IoSection {
    Purchases,
    Installments,
    Other,
}

/// Lo que dice el subtotal frente a lo que se leyó; `None` si cuadra.
fn mismatch(line: &str, columns: Columns, read: &[ParsedMovement]) -> Option<String> {
    re!(r"[0-9,]+\.[0-9]{2}").find_iter(line).find_map(|m| {
        let said = cents(m.as_str())?;
        let currency = columns.currency_at(column(line, m.start()));
        let sum: Cents = read.iter().filter(|r| r.currency == currency).map(|r| r.amount).sum();
        (said != sum).then(|| {
            let (said, sum) = (format_money(currency, said), format_money(currency, sum));
            format!("El estado dice {said} en consumos y Caudal leyó {sum}: compáralo con el PDF.")
        })
    })
}

fn parse_io(text: &str) -> Result<CardContent, String> {
    let cycle = re!(r"([0-9]{2})/([0-9]{2})/([0-9]{4})\s+al\s+([0-9]{2})/([0-9]{2})/([0-9]{4})")
        .captures(text)
        .ok_or("No se pudo leer el ciclo de facturación del estado de cuenta")?;

    let mut section = IoSection::Other;
    let mut columns: Option<Columns> = None;
    let mut movements = Vec::new();
    let (mut installments, mut wrong_sum) = (0, None);
    for raw in text.lines() {
        // pdftotext marca cada página nueva con un salto de página pegado a la primera línea.
        let line = raw.trim_start_matches('\u{c}');
        let title = line.trim().to_lowercase();
        let opens = match title.as_str() {
            IO_PURCHASES => Some(IoSection::Purchases),
            IO_INSTALLMENTS => Some(IoSection::Installments),
            IO_PAYMENTS => Some(IoSection::Other),
            _ => None,
        };
        if let Some(opened) = opens {
            section = opened;
            continue;
        }
        if let (Some(soles), Some(dolares), true) =
            (line.find("SOLES"), line.find("DÓLARES"), line.contains("FECHA") && line.contains("DESCRIPCIÓN"))
        {
            columns = Some(Columns { soles: column(line, soles), dolares: column(line, dolares) });
            continue;
        }
        if section == IoSection::Installments {
            installments += usize::from(re!(r"^[0-9]{2}-[A-ZÉ]{3}\s").is_match(line));
        }
        if section != IoSection::Purchases {
            continue;
        }
        if let (true, Some(columns)) = (title.starts_with("subtotal"), columns) {
            wrong_sum = mismatch(line, columns, &movements);
            continue;
        }
        let Some(row) = re!(r"^([0-9]{2})-([A-ZÉ]{3})\s+(.+?)\s+([0-9,]+\.[0-9]{2})\s*$").captures(line) else {
            continue;
        };
        let Some(month) = month_by_abbrev(&row[2]) else { continue };
        let columns =
            columns.ok_or("No se pudo leer en qué moneda está cada consumo del estado de cuenta de Tarjeta iO")?;
        // Un ciclo dura a lo más un mes: el mes de la fila es el del inicio o el del fin.
        let year_group = if number(&cycle, 2) == Some(month) { 3 } else { 6 };
        let date = NaiveDate::from_ymd_opt(
            cycle[year_group].parse().unwrap_or_default(),
            month,
            number(&row, 1).unwrap_or_default(),
        );
        let currency = columns.currency_at(column(line, row.get(4).map_or(0, |m| m.start())));
        movements.extend(purchase(date, &row[4], currency, &row[3], "iO")?);
    }
    let unread = match installments {
        0 => None,
        1 => Some("Trae 1 consumo en cuotas que Caudal todavía no sabe leer: regístralo a mano.".to_owned()),
        n => Some(format!("Trae {n} consumos en cuotas que Caudal todavía no sabe leer: regístralos a mano.")),
    };
    let notices: Vec<String> = unread.into_iter().chain(wrong_sum).collect();
    Ok(CardContent { movements, notice: (!notices.is_empty()).then(|| notices.join(" ")) })
}

// Scotiabank ------------------------------------------------------------------

/// `Some(true)` abre una sección de cargos; `Some(false)`, una que no se cuenta.
/// Los intereses, comisiones y seguros sí son gastos y no llegan por otro lado.
fn scotiabank_section(line: &str) -> Option<bool> {
    let title = line.trim().to_uppercase();
    if re!(r"^CONSUMO DE|^INTERESES[\s,]+COMISIONES").is_match(&title) {
        Some(true)
    } else if re!("^PAGOS Y AJUSTES|^DEUDA TOTAL").is_match(&title) {
        Some(false)
    } else {
        None
    }
}

/// La cabecera es una línea con solo esas dos palabras, distinta de la de "TNA Moratoria soles: ...".
fn scotiabank_columns(text: &str) -> Option<Columns> {
    text.lines().find_map(|line| {
        let c = re!(r"(?i)^\s*(soles)\s+(d[oó]lares)\s*$").captures(line)?;
        Some(Columns { soles: column(line, c.get(1)?.start()), dolares: column(line, c.get(2)?.start()) })
    })
}

fn parse_scotiabank(text: &str) -> Result<CardContent, String> {
    let columns = scotiabank_columns(text);
    // Fecha de compra, fecha de proceso, descripción, monto y un "-" final si es a favor.
    let row_pattern = re!(
        r"^\s*([0-9]{2})/([0-9]{2})/([0-9]{2})\s+[0-9]{2}/[0-9]{2}/[0-9]{2}\s+(.+?)\s+([0-9,]+\.[0-9]{2})(-?)\s*$"
    );
    let mut in_charges = false;
    let mut movements = Vec::new();
    for line in text.lines() {
        let Some(row) = row_pattern.captures(line) else {
            in_charges = scotiabank_section(line).unwrap_or(in_charges);
            continue;
        };
        if !in_charges || !row[6].is_empty() {
            continue;
        }
        let currency = match columns {
            Some(c) => c.currency_at(column(line, row.get(5).map_or(0, |m| m.start()))),
            None => Currency::Pen,
        };
        let date = NaiveDate::from_ymd_opt(
            2000 + row[3].parse::<i32>().unwrap_or_default(),
            number(&row, 2).unwrap_or_default(),
            number(&row, 1).unwrap_or_default(),
        );
        movements.extend(purchase(date, &row[5], currency, &row[4], "Scotiabank")?);
    }
    Ok(CardContent { movements, notice: None })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dates::to_iso;

    // Armados a mano con la disposición real de `pdftotext -layout`; todo es inventado.
    const IO: &str = include_str!("../../tests/fixtures/io-estado-cuenta.txt");
    const SCOTIABANK: &str = include_str!("../../tests/fixtures/scotiabank-estado-cuenta.txt");

    fn rows(text: &str) -> Vec<(String, String, String, String)> {
        parse_card_statement(text)
            .expect("formato conocido")
            .expect("se puede leer")
            .movements
            .into_iter()
            .map(|m| {
                assert_eq!(m.kind, MovementKind::Expense);
                let who = m.counterparty.unwrap_or_default();
                (to_iso(m.occurred_at)[..13].to_owned(), who, m.currency.code().to_owned(), m.amount.to_string())
            })
            .collect()
    }
    fn row(date: &str, who: &str, currency: &str, amount: &str) -> (String, String, String, String) {
        (format!("{date}T05"), who.into(), currency.into(), amount.into())
    }

    #[test]
    fn io_lee_solo_los_consumos_directos_con_su_moneda() {
        assert_eq!(
            rows(IO),
            [row("2026-05-27", "TIENDA DE PRUEBA", "PEN", "50.00"), row("2026-06-05", "OTRA TIENDA", "USD", "20.00")]
        );
    }

    #[test]
    fn io_avisa_de_las_cuotas_que_no_sabe_leer_y_de_un_subtotal_que_no_cuadra() {
        let notice = |text: &str| parse_card_statement(text).unwrap().unwrap().notice;
        assert_eq!(notice(IO), None);
        let head = "#CUOTAS   SOLES   DÓLARES\n";
        let row = "\n10-JUN     TELEVISOR DE PRUEBA         3/12      150.00\n";
        let with = notice(&IO.replace(head, &format!("{head}{row}"))).unwrap();
        assert!(with.contains("1 consumo en cuotas"), "{with}");
        let lost = notice(&IO.replace("27-MAY", "")).unwrap();
        assert!(lost.contains("dice S/ 50.00 en consumos y Caudal leyó S/ 0.00"), "{lost}");
        // Solo cuotas: no hay nada que registrar, y se dice por qué.
        let only = IO.replace("27-MAY", "").replace("05-JUN", "").replace(head, &format!("{head}{row}"));
        assert!(parse_card_statement(&only).unwrap().unwrap_err().contains("en cuotas"));
    }

    #[test]
    fn io_una_tilde_en_la_descripcion_no_corre_la_columna() {
        let text = IO.replace("OTRA TIENDA", "PEÑÍTAÁÉÍÓ");
        assert_eq!(rows(&text)[1].2, "USD");
    }

    #[test]
    fn io_cruza_el_cambio_de_anio() {
        let text = IO
            .replace("26/05/2026 al 25/06/2026", "26/12/2025 al 25/01/2026")
            .replace("27-MAY", "27-DIC")
            .replace("05-JUN", "05-ENE");
        let dates: Vec<_> = rows(&text).into_iter().map(|r| r.0).collect();
        assert_eq!(dates, ["2025-12-27T05", "2026-01-05T05"]);
    }

    #[test]
    fn io_lee_la_primera_fila_de_una_pagina_nueva() {
        assert_eq!(rows(&IO.replace("05-JUN", "\u{c}05-JUN")).len(), 2);
    }

    #[test]
    fn io_sin_cabecera_de_monedas_falla_en_vez_de_suponer_dolares() {
        let text = IO.replace("DÓLARES", "OTRA");
        assert!(parse_card_statement(&text).unwrap().unwrap_err().contains("moneda"));
    }

    #[test]
    fn io_sin_ciclo_o_sin_consumos_falla() {
        let sin_ciclo = IO.replace(" al ", " - ");
        assert!(parse_card_statement(&sin_ciclo).unwrap().unwrap_err().contains("ciclo"));
        let sin_filas = IO.replace("27-MAY", "").replace("05-JUN", "");
        assert!(parse_card_statement(&sin_filas).unwrap().unwrap_err().contains("Caudal leyó S/ 0.00"));
    }

    #[test]
    fn scotiabank_lee_consumos_e_intereses_y_omite_pagos_y_abonos() {
        assert_eq!(
            rows(SCOTIABANK),
            [
                row("2026-05-27", "TIENDA DE PRUEBA LIMA PE", "PEN", "50.00"),
                row("2026-05-28", "OTRA TIENDA Ate PE", "PEN", "264.35"),
                row("2026-06-05", "COMPRA EN DOLARES LIMA PE", "USD", "20.00"),
                row("2026-05-26", "SEGURO DE DESGRAVAMEN", "USD", "0.09"),
            ]
        );
    }

    #[test]
    fn una_fecha_imposible_avisa_en_vez_de_perder_la_fila() {
        let text = SCOTIABANK.replacen("27/05/26", "31/02/26", 1);
        assert!(parse_card_statement(&text).unwrap().is_err());
        assert!(parse_card_statement(&IO.replace("05-JUN", "31-JUN")).unwrap().is_err());
    }

    #[test]
    fn un_texto_ajeno_no_es_un_estado_de_tarjeta() {
        for text in ["", "nada que leer", "Factura electrónica\nSoles   Dólares\nTotal 100.00"] {
            assert!(parse_card_statement(text).is_none(), "{text}");
        }
    }
}
