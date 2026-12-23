//! El marco de la app: abre, navega y recuerda cómo quedó el menú.

use caudal_e2e::App;

#[test]
fn abre_vacia_y_recorre_todas_las_secciones() {
    let mut app = App::open(|_| {});
    app.see("Resumen");
    for (section, title) in [
        ("movimientos", "Movimientos"),
        ("apartados", "Apartados"),
        ("impuestos", "Impuestos"),
        ("conexiones", "Conexiones"),
        ("reglas", "Categorías y reglas"),
        ("recurrentes", "Recurrentes"),
        ("asistente", "Asistente IA"),
        ("ajustes", "Ajustes"),
        ("resumen", "Resumen"),
    ] {
        app.go(section);
        let title = serde_json::json!(title);
        let js = format!("return document.querySelector('h1')?.textContent === {title}");
        let start = std::time::Instant::now();
        while app.js(&js) != serde_json::json!(true) {
            assert!(start.elapsed().as_secs() < 5, "{section} no abrió {title}\n{}", app.text());
        }
        assert_eq!(app.js("return document.querySelector('[role=alert]')?.textContent ?? null"), serde_json::Value::Null);
    }
}

#[test]
fn recuerda_el_menu_contraido() {
    let mut app = App::open(|_| {});
    app.click("Contraer menú").click("Expandir menú").click("Contraer menú");
    app.reopen();
    assert_eq!(app.js("return document.querySelector('.sidebar__collapsed') !== null"), true);
}
