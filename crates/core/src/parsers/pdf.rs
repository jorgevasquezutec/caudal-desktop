//! Texto de un PDF con `pdftotext` (poppler).
//!
//! La clave del PDF suele ser el DNI: nunca aparece en un error ni en un log, y no
//! se le pasa a `pdftotext`, porque los argumentos de un programa los ve cualquier
//! otro. Caudal abre el PDF y le entrega el contenido por la entrada estándar.

use super::ParserDeps;
use lopdf::encryption::DecryptionError;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const NOT_INSTALLED: &str = "Falta pdftotext, el programa que lee los PDF. Instálalo con \"brew install poppler\" \
     (macOS) o \"sudo apt install poppler-utils\" (Linux), o agrega Poppler al PATH (Windows), y vuelve a intentar.";
const MISSING_PASSWORD: &str = "El PDF está protegido y falta la clave para abrirlo";
const WRONG_PASSWORD: &str = "Contraseña incorrecta: esa clave no abre el PDF";
const UNREADABLE: &str = "No se pudo leer el PDF";
const TOO_BIG: &str = "El PDF es demasiado grande para leerlo";
const TOO_SLOW: &str = "El PDF tardó demasiado en leerse";

/// Un PDF malicioso puede expandirse sin fin o no terminar nunca.
const MAX_TEXT: u64 = 20 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(30);

/// Los parsers conectados al sistema: `pdftotext` y las claves que guarda la app.
pub struct SystemDeps<F> {
    secret: F,
}

impl<F: Fn(&str) -> Option<String>> SystemDeps<F> {
    /// `secret` recibe "io" o "scotiabank" y devuelve la clave de esos PDF, o varias
    /// separadas por espacios.
    pub fn new(secret: F) -> Self {
        Self { secret }
    }
}

impl<F: Fn(&str) -> Option<String>> ParserDeps for SystemDeps<F> {
    fn pdf_layout(&self, pdf: &[u8], password: Option<&str>) -> Result<String, String> {
        let program = find_pdftotext();
        let open = |key| extract(program.as_deref(), pdf, &["-layout"], key, TIMEOUT);
        let mut keys = password.unwrap_or_default().split_whitespace();
        let mut result = open(keys.next());
        // Cada banco puede usar otra clave.
        for key in keys {
            if !matches!(&result, Err(e) if e == WRONG_PASSWORD) {
                break;
            }
            result = open(Some(key));
        }
        result
    }
    fn pdf_raw_first_page(&self, pdf: &[u8]) -> Result<String, String> {
        extract(find_pdftotext().as_deref(), pdf, &["-f", "1", "-l", "1", "-raw"], None, TIMEOUT)
    }
    fn statement_secret(&self, provider: &str) -> Option<String> {
        (self.secret)(provider)
    }
}

