//! Lee lo que el usuario copia de SUNAT, como texto o como HTML, y convierte la
//! consulta de recibos por honorarios emitidos ("SEE - Emisor") en recibos.
//!
//! Sin efectos: guardar es trabajo de `rhe`. Cada fila trae 18 columnas:
//!
//! ```text
//!  0 Fecha de emisión (dd/mm/aaaa)    9 Moneda (SOLES/DOLARES)
//!  1 TD ("RH" recibo, "NC" nota)     10 Renta bruta
//!  2 Número ("E001-19")              11 Impuesto a la renta (retención)
//!  3 Estado ("NO ANULADO")           12 Aporte al SNP
//!  4 Tipo de documento del cliente   13 Aporte a la AFP
//!  5 Número de documento             14 Comisión de la AFP
//!  6 Nombre o razón social           15 Seguro de la AFP
//!  7 Tipo de renta                   16 Renta neta
//!  8 Gratuito                        17 Pendiente de pago
//! ```
//!
//! Las filas se reconocen por su contenido (una fecha y un número de recibo) y se
//! comprueba que bruto - descuentos = neto: si SUNAT mueve una columna sale un
//! aviso, no un recibo con los montos cambiados.

use crate::money::{Cents, Currency};
use crate::text::strip_accents;
use chrono::NaiveDate;
use regex::{Captures, Regex};
use serde::Serialize;
use std::sync::LazyLock;

const MIN_CELLS: usize = 17;
/// Un monto mayor no es creíble y desbordaría las sumas.
const MAX_AMOUNT: Cents = Cents(100_000_000_000);

macro_rules! re {
    ($name:ident, $pattern:literal) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($pattern).expect("regex"));
    };
}
re!(TAG, r"(?is)<!--.*?-->|<script\b.*?</script\s*>|<style\b.*?</style\s*>|<(/?)([a-z][a-z0-9]*)\b[^>]*>");
re!(TABLE_ROW, r"(?i)<tr\b");
re!(ENTITY, r"&(?:#([0-9]+)|#[xX]([0-9a-fA-F]+)|([a-zA-Z]+));");
re!(DATE, r"^([0-9]{2})/([0-9]{2})/([0-9]{4})$");
re!(STARTS_WITH_DATE, r"^\s*[0-9]{2}/[0-9]{2}/[0-9]{4}\b");
re!(RECEIPT_NUMBER, r"(?i)^[A-Z0-9]{4}-[0-9]+$");
re!(LOOSE_RECEIPT, r"(?i)^[0-9]{2}/[0-9]{2}/[0-9]{4}\s.*?\b([A-Z][A-Z0-9]{3}-[0-9]+)\b");
re!(AMOUNT, r"^-?[0-9]+(\.[0-9]{1,2})?$");
re!(NOT_CANCELLED, r"(?i)^NO\s+ANULAD");
re!(CANCELLED, r"(?i)ANULAD|REVERTID|BAJA");
re!(PAGER, r"(?i)\b[0-9]+\s+a\s+[0-9]+\s+de\s+([0-9]+)\b");

// Tablas pegadas ---------------------------------------------------------------------

fn decode_entities(text: &str) -> String {
    ENTITY
        .replace_all(text, |c: &Captures| {
            let code = match (c.get(1), c.get(2)) {
                (Some(dec), _) => dec.as_str().parse().ok(),
                (_, Some(hex)) => u32::from_str_radix(hex.as_str(), 16).ok(),
                _ => None,
            };
            let named = || {
                Some(match c.get(3)?.as_str() {
                    "nbsp" => ' ',
                    "amp" => '&',
                    "lt" => '<',
                    "gt" => '>',
                    "quot" => '"',
                    "Ntilde" => 'Ñ',
                    "ntilde" => 'ñ',
                    "Aacute" | "aacute" => 'Á',
                    "Eacute" | "eacute" => 'É',
                    "Iacute" | "iacute" => 'Í',
                    "Oacute" | "oacute" => 'Ó',
                    "Uacute" | "uacute" => 'Ú',
                    _ => return None,
                })
            };
            code.and_then(char::from_u32).or_else(named).map_or_else(|| c[0].to_owned(), String::from)
        })
        .into_owned()
}

