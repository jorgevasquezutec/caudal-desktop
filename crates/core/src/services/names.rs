//! Encontrar cosas por su nombre, como las escribe un agente o las dice una
//! persona. Si no hay una sola que calce, el error dice cuáles hay.

use crate::error::{Error, Result};
use crate::models::MovementKind;
use crate::services::{categories, tags};
use crate::text::fold;
use crate::Db;

const MAX_OPTIONS: usize = 40;

/// Sin importar tildes ni mayúsculas.
fn by_name<'a, T>(what: &str, wanted: &str, items: &'a [T], name: impl Fn(&T) -> &str) -> Result<&'a T> {
    let folded = fold(wanted.trim());
    items.iter().find(|i| fold(name(i)) == folded).ok_or_else(|| {
        let options: Vec<_> = items.iter().map(&name).collect();
        Error::invalid(format!("No existe {what} «{wanted}». Opciones: {}", options.join(", ")))
    })
}

/// «Sin categoría» o vacío: quitarla.
pub fn means_none(name: &str) -> bool {
    matches!(fold(name.trim()).as_str(), "" | "sin categoria" | "ninguna")
}

pub fn category_id(db: &Db, name: &str, kind: Option<MovementKind>) -> Result<String> {
    let mut all = categories::list(db)?;
    all.retain(|c| kind.is_none_or(|k| c.kind == k));
    let found = by_name("la categoría", name, &all, |c| &c.name)?;
    if all.iter().any(|c| c.id != found.id && fold(&c.name) == fold(&found.name)) {
        return Err(Error::invalid(format!("«{name}» existe para ingresos y para gastos: indica también «kind»")));
    }
    Ok(found.id.clone())
}

pub fn tag_id(db: &Db, name: &str) -> Result<String> {
    let all: Vec<_> = tags::list(db)?.into_iter().map(|t| t.tag).collect();
    Ok(by_name("la etiqueta", name, &all, |t| &t.name)?.id.clone())
}

/// Algo a lo que se puede llamar por su id o por alguno de sus textos.
pub struct Named {
    pub id: String,
    /// Por qué se le reconoce: el nombre, la descripción.
    pub names: Vec<String>,
    /// Cómo distinguirlo de otro parecido.
    pub label: String,
}

/// El único al que se refiere `wanted`: por id, por el texto exacto o por parte de él.
pub fn pick(what: &str, wanted: &str, items: &[Named]) -> Result<String> {
    let folded = fold(wanted.trim());
    if folded.is_empty() {
        return Err(Error::invalid(format!("Falta decir cuál es {what}")));
    }
    if let Some(i) = items.iter().find(|i| i.id == wanted.trim()) {
        return Ok(i.id.clone());
    }
    let matching = |test: &dyn Fn(&str) -> bool| -> Vec<&Named> {
        items.iter().filter(|i| i.names.iter().any(|n| test(&fold(n)))).collect()
    };
    let mut found = matching(&|n| n == folded);
    if found.is_empty() {
        found = matching(&|n| n.contains(&folded));
    }
    let list = |items: &[&Named]| {
        items.iter().take(MAX_OPTIONS).map(|i| format!("{} (id {})", i.label, i.id)).collect::<Vec<_>>().join("; ")
    };
    match found.as_slice() {
        [only] => Ok(only.id.clone()),
        [] if items.is_empty() => Err(Error::not_found(format!("No hay {what} «{wanted}», ni ningún otro"))),
        [] => Err(Error::not_found(format!(
            "No hay {what} «{wanted}». Opciones: {}",
            list(&items.iter().collect::<Vec<_>>())
        ))),
        several => Err(Error::invalid(format!("Hay más de uno que calza con «{wanted}»: usa su id. {}", list(several)))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encuentra_por_id_texto_exacto_o_parte_y_no_adivina() {
        let named = |id: &str, name: &str| Named { id: id.into(), names: vec![name.into()], label: name.into() };
        let items = [named("1", "Juan Pérez"), named("2", "Juan"), named("3", "Bodega Lucía")];
        assert_eq!(pick("el por cobrar", "3", &items).unwrap(), "3");
        assert_eq!(pick("el por cobrar", "juan", &items).unwrap(), "2");
        assert_eq!(pick("el por cobrar", "lucia", &items).unwrap(), "3");
        let e = pick("el por cobrar", "jua", &items).unwrap_err().to_string();
        assert!(e.contains("id 1") && e.contains("id 2"), "{e}");
        assert!(pick("el por cobrar", "Pedro", &items).unwrap_err().to_string().contains("Opciones"));
        assert!(pick("el por cobrar", " ", &items).is_err());
    }
}
