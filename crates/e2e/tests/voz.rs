//! Hablarle al asistente. El micrófono es un archivo de audio y, salvo en la
//! última prueba, escribe lo dicho un programa de mentira.

use caudal_core::services::movements::{self, Filter};
use caudal_core::Db;
use caudal_e2e::{demo, http, App};
use std::path::{Path, PathBuf};

const FAKE: &str = env!("CARGO_BIN_EXE_agente-falso");

fn wav(path: &Path, sample: impl Fn(usize) -> f32) {
    let data: Vec<u8> = (0..16_000).flat_map(|i| ((sample(i) * 32_000.0) as i16).to_le_bytes()).collect();
    let mut out = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0data".to_vec();
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&data);
    std::fs::write(path, out).unwrap();
}

/// Una carpeta con audio, y un `whisper` que "escucha" lo que diga `dicho.txt`.
struct Studio(tempfile::TempDir);
impl Studio {
    fn new() -> Self {
        let studio = Self(tempfile::tempdir().unwrap());
        wav(&studio.path("voz.wav"), |i| (i as f32 * 0.17).sin() * if i < 8_000 { 0.05 } else { 0.3 });
        wav(&studio.path("mudo.wav"), |_| 0.0);
        let program = studio.path("whisper");
        let said = studio.path("dicho.txt");
        std::fs::write(&program, format!("#!/bin/sh\ncp '{}' \"$(dirname \"$1\")/audio.txt\"\n", said.display())).unwrap();
        std::fs::set_permissions(&program, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        studio
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }
    fn text(&self, name: &str) -> String {
        self.path(name).to_string_lossy().into_owned()
    }
    fn say(&self, app: &mut App, text: &str) {
        std::fs::write(self.path("dicho.txt"), format!(" {text}\n")).unwrap();
        app.click("Hablar").see("Te escucho").click("Listo");
    }
}

fn taxis(db: &Db) -> usize {
    movements::count(db, &Filter { query: Some("taxi del parque".into()), ..Default::default() }).unwrap()
}

#[test]
fn registra_un_gasto_y_lo_confirma_solo_hablando() {
    let studio = Studio::new();
    let env = [("CAUDAL_CLAUDE", FAKE.to_owned()), ("CAUDAL_WHISPER", studio.text("whisper")), ("CAUDAL_E2E_AUDIO", studio.text("voz.wav"))];
    let mut app = App::open_with(demo, &env.each_ref().map(|(k, v)| (*k, v.as_str())));
    let db = app.db();
    app.go("asistente");
    studio.say(&mut app, "Gasté 25 soles en taxi.");
    // Lo dicho se ve tal como se entendió.
    app.see("Gasté 25 soles en taxi.").see("Registrar gasto de S/ 25.00").see("Por confirmar");
    assert_eq!(taxis(&db), 0);
    studio.say(&mut app, "Sí, confirma.");
    app.see("Listo, hecho.");
    assert_eq!(taxis(&db), 1);
    studio.say(&mut app, "Deshazlo.");
    app.see("Listo, quedó como estaba.");
    assert_eq!(taxis(&db), 0);

    // Cancelar no envía nada, y el audio no se guarda.
    std::fs::write(studio.path("dicho.txt"), "Gasté 99 soles en taxi").unwrap();
    app.click("Hablar").see("Te escucho").click("Cancelar").see("Enviar").dont_see("Te escucho").dont_see("99");
    assert!(!app.data_dir().join("voz").join("dictado").exists());
    app.go("ajustes").see("Listo, con el whisper que ya tenías (modelo prueba)");
}

#[test]
fn un_microfono_olvidado_no_envia_nada_solo() {
    let studio = Studio::new();
    let open = |seconds: &str| {
        let env = [("CAUDAL_CLAUDE", FAKE.to_owned()), ("CAUDAL_WHISPER", studio.text("whisper")), ("CAUDAL_E2E_AUDIO", studio.text("voz.wav")), ("CAUDAL_E2E_VOZ_SEGUNDOS", seconds.to_owned())];
        App::open_with(demo, &env.each_ref().map(|(k, v)| (*k, v.as_str())))
    };
    std::fs::write(studio.path("dicho.txt"), "Gasté 25 soles en taxi.").unwrap();
    // Nadie tocó «Listo»: queda escrito, pero lo envía la persona.
    let mut app = open("1");
    app.go("asistente").click("Hablar").see("Dejé de escuchar").dont_see("Registrar gasto");
    assert_eq!(app.js("return document.querySelector('textarea').value"), "Gasté 25 soles en taxi.");
    app.click("Enviar").see("Registrar gasto de S/ 25.00");

    // Al salir de la conversación se apaga.
    let mut app = open("60");
    app.go("asistente").click("Hablar").see("Te escucho");
    app.go("movimientos").see("CAFE DEL PARQUE").go("asistente").see("Enviar").dont_see("Te escucho").dont_see("Gasté 25 soles");
}

#[test]
fn si_no_llega_sonido_dice_que_revisar() {
    let studio = Studio::new();
    let env = [("CAUDAL_CLAUDE", FAKE.to_owned()), ("CAUDAL_WHISPER", studio.text("whisper")), ("CAUDAL_E2E_AUDIO", studio.text("mudo.wav"))];
    let mut app = App::open_with(demo, &env.each_ref().map(|(k, v)| (*k, v.as_str())));
    app.go("asistente");
    studio.say(&mut app, "nada");
    app.see("No llega sonido del micrófono").see("Enviar");
}

#[test]
fn baja_el_modelo_solo_si_la_persona_quiere_y_comprueba_que_sea_el_correcto() {
    // sha256 de «modelo».
    let hash = "8cce676e2f83bf17677057a2ed35e199bb465755e22987c1cff8c9e8bcd1e480";
    let url = http::start(|_: &str, _: &[u8]| (200, "modelo".into()));
    let open = |hash: &str| App::open_with(demo, &[("CAUDAL_CLAUDE", FAKE), ("CAUDAL_E2E_MODELO", &format!("{url}/m#{hash}"))]);
    let model = |app: &App| app.data_dir().join("voz").join("ggml-small-q5_1.bin");

    let mut app = open("00");
    app.go("asistente").click("Hablar").see("bajar un modelo una sola vez (190 MB)").click("Ahora no").see("Enviar");
    app.click("Hablar").click("Bajar").see("La descarga llegó incompleta o cambiada");
    assert!(!model(&app).exists());

    let mut app = open(hash);
    app.go("ajustes").see("Falta bajar el modelo").click("Bajar el modelo de voz").see("Listo, con el modelo que bajó Caudal");
    assert!(model(&app).exists());
    app.click("Quitar el modelo de voz").see("Falta bajar el modelo");
    assert!(!model(&app).exists());
}

/// Con el modelo de verdad y un audio de verdad:
/// CAUDAL_VOZ_MODELO=ggml-small-q5_1.bin CAUDAL_VOZ_AUDIO=frase.wav CAUDAL_VOZ_DICE="25 soles" cargo test -p caudal-e2e --test voz -- --ignored
#[test]
#[ignore = "necesita el modelo de voz descargado y un audio"]
fn entiende_un_audio_de_verdad() {
    let given = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("falta {name}"));
    let mut app = App::open_with(demo, &[("CAUDAL_CLAUDE", FAKE), ("CAUDAL_E2E_AUDIO", &given("CAUDAL_VOZ_AUDIO"))]);
    std::fs::create_dir_all(app.data_dir().join("voz")).unwrap();
    std::fs::copy(given("CAUDAL_VOZ_MODELO"), app.data_dir().join("voz/ggml-small-q5_1.bin")).unwrap();
    app.go("asistente").click("Hablar").see("Te escucho").click("Listo").see("Escribiendo lo que dijiste").see(&given("CAUDAL_VOZ_DICE"));
}
