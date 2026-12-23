//! Normalización de texto en español para buscar y comparar.

use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;

/// Quita tildes y diéresis conservando mayúsculas ("Crédito" -> "Credito").
pub fn strip_accents(text: &str) -> String {
    text.nfd().filter(|c| !is_combining_mark(*c)).collect()
}

/// Minúsculas sin tildes: la forma en que se compara todo texto del usuario.
pub fn fold(text: &str) -> String {
    strip_accents(text).to_lowercase()
}

/// "Panaderia Los Al" y "PANADERIA LOS ALISOS E" son el mismo comercio cortado distinto.
pub fn same_merchant(a: Option<&str>, b: Option<&str>) -> bool {
    let norm = |s: Option<&str>| -> String {
        s.unwrap_or_default().to_lowercase().chars().filter(char::is_ascii_alphanumeric).collect()
    };
    let (a, b) = (norm(a), norm(b));
    a.len() >= 4 && b.len() >= 4 && (a.starts_with(&b) || b.starts_with(&a))
}

/// Une los textos presentes con un espacio; `None` si no queda nada.
pub fn join_present(parts: &[Option<&str>]) -> Option<String> {
    let joined = parts
        .iter()
        .flatten()
        .filter(|s| !s.trim().is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join(" ");
    (!joined.is_empty()).then_some(joined)
}

/// Recorta y devuelve `None` si quedó vacío.
pub fn clean(text: Option<&str>) -> Option<String> {
    text.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compara_sin_tildes_ni_mayusculas() {
        assert_eq!(fold("Crédito ÑANDÚ"), "credito nandu");
        assert_eq!(strip_accents("Categoría"), "Categoria");
    }

    #[test]
    fn une_solo_lo_presente() {
        assert_eq!(join_present(&[Some("a"), None, Some(" "), Some("b")]).as_deref(), Some("a b"));
        assert_eq!(join_present(&[None, Some("")]), None);
    }
}
