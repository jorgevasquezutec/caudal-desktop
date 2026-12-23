//! La ventana: su tamaño, que se recuerda de una vez a otra, y su marco.

use crate::paths;
use dioxus::desktop::tao::event::{Event, WindowEvent};
use dioxus::desktop::{use_wry_event_handler, window, LogicalSize, WindowBuilder};
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::Duration;

const MIN: (f64, f64) = (960.0, 600.0);

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
struct Size {
    width: f64,
    height: f64,
    maximized: bool,
}

fn file() -> PathBuf {
    paths::data_dir().join("ventana.json")
}

fn saved() -> Size {
    let read = std::fs::read(file()).ok().and_then(|bytes| serde_json::from_slice::<Size>(&bytes).ok());
    let size = read.unwrap_or(Size { width: 1280.0, height: 820.0, maximized: false });
    Size { width: size.width.max(MIN.0), height: size.height.max(MIN.1), ..size }
}

pub fn builder() -> WindowBuilder {
    let size = saved();
    let window = WindowBuilder::new()
        .with_title("Caudal")
        .with_inner_size(LogicalSize::new(size.width, size.height))
        .with_min_inner_size(LogicalSize::new(MIN.0, MIN.1))
        .with_maximized(size.maximized);
    #[cfg(target_os = "macos")]
    let window = {
        use dioxus::desktop::tao::platform::macos::WindowBuilderExtMacOS;
        use dioxus::desktop::LogicalPosition;
        // La barra lateral y la de herramientas llegan al borde, como en Mail o Notas.
        window
            .with_titlebar_transparent(true)
            .with_title_hidden(true)
            .with_fullsize_content_view(true)
            .with_traffic_light_inset(LogicalPosition::new(16.0, 18.0))
    };
    window
}

/// Anota el tamaño un momento después de cambiarlo. No al cerrar: «Salir» en
/// macOS termina el programa sin avisar a la ventana.
pub fn use_remember_size() {
    let mut turn = use_hook(|| CopyValue::new(0_u32));
    let mut last = use_hook(|| CopyValue::new(saved()));
    use_wry_event_handler(move |event, _| {
        if !matches!(event, Event::WindowEvent { event: WindowEvent::Resized(_), .. }) {
            return;
        }
        *turn.write() += 1;
        let mine = *turn.read();
        spawn(async move {
            tokio::time::sleep(Duration::from_millis(600)).await;
            if *turn.peek() != mine {
                return;
            }
            let window = window();
            let maximized = window.is_maximized() || window.fullscreen().is_some();
            let inner = window.inner_size().to_logical::<f64>(window.scale_factor());
            // Ampliada, se guarda el tamaño al que vuelve.
            let before = *last.peek();
            let size = if maximized { Size { maximized, ..before } } else { Size { width: inner.width, height: inner.height, maximized } };
            if size != before {
                last.set(size);
                let _ = serde_json::to_vec(&size).map(|bytes| std::fs::write(file(), bytes));
            }
        });
    });
}

/// La parte libre de una barra: arrastrarla mueve la ventana. Solo en macOS, que
/// es donde la app dibuja hasta el borde.
#[component]
pub fn Grip() -> Element {
    if !cfg!(target_os = "macos") {
        return rsx! {};
    }
    rsx! {
        div {
            class: "screen__grip",
            onmousedown: move |_| window().drag(),
            ondoubleclick: move |_| window().toggle_maximized(),
        }
    }
}
