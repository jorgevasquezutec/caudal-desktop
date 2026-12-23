//! Avisos del sistema: llegan aunque la ventana esté detrás de otras.

/// `false` si el sistema no lo mostró: se intenta de nuevo en la próxima ronda.
pub fn send(title: &str, body: &str) -> bool {
    // Las pruebas no molestan a nadie: anotan qué se habría avisado.
    #[cfg(feature = "e2e")]
    return std::fs::write(crate::paths::data_dir().join("aviso.txt"), format!("{title}\n{body}")).is_ok();
    // Sin esto macOS los firmaría como Finder. Falla si se abre sin empaquetar: ahí no hay avisos.
    #[cfg(all(target_os = "macos", not(feature = "e2e")))]
    {
        static OURS: std::sync::LazyLock<bool> =
            std::sync::LazyLock::new(|| notify_rust::set_application("app.caudal.escritorio").is_ok());
        if !*OURS {
            return false;
        }
    }
    #[cfg(not(feature = "e2e"))]
    notify_rust::Notification::new().appname("Caudal").summary(title).body(body).show().is_ok()
}
