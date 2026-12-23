//! El Markdown que usan los agentes: párrafos, títulos, negrita, cursiva,
//! código, listas y tablas simples. Lo demás se ve como texto. Nunca genera
//! HTML a partir de lo que escribió el modelo, ni enlaces.

use dioxus::prelude::*;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Block {
    Paragraph(Vec<String>),
    Heading(String),
    List { ordered: bool, items: Vec<String> },
    Table { head: Vec<String>, rows: Vec<Vec<String>> },
}

fn bullet(line: &str) -> Option<&str> {
    let line = line.trim_start();
    ["- ", "* ", "• "].iter().find_map(|m| line.strip_prefix(m))
}
fn numbered(line: &str) -> Option<&str> {
    let line = line.trim_start();
    let rest = line.trim_start_matches(|c: char| c.is_ascii_digit());
    let rest = (rest.len() < line.len()).then_some(rest)?;
    rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") "))
}
fn heading(line: &str) -> Option<&str> {
    let line = line.trim_start();
    let rest = line.trim_start_matches('#');
    ((1..=6).contains(&(line.len() - rest.len()))).then(|| rest.strip_prefix(' '))?
}
fn is_table_rule(line: &str) -> bool {
    line.contains("--") && line.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '))
}
fn cells(line: &str) -> Vec<String> {
    let line = line.trim();
    let line = line.strip_prefix('|').unwrap_or(line);
    line.strip_suffix('|').unwrap_or(line).split('|').map(|c| c.trim().to_owned()).collect()
}

/// Algunos modelos parten las celdas con `<br>`; el resto del HTML se ve como texto.
fn without_breaks(source: &str) -> String {
    source.replace("<br>", " · ").replace("<br/>", " · ").replace("<br />", " · ")
}

fn parse(source: &str) -> Vec<Block> {
    let source = &without_breaks(source);
    let lines: Vec<&str> = source.lines().collect();
    let mut out: Vec<Block> = vec![];
    let mut i = 0;
    let mut open = false; // ¿el último párrafo sigue abierto?
    while i < lines.len() {
        let line = lines[i];
        if line.trim().is_empty() {
            open = false;
            i += 1;
            continue;
        }
        if line.contains('|') && lines.get(i + 1).is_some_and(|l| is_table_rule(l)) {
            let head = cells(line);
            let rows: Vec<_> = lines[i + 2..].iter().take_while(|l| l.contains('|')).map(|l| cells(l)).collect();
            i += 2 + rows.len();
            out.push(Block::Table { head, rows });
            open = false;
            continue;
        }
        i += 1;
        if let Some(text) = heading(line) {
            out.push(Block::Heading(text.to_owned()));
            open = false;
        } else if let Some((ordered, item)) =
            bullet(line).map(|t| (false, t)).or_else(|| numbered(line).map(|t| (true, t)))
        {
            match out.last_mut() {
                Some(Block::List { ordered: o, items }) if *o == ordered => items.push(item.to_owned()),
                _ => out.push(Block::List { ordered, items: vec![item.to_owned()] }),
            }
            open = false;
        } else {
            match out.last_mut() {
                Some(Block::Paragraph(lines)) if open => lines.push(line.to_owned()),
                _ => out.push(Block::Paragraph(vec![line.to_owned()])),
            }
            open = true;
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Style {
    Plain,
    Bold,
    Italic,
    Code,
}

fn inline(text: &str) -> Vec<(Style, &str)> {
    const MARKS: [(&str, Style); 4] = [("**", Style::Bold), ("`", Style::Code), ("*", Style::Italic), ("_", Style::Italic)];
    let mut out = vec![];
    let (mut rest, mut plain) = (text, 0);
    while plain < rest.len() {
        let here = &rest[plain..];
        // "_" dentro de una palabra (un_nombre) no es cursiva.
        let after_word = rest[..plain].chars().next_back().is_some_and(char::is_alphanumeric);
        let found = MARKS.iter().find_map(|(mark, style)| {
            let inner = here.strip_prefix(mark)?;
            let end = inner.find(mark)?;
            let ok = end > 0 && !inner.starts_with(' ') && !inner[..end].ends_with(' ') && !(*mark == "_" && after_word);
            ok.then(|| (*style, &inner[..end], mark.len() * 2 + end))
        });
        match found {
            Some((style, inner, length)) => {
                if plain > 0 {
                    out.push((Style::Plain, &rest[..plain]));
                }
                out.push((style, inner));
                rest = &rest[plain + length..];
                plain = 0;
            }
            None => plain += here.chars().next().map_or(1, char::len_utf8),
        }
    }
    if !rest.is_empty() {
        out.push((Style::Plain, rest));
    }
    out
}

#[component]
fn Inline(text: String) -> Element {
    rsx! {
        for (style, part) in inline(&text) {
            match style {
                Style::Plain => rsx! { "{part}" },
                Style::Bold => rsx! { strong { "{part}" } },
                Style::Italic => rsx! { em { "{part}" } },
                Style::Code => rsx! { code { "{part}" } },
            }
        }
    }
}

#[component]
pub fn Markdown(source: String) -> Element {
    rsx! {
        for block in parse(&source) {
            match block {
                Block::Heading(text) => rsx! { p { strong { Inline { text } } } },
                Block::Paragraph(lines) => rsx! {
                    p {
                        for (i, text) in lines.into_iter().enumerate() {
                            if i > 0 { br {} }
                            Inline { text }
                        }
                    }
                },
                Block::List { ordered: true, items } => rsx! { ol { for text in items { li { Inline { text } } } } },
                Block::List { ordered: false, items } => rsx! { ul { for text in items { li { Inline { text } } } } },
                Block::Table { head, rows } => rsx! {
                    div { class: "md-table-wrap",
                        table {
                            thead { tr { for text in head { th { scope: "col", Inline { text } } } } }
                            tbody { for row in rows { tr { for text in row { td { Inline { text } } } } } }
                        }
                    }
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bloques() {
        let text = "Hola\nmundo\n\n## Total\n- uno\n- dos\n1. a\n\n| A | B |\n|---|---:|\n| x | 2 |\nfin";
        let s = |t: &str| t.to_owned();
        assert_eq!(parse(text), [
            Block::Paragraph(vec![s("Hola"), s("mundo")]),
            Block::Heading(s("Total")),
            Block::List { ordered: false, items: vec![s("uno"), s("dos")] },
            Block::List { ordered: true, items: vec![s("a")] },
            Block::Table { head: vec![s("A"), s("B")], rows: vec![vec![s("x"), s("2")]] },
            Block::Paragraph(vec![s("fin")]),
        ]);
    }

    #[test]
    fn texto_con_estilo_y_sin_falsos_positivos() {
        use Style::*;
        assert_eq!(inline("Son **S/ 5.00** y `x`"), [(Plain, "Son "), (Bold, "S/ 5.00"), (Plain, " y "), (Code, "x")]);
        assert_eq!(inline("_sí_ *no*"), [(Italic, "sí"), (Plain, " "), (Italic, "no")]);
        for plain in ["un_nombre_largo", "2 * 3 * 4", "** suelto", "ñandú", "a|b"] {
            assert_eq!(inline(plain), [(Plain, plain)]);
        }
    }

    #[test]
    fn a_medio_escribir_no_falla() {
        let text = "**Total**: | a | b |\n|--|--|\n| 1 | `2` |\n1. ñ";
        for (i, _) in text.char_indices() {
            for block in parse(&text[..i]) {
                if let Block::Paragraph(lines) = block {
                    lines.iter().for_each(|l| drop(inline(l)));
                }
            }
        }
    }
}
