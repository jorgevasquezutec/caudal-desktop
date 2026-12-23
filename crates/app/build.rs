//! Junta las hojas de `styles/` en una sola, que va dentro del binario.

use std::{env, fs, path::Path};

fn main() {
    println!("cargo:rerun-if-changed=styles");
    let mut files: Vec<_> = fs::read_dir("styles")
        .expect("carpeta styles")
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "css"))
        .collect();
    // `_base.css` ordena primero: define los tokens que usan las demás.
    files.sort();
    let css: String = files.iter().map(|p| fs::read_to_string(p).expect("hoja de estilos") + "\n").collect();
    fs::write(Path::new(&env::var("OUT_DIR").expect("OUT_DIR")).join("app.css"), css).expect("escribir app.css");
}
