//! Crea una carpeta de datos inventados para probar a mano:
//! `cargo run -p caudal-e2e --example datos -- <carpeta>` y luego
//! `CAUDAL_DATA_DIR=<carpeta> cargo run -p caudal-app`.

fn main() {
    let dir = std::path::PathBuf::from(std::env::args().nth(1).expect("falta la carpeta"));
    std::fs::create_dir_all(&dir).unwrap();
    let db = caudal_core::Db::open(&dir.join("caudal.db")).unwrap();
    caudal_e2e::demo(&db);
    caudal_e2e::demo_documents(&db);
}