/// El que viene con la app; si no, el del PATH o el de los lugares habituales: una
/// app abierta desde Finder no hereda el PATH de la shell.
fn find_pdftotext() -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let program = std::env::current_exe().and_then(|p| p.canonicalize()).unwrap_or_default();
    find_in(bundled(&program).into_iter().chain(std::env::split_paths(&path)).chain(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"].map(PathBuf::from)))
}

/// En `Caudal.app`, los programas de apoyo van en `Contents/Helpers`.
fn bundled(program: &Path) -> Option<PathBuf> {
    let folder = program.parent()?;
    folder.ends_with("Contents/MacOS").then(|| folder.with_file_name("Helpers"))
}

fn find_in(dirs: impl Iterator<Item = PathBuf>) -> Option<PathBuf> {
    let name = format!("pdftotext{}", std::env::consts::EXE_SUFFIX);
    dirs.filter(|d| d.is_absolute()).map(|d| d.join(&name)).find(|p| p.is_file())
}

/// El mismo PDF sin clave. `None` si no la tenía, o si está protegido de una forma
/// que solo `pdftotext` sabe abrir.
fn unlock(pdf: &[u8], password: &str) -> Result<Option<Vec<u8>>, String> {
    let Ok(mut doc) = lopdf::Document::load_mem(pdf) else { return Ok(None) };
    if !doc.is_encrypted() {
        return Ok(None);
    }
    match doc.decrypt(password) {
        Ok(()) => {}
        Err(lopdf::Error::Decryption(DecryptionError::IncorrectPassword)) => return Err(WRONG_PASSWORD.into()),
        Err(_) => return Ok(None),
    }
    let mut open = vec![];
    Ok(doc.save_to(&mut open).is_ok().then_some(open))
}

fn extract(
    program: Option<&Path>,
    pdf: &[u8],
    options: &[&str],
    password: Option<&str>,
    timeout: Duration,
) -> Result<String, String> {
    let program = program.ok_or(NOT_INSTALLED)?;
    if let Some(open) = password.map(|p| unlock(pdf, p)).transpose()?.flatten() {
        // Si así no se deja leer, queda el camino de siempre.
        if let Ok(text) = read(program, options, None, Input::Memory(open), timeout) {
            return Ok(text);
        }
    }
    // `tempfile` crea el archivo con permisos 0600 y lo borra al salir de aquí, falle o no.
    let mut file = tempfile::Builder::new()
        .prefix("caudal-")
        .suffix(".pdf")
        .tempfile()
        .map_err(|_| "No se pudo crear el archivo temporal para leer el PDF")?;
    file.write_all(pdf).and_then(|()| file.flush()).map_err(|_| UNREADABLE)?;
    read(program, options, password, Input::File(file.path()), timeout)
}

enum Input<'a> {
    File(&'a Path),
    Memory(Vec<u8>),
}

fn read(program: &Path, options: &[&str], password: Option<&str>, pdf: Input<'_>, timeout: Duration) -> Result<String, String> {
    let mut command = Command::new(program);
    command.args(options).args(["-enc", "UTF-8", "-eol", "unix"]);
    // CREATE_NO_WINDOW: sin esto parpadea una consola por cada PDF.
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000);
    if let Some(password) = password {
        command.args(["-upw", password]);
    }
    let content = match pdf {
        Input::File(path) => {
            command.arg(path);
            None
        }
        Input::Memory(content) => {
            command.arg("-");
            Some(content)
        }
    };
    command.arg("-");

    // El detalle de estos errores no se muestra: podría arrastrar los argumentos.
    let (status, text, errors) = run(&mut command, content, timeout).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => NOT_INSTALLED,
        io::ErrorKind::TimedOut => TOO_SLOW,
        _ => UNREADABLE,
    })?;
    if text.len() as u64 > MAX_TEXT {
        return Err(TOO_BIG.into());
    }
    if status.success() {
        return Ok(String::from_utf8_lossy(&text).into_owned());
    }
    let locked = String::from_utf8_lossy(&errors).to_lowercase().contains("incorrect password");
    Err(match (locked, password) {
        (true, None) => MISSING_PASSWORD,
        (true, Some(_)) => WRONG_PASSWORD,
        _ => UNREADABLE,
    }
    .into())
}

/// Ejecuta con tope de tiempo y de salida. Devuelve estado, salida y errores.
fn run(command: &mut Command, input: Option<Vec<u8>>, timeout: Duration) -> io::Result<(ExitStatus, Vec<u8>, Vec<u8>)> {
    let stdin = if input.is_some() { Stdio::piped() } else { Stdio::null() };
    let mut child = command.stdin(stdin).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    if let (Some(input), Some(mut stdin)) = (input, child.stdin.take()) {
        // Aparte: si no lo lee entero, su estado de salida ya lo dice.
        thread::spawn(move || stdin.write_all(&input));
    }
    let stdout = child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?;
    let mut stderr = child.stderr.take().ok_or(io::ErrorKind::BrokenPipe)?;
    // Al pasar el tope se cierra la tubería y el programa termina solo.
    let text = thread::spawn(move || read_up_to(stdout, MAX_TEXT + 1));
    let errors = thread::spawn(move || {
        let head = read_up_to(&mut stderr, 64 * 1024);
        // Un PDF con muchas advertencias bloquearía al programa si nadie las lee.
        let _ = io::copy(&mut stderr, &mut io::sink());
        head
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::ErrorKind::TimedOut.into());
        }
        thread::sleep(Duration::from_millis(10));
    };
    Ok((status, text.join().unwrap_or_default(), errors.join().unwrap_or_default()))
}

