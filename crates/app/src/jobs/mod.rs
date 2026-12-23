//! Trabajo que no debe frenar la ventana: leer PDF, sincronizar correos, tareas
//! de fondo. Cada uno corre en su propio hilo con su propia conexión a la base;
//! la interfaz se entera de los cambios por SQLite.

pub mod backup;
pub mod files;
pub mod mail;
pub mod upkeep;

use caudal_core::parsers::SystemDeps;
use caudal_core::Db;
use caudal_net::secrets::Secrets;
use std::future::Future;
use tokio::sync::{mpsc, oneshot};

/// Clave de los estados de cuenta: el documento de identidad de la persona.
const STATEMENT_SECRET: &str = "estados-de-cuenta";
/// Marca de que hay clave guardada: preguntarle al llavero al dibujar sería
/// lento y el sistema podría pedir permiso cada vez.
pub const HAS_STATEMENT_SECRET: &str = "statements.has_secret";

/// Corre `job` aparte. Devuelve lo que va informando y su resultado. Si nadie
/// espera ya el resultado, el trabajo se abandona en su próxima pausa.
pub fn start<P, T, Fut>(
    job: impl FnOnce(Db, mpsc::UnboundedSender<P>) -> Fut + Send + 'static,
) -> (mpsc::UnboundedReceiver<P>, oneshot::Receiver<Result<T, String>>)
where
    P: Send + 'static,
    T: Send + 'static,
    Fut: Future<Output = Result<T, String>>,
{
    let (progress, updates) = mpsc::unbounded_channel();
    let (mut done, result) = oneshot::channel();
    std::thread::spawn(move || {
        let run = || {
            let db = crate::paths::open_database()?;
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
            runtime.block_on(async {
                tokio::select! {
                    result = job(db, progress) => result,
                    () = done.closed() => Err("Cancelado".to_owned()),
                }
            })
        };
        let outcome = run();
        let _ = done.send(outcome);
    });
    (updates, result)
}

/// Como `start`, sin avance intermedio.
pub async fn run<T, Fut>(job: impl FnOnce(Db) -> Fut + Send + 'static) -> Result<T, String>
where
    T: Send + 'static,
    Fut: Future<Output = Result<T, String>>,
{
    let (_, result) = start(|db, _: mpsc::UnboundedSender<()>| job(db));
    result.await.unwrap_or_else(|_| Err("El trabajo se interrumpió".into()))
}

/// `pdftotext` y la clave guardada, para los parsers.
fn parser_deps() -> SystemDeps<impl Fn(&str) -> Option<String>> {
    SystemDeps::new(|_| statement_secret())
}

pub fn statement_secret() -> Option<String> {
    Secrets::from_env().get(STATEMENT_SECRET).ok().flatten()
}

/// Vacío la borra.
pub fn set_statement_secret(db: &Db, value: &str) -> Result<(), String> {
    let (secrets, value) = (Secrets::from_env(), value.trim());
    let result = if value.is_empty() { secrets.delete(STATEMENT_SECRET) } else { secrets.set(STATEMENT_SECRET, value) };
    result.map_err(|e| e.to_string())?;
    db.set_setting(HAS_STATEMENT_SECRET, &!value.is_empty()).map_err(|e| e.to_string())
}
