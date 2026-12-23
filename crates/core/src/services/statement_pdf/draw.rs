//! Dibuja el estado de cuenta. No sabe de filtros ni de totales: todo le llega
//! calculado. Las medidas son puntos, con (0, 0) arriba a la izquierda.

use super::{Block, Line, Model, Totals};
use crate::error::{Error, Result};
use crate::models::MovementKind;
use krilla::color::rgb;
use krilla::geom::{Path, PathBuilder, Point, Rect};
use krilla::metadata::Metadata;
use krilla::num::NormalizedF32;
use krilla::page::PageSettings;
use krilla::paint::{Fill, Stroke};
use krilla::surface::Surface;
use krilla::text::{Font, GlyphId, KrillaGlyph};
use krilla::Document;
use skrifa::charmap::Charmap;
use skrifa::instance::{LocationRef, Size};
use skrifa::metrics::GlyphMetrics;
use skrifa::{FontRef, MetadataProvider};
use unicode_normalization::UnicodeNormalization;

const PAGE_WIDTH: f32 = 595.28;
const PAGE_HEIGHT: f32 = 841.89;
const MARGIN: f32 = 48.0;
const WIDTH: f32 = PAGE_WIDTH - 2.0 * MARGIN;
const RIGHT: f32 = PAGE_WIDTH - MARGIN;
const FOOTER_Y: f32 = PAGE_HEIGHT - MARGIN - 12.0;
/// Más abajo no empieza nada nuevo: chocaría con el pie de página.
const BOTTOM: f32 = FOOTER_Y - 28.0;

// Columnas del detalle: dónde empiezan y cuánto miden.
const DATE_X: f32 = MARGIN;
const MERCHANT: (f32, f32) = (MARGIN + 84.0, 210.0);
const CATEGORY: (f32, f32) = (MARGIN + 300.0, 110.0);
const ROW_HEIGHT: f32 = 20.0;

type Color = [u8; 3];
const SOFT: Color = [0xf9, 0xf9, 0xf7];
const INK: Color = [0x0b, 0x0b, 0x0b];
const INK_2: Color = [0x52, 0x51, 0x4e];
const MUTED: Color = [0x76, 0x74, 0x6f];
const BORDER: Color = [0xe1, 0xe0, 0xd9];
const ACCENT: Color = [0xa8, 0x56, 0x39];
const WHITE: Color = [0xff, 0xff, 0xff];
const GOOD: Color = [0x00, 0x63, 0x00];
const CRITICAL: Color = [0xd0, 0x3b, 0x3b];
/// La misma paleta de categorías que usa la app.
const PALETTE: [Color; 8] = [
    [0x2a, 0x78, 0xd6],
    [0x00, 0x83, 0x00],
    [0xe8, 0x7b, 0xa4],
    [0xed, 0xa1, 0x00],
    [0x1b, 0xaf, 0x7a],
    [0xeb, 0x68, 0x34],
    [0x4a, 0x3a, 0xa7],
    [0xe3, 0x49, 0x48],
];

// Texto ---------------------------------------------------------------------------------

/// Una fuente incrustada: dibuja y mide con las mismas métricas.
struct Face {
    font: Font,
    glyphs: Charmap<'static>,
    metrics: GlyphMetrics<'static>,
    units: f32,
}

impl Face {
    fn new(bytes: &'static [u8]) -> Self {
        let tables = FontRef::new(bytes).expect("fuente incrustada");
        let font = Font::new(bytes.into(), 0).expect("fuente incrustada");
        Self {
            units: font.units_per_em(),
            font,
            glyphs: tables.charmap(),
            metrics: tables.glyph_metrics(Size::unscaled(), LocationRef::default()),
        }
    }
    /// Ancho de una letra, como fracción del tamaño del texto.
    fn advance(&self, c: char) -> f32 {
        self.glyphs.map(c).and_then(|g| self.metrics.advance_width(g)).unwrap_or(0.0) / self.units
    }
}