fn read_up_to(source: impl Read, max: u64) -> Vec<u8> {
    let mut out = Vec::new();
    // Si la lectura se corta, el estado de salida del programa ya lo dice.
    let _ = source.take(max).read_to_end(&mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOCKED: &[u8] = include_bytes!("../../tests/fixtures/encrypted-sample.pdf");

    /// Las pruebas con PDF de verdad necesitan poppler; sin él se avisa y se omiten.
    fn deps() -> Option<impl ParserDeps> {
        if find_pdftotext().is_none() {
            eprintln!("OMITIDA: instala poppler (pdftotext) para correr esta prueba");
            return None;
        }
        Some(SystemDeps::new(|_: &str| None))
    }

    #[test]
    fn abre_un_pdf_protegido_y_conserva_la_disposicion() {
        let Some(deps) = deps() else { return };
        let text = deps.pdf_layout(LOCKED, Some("12345678")).unwrap();
        assert!(text.contains("Línea de prueba"), "{text}");
        assert!(text.contains("Monto: S/ 10.00"), "{text}");
        assert!(text.lines().any(|l| l.contains("FECHA  ") && l.contains("SOLES  ") && l.contains("DÓLARES")), "{text}");
    }

    #[test]
    fn prueba_cada_clave_guardada() {
        let Some(deps) = deps() else { return };
        assert!(deps.pdf_layout(LOCKED, Some("otra-clave 12345678")).unwrap().contains("Línea de prueba"));
        assert_eq!(deps.pdf_layout(LOCKED, Some("otra-clave tampoco")).unwrap_err(), WRONG_PASSWORD);
    }

    #[test]
    fn abre_el_pdf_sin_decirle_la_clave_a_nadie() {
        let open = unlock(LOCKED, "12345678").unwrap().unwrap();
        assert!(!lopdf::Document::load_mem(&open).unwrap().is_encrypted());
        assert_eq!(unlock(LOCKED, "otra-clave").unwrap_err(), WRONG_PASSWORD);
        assert_eq!(unlock(&open, "12345678"), Ok(None), "sin clave se lee tal cual");
        assert_eq!(unlock(b"esto no es un pdf", "12345678"), Ok(None));
    }

    #[test]
    fn distingue_clave_incorrecta_de_clave_faltante() {
        let Some(deps) = deps() else { return };
        assert_eq!(deps.pdf_layout(LOCKED, Some("otra-clave")).unwrap_err(), WRONG_PASSWORD);
        assert_eq!(deps.pdf_layout(LOCKED, None).unwrap_err(), MISSING_PASSWORD);
        assert_eq!(deps.pdf_raw_first_page(LOCKED).unwrap_err(), MISSING_PASSWORD);
    }

    #[test]
    fn un_archivo_que_no_es_pdf_da_un_error_claro() {
        let Some(deps) = deps() else { return };
        assert_eq!(deps.pdf_layout(b"esto no es un pdf", Some("clave")).unwrap_err(), UNREADABLE);
        assert_eq!(deps.pdf_layout(b"", None).unwrap_err(), UNREADABLE);
    }

    #[test]
    fn sin_pdftotext_dice_como_instalarlo() {
        let empty = tempfile::tempdir().unwrap();
        assert_eq!(find_in([empty.path().to_owned(), PathBuf::from("relativa")].into_iter()), None);
        let missing = extract(None, b"x", &[], Some("clave"), TIMEOUT).unwrap_err();
        assert!(missing.contains("brew install poppler"), "{missing}");
        let gone = extract(Some(&empty.path().join("pdftotext")), b"x", &[], Some("clave"), TIMEOUT).unwrap_err();
        assert_eq!(gone, NOT_INSTALLED);
    }

    #[test]
    fn pide_la_clave_a_quien_la_guarda() {
        let deps = SystemDeps::new(|provider: &str| (provider == "io").then(|| "12345678".to_owned()));
        assert_eq!(deps.statement_secret("io").as_deref(), Some("12345678"));
        assert_eq!(deps.statement_secret("scotiabank"), None);
    }

    #[cfg(unix)]
    mod con_un_pdftotext_falso {
        use super::*;

        fn fake(script: &str) -> (tempfile::TempDir, PathBuf) {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("pdftotext");
            // Lo escribe otro proceso. Si lo abriera este, un programa lanzado a la vez
            // por otra prueba heredaría el archivo abierto y Linux no dejaría ejecutarlo.
            let write = r#"printf '#!/bin/sh\n%s\n' "$2" > "$1" && chmod 700 "$1""#;
            let status = Command::new("/bin/sh").args(["-c", write, "sh"]).arg(&path).arg(script).status();
            assert!(status.unwrap().success());
            assert_eq!(find_in([dir.path().to_owned()].into_iter()).as_deref(), Some(path.as_path()));
            (dir, path)
        }

        #[test]
        fn la_clave_no_llega_a_los_argumentos() {
            let (_dir, program) = fake("printf '%s\\n' \"$@\"");
            let text = extract(Some(&program), LOCKED, &["-layout"], Some("12345678"), TIMEOUT).unwrap();
            assert_eq!(text.lines().collect::<Vec<_>>(), ["-layout", "-enc", "UTF-8", "-eol", "unix", "-", "-"]);
        }

        #[test]
        fn lo_que_no_se_pudo_abrir_se_le_pasa_sin_usar_una_shell() {
            let (_dir, program) = fake("printf '%s\\n' \"$@\"");
            let text = extract(Some(&program), b"x", &["-layout"], Some("pw'; rm -rf /"), TIMEOUT).unwrap();
            let args: Vec<_> = text.lines().collect();
            assert_eq!(args[..7], ["-layout", "-enc", "UTF-8", "-eol", "unix", "-upw", "pw'; rm -rf /"]);
            assert_eq!(args[8], "-");
            assert!(!Path::new(args[7]).exists(), "el temporal debe borrarse");
        }

        #[test]
        fn el_temporal_solo_lo_lee_el_usuario() {
            let (_dir, program) = fake("ls -l \"$5\"");
            let listing = extract(Some(&program), b"x", &[], None, TIMEOUT).unwrap();
            assert!(listing.starts_with("-rw-------"), "{listing}");
        }

        #[test]
        fn un_fallo_no_revela_la_clave_y_borra_el_temporal() {
            let (dir, program) = fake("echo \"$8\" > \"$(dirname \"$0\")/ruta\"; echo \"fallo con $*\" >&2; exit 1");
            let err = extract(Some(&program), b"x", &["-layout"], Some("clave-secreta"), TIMEOUT).unwrap_err();
            assert_eq!(err, UNREADABLE);
            let used = std::fs::read_to_string(dir.path().join("ruta")).unwrap();
            assert!(used.trim().ends_with(".pdf") && !Path::new(used.trim()).exists(), "{used}");
            let nul = extract(Some(&program), b"x", &[], Some("clave\0secreta"), TIMEOUT).unwrap_err();
            assert_eq!(nul, UNREADABLE);
        }

        #[test]
        fn un_pdf_que_no_termina_se_corta() {
            let (_dir, program) = fake("exec sleep 30");
            let start = Instant::now();
            let err = extract(Some(&program), b"x", &[], None, Duration::from_millis(200)).unwrap_err();
            assert_eq!(err, TOO_SLOW);
            assert!(start.elapsed() < Duration::from_secs(10));
        }

        #[test]
        fn un_pdf_que_se_expande_sin_fin_se_corta() {
            let (_dir, program) = fake("exec yes aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
            assert_eq!(extract(Some(&program), b"x", &[], None, TIMEOUT).unwrap_err(), TOO_BIG);
        }

        #[test]
        fn muchas_advertencias_no_bloquean_la_lectura() {
            let (_dir, program) = fake("head -c 400000 /dev/zero >&2; echo listo");
            assert_eq!(extract(Some(&program), b"x", &[], None, TIMEOUT).unwrap(), "listo\n");
        }
    }

    #[test]
    fn la_app_usa_primero_el_que_trae() {
        let inside = bundled(Path::new("/Applications/Caudal.app/Contents/MacOS/caudal"));
        assert_eq!(inside, Some(PathBuf::from("/Applications/Caudal.app/Contents/Helpers")));
        assert_eq!(bundled(Path::new("/usr/bin/caudal")), None);
    }
}