pub(super) fn collapse(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Filas de las tablas de un HTML; `None` si no trae ninguna. SUNAT anida tablas
/// para maquetar: solo interesa la fila más interna, así que cada `<tr>` empieza
/// de cero. Funciona aunque falten los cierres.
pub(super) fn html_rows(html: &str) -> Option<Vec<Vec<String>>> {
    if !TABLE_ROW.is_match(html) {
        return None;
    }
    let mut rows: Vec<Vec<String>> = vec![];
    let mut row: Vec<String> = vec![];
    let mut in_cell = false;
    let mut at = 0;
    for c in TAG.captures_iter(html) {
        let tag = c.get(0).expect("coincidencia");
        if let (true, Some(cell)) = (in_cell, row.last_mut()) {
            cell.push_str(&html[at..tag.start()]);
        }
        at = tag.end();
        let closing = c.get(1).is_some_and(|m| !m.as_str().is_empty());
        match c.get(2).map(|m| m.as_str().to_ascii_lowercase()).as_deref() {
            Some("tr" | "table") => {
                rows.push(std::mem::take(&mut row));
                in_cell = false;
            }
            Some("td" | "th") => {
                in_cell = !closing;
                if in_cell {
                    row.push(String::new());
                }
            }
            Some("br" | "p" | "div") => {
                if let (true, Some(cell)) = (in_cell, row.last_mut()) {
                    cell.push(' ');
                }
            }
            _ => {}
        }
    }
    rows.push(row);
    rows.retain(|r| !r.is_empty());
    Some(rows.iter().map(|r| r.iter().map(|c| collapse(&decode_entities(c))).collect()).collect())
}

/// Al copiar la tabla del navegador, cada recibo empieza en una línea con su fecha
/// y las celdas van separadas por tabulaciones; un nombre largo puede seguir en la
/// línea de abajo. Algunos programas ponen, en cambio, una celda por línea.
fn text_rows(text: &str) -> Vec<Vec<String>> {
    let mut blocks: Vec<String> = vec![];
    for line in text.lines() {
        if STARTS_WITH_DATE.is_match(line) {
            blocks.push(line.to_owned());
        } else if let Some(block) = blocks.last_mut() {
            block.push('\n');
            block.push_str(line);
        }
    }
    blocks
        .iter()
        .map(|b| {
            if b.contains('\t') {
                b.split('\t').map(collapse).collect()
            } else {
                b.lines().map(collapse).filter(|c| !c.is_empty()).collect()
            }
        })
        .collect()
}

// Recibos --------------------------------------------------------------------------------

/// Un recibo tal como lo muestra SUNAT.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SunatReceipt {
    pub serie_numero: String,
    pub issued_on: NaiveDate,
    pub status: String,
    pub cancelled: bool,
    pub client_doc_type: Option<String>,
    pub client_doc_number: Option<String>,
    pub client_name: Option<String>,
    pub currency: Currency,
    pub gross_amount: Cents,
    pub income_tax_withheld: Cents,
    pub net_amount: Cents,
    /// La fila completa, por si SUNAT agrega o reordena columnas.
    pub raw: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct ReceiptTable {
    pub receipts: Vec<SunatReceipt>,
    /// Lo que parecía un recibo y no se pudo leer; nunca se guarda.
    pub warnings: Vec<String>,
}

pub(super) fn parse_day(text: &str) -> Option<NaiveDate> {
    let c = DATE.captures(text)?;
    NaiveDate::from_ymd_opt(c[3].parse().ok()?, c[2].parse().ok()?, c[1].parse().ok()?)
}

/// "8,412.76", con coma de miles y punto decimal.
pub(super) fn parse_amount(text: &str) -> Option<Cents> {
    let clean: String = text.chars().filter(|c| *c != ',' && !c.is_whitespace()).collect();
    if !AMOUNT.is_match(&clean) {
        return None;
    }
    Cents::parse(&clean).filter(|c| c.abs() < MAX_AMOUNT)
}

fn parse_currency(text: &str) -> Option<Currency> {
    let t = strip_accents(text).to_uppercase();
    if t.starts_with("SOL") {
        Some(Currency::Pen)
    } else if t.starts_with("DOLAR") || t == "USD" {
        Some(Currency::Usd)
    } else {
        None
    }
}

fn present(cell: &str) -> Option<String> {
    (!cell.is_empty() && cell != "-").then(|| cell.to_owned())
}

/// `None` = la fila no es un recibo (encabezado, criterios, paginador).
fn parse_row(cells: &[String]) -> Option<Result<SunatReceipt, String>> {
    let cell = |i: usize| cells.get(i).map_or("", String::as_str);
    if cells.len() == 1 {
        return LOOSE_RECEIPT.captures(cell(0)).map(|c| {
            Err(format!("{}: llegó sin columnas. Copia la tabla desde la página de SUNAT, sin pasarla por otro programa", &c[1]))
        });
    }
    let number = cell(2).to_uppercase();
    if !DATE.is_match(cell(0)) || !RECEIPT_NUMBER.is_match(&number) {
        return None;
    }
    Some(read_receipt(cells, number))
}

fn read_receipt(cells: &[String], number: String) -> Result<SunatReceipt, String> {
    if cells.len() < MIN_CELLS {
        return Err(format!("{number}: {} columnas, se esperaban {MIN_CELLS} o más", cells.len()));
    }
    // Las notas de crédito tienen su propia numeración: guardarlas como recibo
    // sumaría lo que en verdad resta, o pisaría al recibo del mismo número.
    if cells[1].to_uppercase().starts_with("NC") {
        return Err(format!("{number}: es una nota de crédito y Caudal no la descuenta; revisa el recibo que corrige"));
    }
    let issued_on = parse_day(&cells[0]).ok_or_else(|| format!("{number}: fecha ilegible ({})", cells[0]))?;
    let amounts: Option<Vec<Cents>> = cells[10..MIN_CELLS].iter().map(|c| parse_amount(c)).collect();
    let (Some(currency), Some(&[gross, withheld, snp, afp, afp_fee, afp_insurance, net])) =
        (parse_currency(&cells[9]), amounts.as_deref())
    else {
        return Err(format!("{number}: montos o moneda ilegibles"));
    };
    let deductions = withheld + snp + afp + afp_fee + afp_insurance;
    if (gross - deductions - net).abs() > Cents(1) {
        return Err(format!("{number}: bruto {gross} - descuentos {deductions} ≠ neto {net}"));
    }
    Ok(SunatReceipt {
        serie_numero: number,
        issued_on,
        status: cells[3].clone(),
        cancelled: !NOT_CANCELLED.is_match(&cells[3]) && CANCELLED.is_match(&cells[3]),
        client_doc_type: present(&cells[4]),
        client_doc_number: present(&cells[5]),
        client_name: present(&cells[6]),
        currency,
        gross_amount: gross,
        income_tax_withheld: withheld,
        net_amount: net,
        raw: cells.to_vec(),
    })
}

/// Lee los recibos de lo que el usuario pegó, sea el texto o el HTML de la consulta.
pub fn parse_receipts(content: &str) -> ReceiptTable {
    let mut out = ReceiptTable::default();
    for row in html_rows(content).unwrap_or_else(|| text_rows(content)) {
        match parse_row(&row) {
            Some(Ok(receipt)) => out.receipts.push(receipt),
            Some(Err(warning)) => out.warnings.push(warning),
            None => {}
        }
    }
    // El paginador ("1 a 10 de 23") delata que faltan páginas por copiar.
    let found = out.receipts.len() + out.warnings.len();
    let plain = TAG.replace_all(content, " ");
    let announced = PAGER.captures_iter(&plain).filter_map(|c| c[1].parse::<usize>().ok()).max();
    if let Some(total) = announced.filter(|t| found > 0 && *t > found) {
        out.warnings.push(format!("SUNAT muestra {total} recibos y aquí hay {found}: pega también las otras páginas"));
    }
    out
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::dates::parse_date;

    /// Fila con la forma de SUNAT y un cliente inventado, con las celdas cambiadas.
    pub fn row(changes: &[(usize, &str)]) -> Vec<String> {
        let mut cells = [
            "01/11/2026", "RH", "E001-19", "NO ANULADO", "RUC", "20111111111", "CLIENTE S.A.C.", "A", "NO", "SOLES",
            "2,801.50", "224.12", "0.00", "0.00", "0.00", "0.00", "2,577.38", "0.00",
        ]
        .map(str::to_owned);
        for (i, v) in changes {
            cells[*i] = (*v).to_owned();
        }
        cells.to_vec()
    }
    /// Como queda al copiar la tabla del navegador.
    pub fn pasted(rows: &[Vec<String>]) -> String {
        rows.iter().map(|r| r.join("\t")).collect::<Vec<_>>().join("\n")
    }
    fn html(rows: &[Vec<String>]) -> String {
        let row = |r: &Vec<String>| format!("<tr class=\"f\">{}</tr>", r.iter().map(|c| format!("<td>{c}</td>")).collect::<String>());
        format!("<table><tr><td>Consulta<table>{}</table></td></tr></table>", rows.iter().map(row).collect::<String>())
    }
    fn foreign() -> Vec<String> {
        row(&[
            (0, "05/11/2026"), (2, "E001-20"), (4, "SIN DOCUMENTO"), (5, "-"), (6, "CLIENTE EXTRANJERO"),
            (10, "8,412.76"), (11, "0.00"), (16, "8,412.76"),
        ])
    }

    #[test]
    fn lee_los_recibos_y_salta_encabezados() {
        let header = "FECHA DESDE: 01/11/2026 FECHA HASTA: 30/11/2026\nFECHA DE EMISION\tDOCUMENTO EMITIDO\nTD\tNRO\tESTADO\n";
        let t = parse_receipts(&format!("{header}{}\n1 a 2 de 2", pasted(&[row(&[]), foreign()])));
        assert_eq!(t.warnings, [""; 0]);
        let [a, b] = &t.receipts[..] else { panic!("{t:?}") };
        assert_eq!((a.serie_numero.as_str(), a.issued_on, a.cancelled), ("E001-19", parse_date("2026-11-01").unwrap(), false));
        assert_eq!((a.client_doc_type.as_deref(), a.client_doc_number.as_deref()), (Some("RUC"), Some("20111111111")));
        assert_eq!((a.currency, a.client_name.as_deref()), (Currency::Pen, Some("CLIENTE S.A.C.")));
        assert_eq!((a.gross_amount, a.income_tax_withheld, a.net_amount), (Cents(280_150), Cents(22_412), Cents(257_738)));
        assert_eq!((b.serie_numero.as_str(), b.client_doc_number.as_deref()), ("E001-20", None));
    }

    #[test]
    fn el_html_da_lo_mismo_que_el_texto() {
        let rows = [row(&[(6, "PEÑA & HIJOS S.A.C.")]), foreign()];
        let escaped = [row(&[(6, "PE&Ntilde;A &amp;<br>\n  HIJOS&nbsp;S.A.C.")]), foreign()];
        let (text, html) = (parse_receipts(&pasted(&rows)), parse_receipts(&html(&escaped)));
        assert_eq!(text.receipts.len(), 2);
        assert_eq!(text, html);
        // Sin cierres de celda ni de fila, como el HTML antiguo.
        let open: String = rows.iter().map(|r| format!("<TR><TD>{}", r.join("<TD>"))).collect();
        assert_eq!(parse_receipts(&format!("<!-- <tr> --><TABLE>{open}</TABLE>")), text);
    }

    #[test]
    fn un_nombre_partido_en_lineas_o_una_celda_por_linea_se_leen_igual() {
        let expected = parse_receipts(&pasted(&[row(&[(6, "CLIENTE CON RETENCION")]), foreign()]));
        assert_eq!(expected.receipts.len(), 2);
        assert_eq!(parse_receipts(&pasted(&[row(&[(6, "CLIENTE\n  CON   RETENCION")]), foreign()])), expected);
        let one_per_line = [row(&[(6, "CLIENTE CON RETENCION")]), foreign()].map(|r| r.join("\n")).join("\n\n");
        assert_eq!(parse_receipts(&one_per_line), expected);
    }

    #[test]
    fn distingue_anulado_de_no_anulado() {
        let rows = [row(&[(3, "REVERTIDO")]), row(&[(2, "E001-2"), (3, "ANULADO")]), row(&[(2, "E001-3")])];
        let t = parse_receipts(&pasted(&rows));
        assert_eq!(t.receipts.iter().map(|r| r.cancelled).collect::<Vec<_>>(), [true, true, false]);
    }

    #[test]
    fn lee_los_recibos_en_dolares() {
        for name in ["DOLARES AMERICANOS", "Dólares"] {
            assert_eq!(parse_receipts(&pasted(&[row(&[(9, name)])])).receipts[0].currency, Currency::Usd);
        }
    }

    #[test]
    fn rechaza_con_un_aviso_lo_que_no_cuadra() {
        let nc = row(&[(1, "NC")]);
        for (rows, expected) in [
            (vec![row(&[(16, "2,801.50")])], "E001-19: bruto 2801.50 - descuentos 224.12 ≠ neto 2801.50"),
            (vec![row(&[])[..12].to_vec()], "E001-19: 12 columnas, se esperaban 17 o más"),
            (vec![row(&[(10, "tres mil")])], "E001-19: montos o moneda ilegibles"),
            (vec![row(&[(9, "EUROS")])], "E001-19: montos o moneda ilegibles"),
            (vec![row(&[(0, "31/02/2026")])], "E001-19: fecha ilegible (31/02/2026)"),
            (vec![nc], "E001-19: es una nota de crédito y Caudal no la descuenta; revisa el recibo que corrige"),
        ] {
            let t = parse_receipts(&pasted(&rows));
            assert_eq!((t.receipts.len(), t.warnings), (0, vec![expected.to_owned()]));
        }
    }

    #[test]
    fn avisa_si_se_perdieron_las_columnas_o_faltan_paginas() {
        let t = parse_receipts(&row(&[]).join(" "));
        assert!(t.receipts.is_empty() && t.warnings[0].starts_with("E001-19: llegó sin columnas"), "{t:?}");
        let t = parse_receipts(&format!("{}\n1 a 1 de 23", pasted(&[row(&[])])));
        assert_eq!(t.warnings, ["SUNAT muestra 23 recibos y aquí hay 1: pega también las otras páginas"]);
    }

    #[test]
    fn otra_cosa_no_da_recibos() {
        for text in ["", "hola", "01/11/2026", "<p>nada</p>", "<table><tr><td>x</td></tr></table>", "1 a 10 de 23"] {
            assert_eq!(parse_receipts(text), ReceiptTable::default(), "{text}");
        }
    }
}
