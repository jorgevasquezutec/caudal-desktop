//! El marco de la app: abre, navega y recuerda cómo quedó el menú.

use caudal_e2e::App;

#[test]
fn abre_vacia_y_recorre_todas_las_secciones() {
    let mut app = App::open(|_| {});
    app.see("Resumen");
    for (section, title) in [
        ("movimientos", "Movimientos"),
        ("apartados", "Apartados"),
        ("por-revisar", "Por revisar"),
        ("por-cobrar", "Por cobrar"),
        ("personas", "Personas"),
        ("impuestos", "Pagos a cuenta"),
        ("deducciones", "Deducción 3 UIT"),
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

#[test]
fn el_menu_hace_lo_que_dice() {
    let mut app = App::open(caudal_e2e::demo);
    app.see("Resumen").menu("mes-anterior").see("Este mes Ver todos los meses");
    let last = caudal_core::dates::Period::of_date(app.db().today()).shift(-1).label();
    app.see(&last).menu("este-mes").dont_see(&last);

    // Se puede anotar algo desde cualquier pantalla, sin salir de ella.
    app.menu("personas").see("A quién le envías dinero").menu("nuevo").see("Nuevo movimiento").see("Banco o cuenta");
    // Con un formulario abierto, el menú no cambia lo de atrás.
    app.menu("ajustes").fill("Monto", "12").fill("Comercio", "KIOSKO").click("Guardar").see("Movimiento guardado");
    app.wait("sigue en Personas", "document.querySelector('h1').textContent === 'Personas'");

    app.menu("movimientos").see("KIOSKO").menu("buscar");
    app.wait("el cursor queda en la búsqueda", "document.activeElement.closest('#buscar-movimientos')");
    app.menu("barra").wait("se esconde la barra lateral", "document.querySelector('.sidebar__collapsed')");
}

#[test]
fn recuerda_el_tamano_de_la_ventana() {
    let mut app = App::open(|_| {});
    let width = |app: &mut App| app.js("return innerWidth").as_i64().unwrap();
    app.see("Resumen").resize(1010, 700);
    std::thread::sleep(std::time::Duration::from_millis(1_500));
    assert_eq!(width(&mut app), 1010);
    app.reopen();
    app.see("Resumen");
    assert_eq!(width(&mut app), 1010);
}
