//! Puente para las pruebas e2e. Por un socket Unix recibe una orden por línea:
//! un texto JSON es JavaScript que se evalúa en la ventana real, y
//! `{"snapshot": "/ruta.tiff"}` guarda una captura, `{"menu": "nuevo"}` elige
//! una entrada del menú y `{"size": [1000, 700]}` cambia el tamaño de la ventana.
//! WKWebView no ofrece WebDriver en macOS, así que esta es la forma de probar la
//! app de verdad.

use dioxus::prelude::*;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

/// `CAUDAL_E2E_NOW` fija la hora: hay pantallas que dependen del calendario.
pub fn fix_clock(db: caudal_core::Db) -> caudal_core::Db {
    match std::env::var("CAUDAL_E2E_NOW").ok().and_then(|s| caudal_core::dates::from_iso(&s)) {
        Some(now) => db.with_clock(move || now),
        None => db,
    }
}

/// La última entrada del menú que eligió una prueba, numerada para poder repetirla.
static CHOSEN: GlobalSignal<(u32, String)> = Signal::global(Default::default);

/// Lo que elige una prueba hace lo mismo que un clic en el menú.
pub fn use_menu(mut choose: impl FnMut(&str) + 'static) {
    use_effect(move || {
        let (n, id) = CHOSEN();
        if n > 0 {
            choose(&id);
        }
    });
}

fn act(order: &Value) -> Option<()> {
    if let Some(id) = order.get("menu") {
        let mut chosen = CHOSEN.write();
        *chosen = (chosen.0 + 1, id.as_str()?.to_owned());
        return Some(());
    }
    let size = order.get("size")?;
    let size = dioxus::desktop::LogicalSize::new(size[0].as_f64()?, size[1].as_f64()?);
    dioxus::desktop::window().set_inner_size(size);
    Some(())
}

type Request = (Value, oneshot::Sender<Value>);

pub fn use_bridge() {
    use_future(|| async move {
        let Ok(path) = std::env::var("CAUDAL_E2E_SOCKET") else {
            return;
        };
        let (tx, mut rx) = mpsc::unbounded_channel::<Request>();
        tokio::spawn(serve(path, tx));
        while let Some((order, reply)) = rx.recv().await {
            let result = match (&order, order.get("snapshot").and_then(Value::as_str)) {
                (Value::String(js), _) => evaluate(js).await,
                (_, Some(path)) => snapshot(path).await.map(|()| Value::Null),
                _ => act(&order).map(|()| Value::Null).ok_or_else(|| "orden desconocida".to_owned()),
            };
            let _ = reply.send(match result {
                Ok(v) => json!({ "ok": v }),
                Err(e) => json!({ "err": e }),
            });
        }
    });
}

/// Directo al motor: el `eval` de Dioxus a veces suelta el resultado antes de
/// entregarlo. El script debe terminar en una expresión que sea un objeto.
async fn evaluate(js: &str) -> Result<Value, String> {
    let (tx, rx) = oneshot::channel();
    let tx = std::sync::Mutex::new(Some(tx));
    dioxus::desktop::window()
        .webview
        .evaluate_script_with_callback(js, move |json| {
            if let Some(tx) = tx.lock().ok().and_then(|mut t| t.take()) {
                let _ = tx.send(json);
            }
        })
        .map_err(|e| e.to_string())?;
    let json = rx.await.map_err(|e| e.to_string())?;
    serde_json::from_str(&json).map_err(|_| format!("respuesta inesperada: {json}"))
}

#[cfg(target_os = "macos")]
async fn snapshot(path: &str) -> Result<(), String> {
    use dioxus::desktop::wry::WebViewExtMacOS;
    use objc2_app_kit::NSImage;
    use objc2_foundation::NSError;

    let (tx, rx) = oneshot::channel();
    let tx = std::cell::Cell::new(Some(tx));
    let done = block2::RcBlock::new(move |image: *mut NSImage, _: *mut NSError| {
        // SAFETY: WebKit entrega un NSImage válido durante la llamada, o nulo si falló.
        let bytes = unsafe { image.as_ref() }.and_then(|i| i.TIFFRepresentation()).map(|d| d.to_vec());
        if let Some(tx) = tx.take() {
            let _ = tx.send(bytes);
        }
    });
    let view = dioxus::desktop::window().webview.webview();
    // SAFETY: estamos en el hilo principal, donde vive la ventana.
    unsafe { view.takeSnapshotWithConfiguration_completionHandler(None, &done) };
    let bytes = rx.await.ok().flatten().ok_or("WebKit no dio la captura")?;
    std::fs::write(path, bytes).map_err(|e| e.to_string())
}

#[cfg(not(target_os = "macos"))]
async fn snapshot(_: &str) -> Result<(), String> {
    Err("las capturas solo funcionan en macOS".to_owned())
}

async fn serve(path: String, tx: mpsc::UnboundedSender<Request>) {
    let _ = std::fs::remove_file(&path);
    let listener = tokio::net::UnixListener::bind(&path).expect("socket e2e");
    while let Ok((stream, _)) = listener.accept().await {
        let (read, mut write) = stream.into_split();
        let mut lines = BufReader::new(read).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let Ok(order) = serde_json::from_str(&line) else { break };
            let (otx, orx) = oneshot::channel();
            if tx.send((order, otx)).is_err() {
                return;
            }
            let Ok(value) = orx.await else { return };
            if write.write_all(format!("{value}\n").as_bytes()).await.is_err() {
                break;
            }
        }
    }
}