#[derive(Clone, Copy)]
struct Style {
    bold: bool,
    size: f32,
    color: Color,
}

const fn regular(size: f32, color: Color) -> Style {
    Style { bold: false, size, color }
}
const fn bold(size: f32, color: Color) -> Style {
    Style { bold: true, size, color }
}

struct Fonts {
    regular: Face,
    bold: Face,
}

impl Fonts {
    fn load() -> Self {
        Self {
            regular: Face::new(include_bytes!("../../../assets/fonts/LiberationSans-Regular.ttf")),
            bold: Face::new(include_bytes!("../../../assets/fonts/LiberationSans-Bold.ttf")),
        }
    }
    fn face(&self, style: Style) -> &Face {
        if style.bold { &self.bold } else { &self.regular }
    }
    /// Solo letras que la fuente sabe dibujar: un emoji queda como "?".
    fn printable(&self, text: &str) -> String {
        text.nfc()
            .filter(|c| !matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{fe00}'..='\u{fe0f}'))
            .map(|c| match c {
                c if c.is_control() => ' ',
                c if self.regular.glyphs.map(c).is_some() => c,
                _ => '?',
            })
            .collect()
    }
    fn width(&self, style: Style, text: &str) -> f32 {
        text.chars().map(|c| self.face(style).advance(c)).sum::<f32>() * style.size
    }
    /// Deja el texto listo para dibujar y recorta con "…" lo que no entra. Todo lo
    /// que escribió el usuario, o un banco, pasa por aquí.
    fn fit(&self, style: Style, text: &str, width: f32) -> String {
        let text = self.printable(text);
        if self.width(style, &text) <= width {
            return text;
        }
        let mut left = width - self.width(style, "…");
        let kept = text.chars().take_while(|c| {
            left -= self.face(style).advance(*c) * style.size;
            left >= 0.0
        });
        format!("{}…", kept.collect::<String>().trim_end())
    }
    /// Parte el texto en líneas; una palabra más larga que la línea se recorta.
    fn wrap(&self, style: Style, text: &str, width: f32) -> Vec<String> {
        let mut lines: Vec<String> = vec![];
        for word in text.split_whitespace() {
            let word = self.fit(style, word, width);
            match lines.last_mut() {
                Some(line) if self.width(style, &format!("{line} {word}")) <= width => {
                    line.push(' ');
                    line.push_str(&word);
                }
                _ => lines.push(word),
            }
        }
        lines
    }
}

// Hojas ---------------------------------------------------------------------------------

enum Op {
    Fill { path: Path, color: Color, opacity: f32 },
    Outline { path: Path, color: Color },
    /// `y` es el borde de arriba del texto, no su línea base.
    Text { x: f32, y: f32, style: Style, text: String },
}

/// Se anota qué va en cada página y se dibuja al final: el pie dice "Página 1 de
/// 3", y eso solo se sabe cuando ya se acomodó todo.
struct Sheets {
    fonts: Fonts,
    pages: Vec<Vec<Op>>,
    y: f32,
}

fn rounded(x: f32, y: f32, w: f32, h: f32, radius: f32) -> Option<Path> {
    let r = radius.min(w / 2.0).min(h / 2.0);
    // Distancia de los puntos de control que hace de una curva un cuarto de círculo.
    let k = r * 0.447_715;
    let (right, bottom) = (x + w, y + h);
    let mut p = PathBuilder::new();
    p.move_to(x + r, y);
    p.line_to(right - r, y);
    p.cubic_to(right - k, y, right, y + k, right, y + r);
    p.line_to(right, bottom - r);
    p.cubic_to(right, bottom - k, right - k, bottom, right - r, bottom);
    p.line_to(x + r, bottom);
    p.cubic_to(x + k, bottom, x, bottom - k, x, bottom - r);
    p.line_to(x, y + r);
    p.cubic_to(x, y + k, x + k, y, x + r, y);
    p.close();
    p.finish()
}

fn triangle(points: [(f32, f32); 3]) -> Option<Path> {
    let mut p = PathBuilder::new();
    p.move_to(points[0].0, points[0].1);
    p.line_to(points[1].0, points[1].1);
    p.line_to(points[2].0, points[2].1);
    p.close();
    p.finish()
}

fn rectangle(x: f32, y: f32, w: f32, h: f32) -> Option<Path> {
    let mut p = PathBuilder::new();
    p.push_rect(Rect::from_xywh(x, y, w, h)?);
    p.finish()
}

impl Sheets {
    fn push(&mut self, op: Op) {
        if let Some(page) = self.pages.last_mut() {
            page.push(op);
        }
    }
    fn fill(&mut self, path: Option<Path>, color: Color, opacity: f32) {
        if let Some(path) = path {
            self.push(Op::Fill { path, color, opacity });
        }
    }
    fn text(&mut self, x: f32, y: f32, style: Style, text: &str) {
        self.push(Op::Text { x, y, style, text: text.to_owned() });
    }
    fn text_right(&mut self, y: f32, style: Style, text: &str) {
        self.text(RIGHT - self.fonts.width(style, text), y, style, text);
    }
    /// Párrafo a todo el ancho desde `y`, que queda justo debajo.
    fn paragraph(&mut self, style: Style, text: &str) {
        for line in self.fonts.wrap(style, text, WIDTH) {
            self.text(MARGIN, self.y, style, &line);
            self.y += style.size * 1.156;
        }
    }
    fn rule(&mut self, y: f32) {
        self.fill(rectangle(MARGIN, y - 0.5, WIDTH, 1.0), BORDER, 1.0);
    }
    fn new_page(&mut self) {
        self.pages.push(vec![]);
        self.y = MARGIN;
    }
    /// Pasa a otra página si lo que viene no entra en esta. Dice si pasó.
    fn need(&mut self, height: f32) -> bool {
        let full = self.y > BOTTOM - height;
        if full {
            self.new_page();
        }
        full
    }
}

// Partes del documento -----------------------------------------------------------------------

/// El ícono de la app: una flecha que entra y otra, más tenue, que sale.
fn logo(s: &mut Sheets, size: f32) {
    let u = size / 32.0;
    let at = |x: f32, y: f32| (MARGIN + x * u, MARGIN + y * u);
    let bar = |x: f32, y: f32| rounded(at(x, y).0, at(x, y).1, 3.4 * u, 13.2 * u, 1.6 * u);
    s.fill(rounded(MARGIN, MARGIN, size, size, 7.0 * u), ACCENT, 1.0);
    s.fill(triangle([at(11.0, 6.6), at(15.4, 12.4), at(6.6, 12.4)]), WHITE, 1.0);
    s.fill(bar(9.3, 11.6), WHITE, 1.0);
    s.fill(triangle([at(21.0, 25.4), at(16.6, 19.6), at(25.4, 19.6)]), WHITE, 0.72);
    s.fill(bar(19.3, 7.2), WHITE, 0.72);
}

fn header(s: &mut Sheets, m: &Model) {
    let size = 34.0;
    logo(s, size);
    let x = MARGIN + size + 12.0;
    s.text(x, MARGIN + 2.0, bold(13.0, INK), "Caudal");
    if let Some(owner) = &m.owner {
        let owner = s.fonts.fit(regular(10.0, MUTED), owner, RIGHT - x);
        s.text(x, MARGIN + 19.0, regular(10.0, MUTED), &owner);
    }
    s.text_right(MARGIN + 4.0, regular(9.0, MUTED), &format!("Generado el {}", m.generated_at));

    s.y = MARGIN + size + 22.0;
    s.paragraph(bold(24.0, INK), "Estado de cuenta");
    s.y += 2.0;
    s.paragraph(regular(12.0, INK_2), &m.period);
    if let Some(filters) = &m.filters {
        s.y += 4.0;
        s.paragraph(regular(9.0, MUTED), filters);
    }
    s.y += 14.0;
    s.rule(s.y);
    s.y += 16.0;
}

/// Una franja de Ingresos, Gastos y Balance.
fn totals(s: &mut Sheets, t: &Totals) {
    let (y, height) = (s.y, 62.0);
    let frame = || rounded(MARGIN, y, WIDTH, height, 12.0);
    s.fill(frame(), SOFT, 1.0);
    if let Some(path) = frame() {
        s.push(Op::Outline { path, color: BORDER });
    }
    s.text(MARGIN + 16.0, y + 11.0, bold(9.0, MUTED), &t.label.to_uppercase());
    let cell = (WIDTH - 32.0) / 3.0;
    let cells = [
        ("Ingresos", &t.income, GOOD),
        ("Gastos", &t.expense, CRITICAL),
        ("Balance", &t.balance, if t.negative { CRITICAL } else { INK }),
    ];
    for (i, (caption, value, color)) in cells.into_iter().enumerate() {
        let x = MARGIN + 16.0 + cell * i as f32;
        s.text(x, y + 28.0, regular(8.0, MUTED), caption);
        s.text(x, y + 39.0, bold(13.0, color), value);
    }
    s.y += height + 14.0;
}

/// Las 10 categorías más grandes, en barras.
fn bars(s: &mut Sheets, block: &Block) {
    if block.bars.is_empty() {
        return;
    }
    let (label, amount) = (108.0, 96.0);
    let full = WIDTH - label - amount - 16.0;
    let x = MARGIN + label + 8.0;
    s.text(MARGIN, s.y, bold(9.0, MUTED), "POR CATEGORÍA");
    s.y += 15.0;
    for bar in block.bars.iter().take(10) {
        let y = s.y;
        let name = s.fonts.fit(regular(9.5, INK), &bar.name, label);
        s.text(MARGIN, y, regular(9.5, INK), &name);
        s.fill(rounded(x, y - 1.0, full, 11.0, 5.5), BORDER, 1.0);
        let color = bar.color.map_or(MUTED, |i| PALETTE[i % PALETTE.len()]);
        s.fill(rounded(x, y - 1.0, (full * bar.ratio as f32).max(2.0), 11.0, 5.5), color, 1.0);
        s.text_right(y, regular(9.5, INK_2), &bar.amount);
        s.y += 17.0;
    }
    s.y += 6.0;
}

fn note(s: &mut Sheets, text: &str) {
    s.paragraph(regular(8.5, MUTED), text);
    s.y += 8.0;
}

fn table_header(s: &mut Sheets) {
    let style = bold(8.0, MUTED);
    s.text(DATE_X, s.y, style, "FECHA");
    s.text(MERCHANT.0, s.y, style, "COMERCIO");
    s.text(CATEGORY.0, s.y, style, "CATEGORÍA");
    s.text_right(s.y, style, "MONTO");
    s.rule(s.y + 13.0);
    s.y += 20.0;
}

fn row(s: &mut Sheets, line: &Line, zebra: bool) {
    let y = s.y;
    if zebra {
        s.fill(rectangle(MARGIN - 6.0, y - 5.0, WIDTH + 12.0, ROW_HEIGHT), SOFT, 1.0);
    }
    // Lo excluido va en gris: está en la lista y no en los totales, y se tiene que notar.
    let (ink, amount) = match (line.excluded, line.kind) {
        (true, _) => (MUTED, MUTED),
        (false, MovementKind::Income) => (INK, GOOD),
        (false, MovementKind::Expense) => (INK, INK),
    };
    s.text(DATE_X, y, regular(9.0, INK_2), &line.date);
    let merchant = s.fonts.fit(regular(9.0, ink), &line.merchant, MERCHANT.1);
    s.text(MERCHANT.0, y, regular(9.0, ink), &merchant);
    let small = regular(8.5, MUTED);
    let mark = if line.excluded { " · no contabiliza" } else { "" };
    let category = s.fonts.fit(small, &line.category, CATEGORY.1 - s.fonts.width(small, mark));
    s.text(CATEGORY.0, y + 1.0, small, &format!("{category}{mark}"));
    s.text_right(y, bold(9.0, amount), &line.amount);
    s.y += ROW_HEIGHT;
}

fn layout(m: &Model) -> Sheets {
    let mut s = Sheets { fonts: Fonts::load(), pages: vec![], y: 0.0 };
    s.new_page();
    header(&mut s, m);
    for block in &m.blocks {
        s.need(140.0);
        totals(&mut s, &block.totals);
        bars(&mut s, block);
    }
    if let Some(global) = &m.global {
        s.need(100.0);
        totals(&mut s, &global.totals);
        s.y -= 6.0;
        note(&mut s, "Convertido al tipo de cambio SUNAT de cada movimiento.");
        if let Some(warning) = &global.warning {
            s.y -= 4.0;
            note(&mut s, warning);
        }
    }
    for text in &m.notices {
        s.need(40.0);
        note(&mut s, text);
    }
    if !m.rows.is_empty() {
        if !s.need(80.0) {
            s.y += 6.0;
        }
        s.text(MARGIN, s.y, bold(9.0, MUTED), "DETALLE");
        s.y += 15.0;
        table_header(&mut s);
        for (i, line) in m.rows.iter().enumerate() {
            if s.need(0.0) {
                table_header(&mut s);
            }
            row(&mut s, line, i % 2 == 1);
        }
    }
    let total = s.pages.len();
    let style = regular(8.0, MUTED);
    for i in 0..total {
        let number = format!("Página {} de {total}", i + 1);
        let x = RIGHT - s.fonts.width(style, &number);
        s.pages[i].push(Op::Text { x: MARGIN, y: FOOTER_Y, style, text: "Caudal".into() });
        s.pages[i].push(Op::Text { x, y: FOOTER_Y, style, text: number });
    }
    s
}

// PDF -----------------------------------------------------------------------------------------

fn solid(color: Color, opacity: f32) -> Fill {
    let [r, g, b] = color;
    let opacity = NormalizedF32::new(opacity).unwrap_or(NormalizedF32::ONE);
    Fill { paint: rgb::Color::new(r, g, b).into(), opacity, ..Default::default() }
}

fn draw(surface: &mut Surface<'_>, fonts: &Fonts, op: &Op) {
    surface.set_stroke(None);
    match op {
        Op::Fill { path, color, opacity } => {
            surface.set_fill(Some(solid(*color, *opacity)));
            surface.draw_path(path);
        }
        Op::Outline { path, color } => {
            surface.set_fill(None);
            surface.set_stroke(Some(Stroke { paint: solid(*color, 1.0).paint, width: 1.0, ..Default::default() }));
            surface.draw_path(path);
        }
        Op::Text { x, y, style, text } => {
            let face = fonts.face(*style);
            let glyphs: Vec<KrillaGlyph> = text
                .char_indices()
                .map(|(i, c)| {
                    let id = face.glyphs.map(c).map_or(0, |g| g.to_u32());
                    KrillaGlyph::new(GlyphId::new(id), face.advance(c), 0.0, 0.0, 0.0, i..i + c.len_utf8(), None)
                })
                .collect();
            surface.set_fill(Some(solid(style.color, 1.0)));
            // 0.718: altura de las mayúsculas de la fuente sobre la línea base.
            let start = Point::from_xy(*x, y + 0.718 * style.size);
            surface.draw_glyphs(start, &glyphs, face.font.clone(), text, style.size, false);
        }
    }
}

pub fn render(m: &Model) -> Result<Vec<u8>> {
    let failed = |e: String| Error::Io(std::io::Error::other(format!("no se pudo crear el PDF: {e}")));
    let sheets = layout(m);
    let mut document = Document::new();
    document.set_metadata(
        Metadata::new()
            .title(format!("Estado de cuenta - {}", m.period))
            .authors(vec!["Caudal".into()])
            .language("es".into()),
    );
    for ops in &sheets.pages {
        let settings = PageSettings::from_wh(PAGE_WIDTH, PAGE_HEIGHT).ok_or_else(|| failed("tamaño".into()))?;
        let mut page = document.start_page_with(settings);
        let mut surface = page.surface();
        for op in ops {
            draw(&mut surface, &sheets.fonts, op);
        }
        surface.finish();
        page.finish();
    }
    document.finish().map_err(|e| failed(format!("{e:?}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(rows: usize) -> Model {
        let line = |i: usize| Line {
            date: "01/07/2026".into(),
            merchant: "Un comercio con un nombre larguísimo que no entra en su columna".into(),
            category: "Alimentación y hogar".into(),
            amount: "-US$ 99,999,999.99".into(),
            kind: MovementKind::Expense,
            excluded: i.is_multiple_of(2),
        };
        Model {
            period: "Julio 2026".into(),
            owner: Some("ana@example.com".into()),
            generated_at: "1 de julio de 2026, 10:00".into(),
            filters: Some(format!("Búsqueda: «{}»", "x".repeat(300))),
            blocks: vec![],
            global: None,
            notices: vec!["aviso ".repeat(60)],
            rows: (0..rows).map(line).collect(),
        }
    }
    fn texts(page: &[Op]) -> Vec<&str> {
        page.iter().filter_map(|op| if let Op::Text { text, .. } = op { Some(text.as_str()) } else { None }).collect()
    }

    #[test]
    fn cada_pagina_repite_el_encabezado_y_dice_su_numero() {
        let s = layout(&model(100));
        assert_eq!(s.pages.len(), 4);
        for (i, page) in s.pages.iter().enumerate() {
            let texts = texts(page);
            assert!(texts.contains(&"COMERCIO"));
            assert_eq!(texts.last(), Some(&format!("Página {} de 4", i + 1).as_str()));
        }
        assert_eq!(s.pages.iter().map(|p| texts(p).iter().filter(|t| **t == "01/07/2026").count()).sum::<usize>(), 100);
    }

    #[test]
    fn nada_se_sale_de_la_pagina() {
        let s = layout(&model(60));
        for op in s.pages.iter().flatten() {
            if let Op::Text { x, y, style, text } = op {
                assert!(*x >= MARGIN && x + s.fonts.width(*style, text) <= RIGHT + 0.01, "{text}");
                assert!(*y >= MARGIN && y + style.size <= PAGE_HEIGHT - MARGIN + 0.01, "{text}");
            }
        }
    }

    #[test]
    fn recorta_y_parte_segun_el_ancho_real() {
        let f = Fonts::load();
        let style = regular(9.0, INK);
        assert_eq!(f.fit(style, "Café", 100.0), "Café");
        let cut = f.fit(style, "Una descripción bastante larga", 60.0);
        assert!(cut.ends_with('…') && f.width(style, &cut) <= 60.0);
        assert!(f.width(style, "iii") < f.width(style, "mmm"));
        let lines = f.wrap(style, "uno dos tres cuatro cinco seis", 50.0);
        assert!(lines.len() > 1 && lines.iter().all(|l| f.width(style, l) <= 50.0));
        assert_eq!(lines.join(" "), "uno dos tres cuatro cinco seis");
    }

    #[test]
    fn solo_dibuja_lo_que_la_fuente_tiene() {
        let f = Fonts::load();
        let spanish = "¿Categoría ñandú? · «peajes» · S/ 1,234.50 · ≈ US$ 10 — más…";
        assert_eq!(f.printable(spanish), spanish);
        assert_eq!(f.printable("cafe\u{301} 🎉\n漢"), "café ? ?");
        for c in spanish.chars() {
            assert!(f.bold.glyphs.map(c).is_some(), "falta {c} en negrita");
        }
    }
}
