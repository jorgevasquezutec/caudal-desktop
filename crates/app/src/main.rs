//! Caudal: la app de escritorio y, con `caudal mcp`, el servidor para agentes.

// Sin esto Windows abre una consola junto a la ventana.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod alerts;
#[cfg(feature = "e2e")]
mod e2e_bridge;
mod import_web;
mod jobs;
mod opener;
mod paths;
mod ui;

use caudal_mcp::Mode;
use std::process::ExitCode;

const HELP: &str = "Caudal: finanzas personales en tu computadora

  caudal                      abre la aplicación
  caudal mcp                  servidor MCP para tu agente (Claude Code, Codex, Antigravity...)
  caudal mcp --solo-lectura   lo mismo, sin leer documentos ni dejar propuestas
  caudal importar-web <respaldo> [--correo tu@correo.com]
                              trae tus cuentas desde un respaldo de la versión web

Los datos viven en una sola carpeta; con CAUDAL_DATA_DIR puedes elegir otra.";

/// Un programa con ventana no escribe en la terminal que lo abrió, salvo que se una a ella.
#[cfg(windows)]
fn join_terminal() {
    use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
    // SAFETY: no recibe punteros. Si nadie lo abrió desde una terminal, falla y no pasa nada.
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
}

/// Windows 10 puede no traer WebView2. Sin consola, el error no lo vería nadie.
#[cfg(windows)]
fn has_webview() -> bool {
    let found = dioxus::desktop::wry::webview_version().is_ok();
    if !found {
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title("Caudal")
            .set_description(
                "Falta WebView2, el componente de Microsoft que dibuja la ventana.\n\n\
                 Instálalo desde https://developer.microsoft.com/microsoft-edge/webview2 y vuelve a abrir Caudal.",
            )
            .show();
    }
    found
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(windows)]
    if !args.is_empty() {
        join_terminal();
    }
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["mcp"] => mcp(Mode::Propose),
        ["mcp", "--solo-lectura"] => mcp(Mode::ReadOnly),
        // Interno: así lanza el chat a su agente.
        ["mcp", "--conversacion", turn] => mcp(Mode::Chat((*turn).to_owned())),
        ["importar-web", path] => import(path, None),
        ["importar-web", path, "--correo", email] => import(path, Some(email)),
        ["--version"] => {
            println!("caudal {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        ["--help" | "-h" | "help"] => {
            println!("{HELP}");
            ExitCode::SUCCESS
        }
        ["mcp" | "importar-web", ..] => {
            eprintln!("{HELP}");
            ExitCode::from(2)
        }
        // El sistema puede pasar argumentos propios al abrir una app.
        _ => {
            #[cfg(windows)]
            if !has_webview() {
                return ExitCode::FAILURE;
            }
            ui::launch();
            ExitCode::SUCCESS
        }
    }
}

fn import(path: &str, email: Option<&str>) -> ExitCode {
    match import_web::run(path, email) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("caudal importar-web: {e}");
            ExitCode::FAILURE
        }
    }
}

fn mcp(mode: Mode) -> ExitCode {
    let served = paths::open_database().map_err(Into::into).and_then(|db| {
        let runtime = tokio::runtime::Runtime::new()?;
        let options = caudal_mcp::Options { db, data_dir: paths::data_dir(), mode };
        let result = runtime.block_on(caudal_mcp::serve(options));
        // La lectura de la entrada estándar no se puede cancelar: no hay que esperarla.
        runtime.shutdown_background();
        result
    });
    match served {
        Ok(()) => ExitCode::SUCCESS,
        // La salida estándar es del protocolo: los errores van por la otra.
        Err(e) => {
            eprintln!("caudal mcp: {e}");
            ExitCode::FAILURE
        }
    }
}
