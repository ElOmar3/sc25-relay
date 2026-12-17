use sc25_host::FriendlyError;

/// Supported UI languages for SC25 Host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    Es,
    En,
}

/// All user-facing UI strings, guaranteed free of technical jargon.
pub struct Strings {
    pub app_title: &'static str,
    pub status_scanning: &'static str,
    pub status_connecting: &'static str,
    pub status_active: &'static str,
    pub status_error: &'static str,
    pub status_stopped: &'static str,
    pub scanning_title: &'static str,
    pub scanning_step1: &'static str,
    pub scanning_step2: &'static str,
    pub scanning_note: &'static str,
    pub world_closed_notice: &'static str,
    pub connecting_title: &'static str,
    pub connecting_body: &'static str,
    pub address_section: &'static str,
    pub address_hint: &'static str,
    pub copy_button: &'static str,
    pub copied_button: &'static str,
    pub world_section: &'static str,
    pub default_world_name: &'static str,
    pub host_label: &'static str,
    pub players_label: &'static str,
    pub connected_friends_label: &'static str,
    pub password_yes: &'static str,
    pub password_no: &'static str,
    pub visibility_title: &'static str,
    pub visibility_subtitle: &'static str,
    pub visibility_private_badge: &'static str,
    pub visibility_public_badge: &'static str,
    pub share_password_title: &'static str,
    pub share_password_hint: &'static str,
    pub share_password_apply: &'static str,
    pub share_password_warning: &'static str,
    pub share_password_synced: &'static str,
    pub stop_and_close: &'static str,
    pub closing_label: &'static str,
    pub retry_button: &'static str,
    pub web_link_label: &'static str,
    pub err_no_internet_title: &'static str,
    pub err_no_internet_body: &'static str,
    pub err_unavailable_title: &'static str,
    pub err_unavailable_body: &'static str,
    pub err_world_closed_title: &'static str,
    pub err_world_closed_body: &'static str,
    pub err_config_title: &'static str,
    pub err_config_body: &'static str,
}

impl Strings {
    pub const fn for_lang(lang: Language) -> &'static Self {
        match lang {
            Language::Es => &ES,
            Language::En => &EN,
        }
    }

    pub const fn error_copy(&self, err: FriendlyError) -> (&'static str, &'static str) {
        match err {
            FriendlyError::NoInternet => (self.err_no_internet_title, self.err_no_internet_body),
            FriendlyError::ServiceUnavailable => {
                (self.err_unavailable_title, self.err_unavailable_body)
            }
            FriendlyError::WorldClosed => (self.err_world_closed_title, self.err_world_closed_body),
            FriendlyError::InvalidConfig => (self.err_config_title, self.err_config_body),
        }
    }
}

const ES: Strings = Strings {
    app_title: "SC25 Host",
    status_scanning: "Buscando tu mundo",
    status_connecting: "Conectando",
    status_active: "Tu mundo está en línea",
    status_error: "Sin conexión",
    status_stopped: "Cerrando",
    scanning_title: "Abre tu mundo para empezar",
    scanning_step1: "Abre Survivalcraft 2.5 y entra a tu mundo con el multijugador activado.",
    scanning_step2: "Espera aquí unos segundos: lo detectaremos automáticamente.",
    scanning_note:
        "Deja la ventana del juego abierta (no la minimices) para que Windows no pause tu mundo.",
    world_closed_notice:
        "Tu mundo se cerró. Abre uno nuevo en Survivalcraft 2.5 y volverás a estar en línea automáticamente.",
    connecting_title: "¡Mundo encontrado!",
    connecting_body: "Preparando la dirección para tus amigos. Esto solo toma unos segundos...",
    address_section: "DIRECCIÓN PARA TUS AMIGOS",
    address_hint: "Pégala en Join Game → Server Address",
    copy_button: "Copiar dirección",
    copied_button: "¡Dirección copiada!",
    world_section: "TU MUNDO",
    default_world_name: "Mi mundo",
    host_label: "Anfitrión",
    players_label: "Jugadores",
    connected_friends_label: "Jugadores conectados",
    password_yes: "Con contraseña",
    password_no: "Sin contraseña",
    visibility_title: "Mostrar en la lista pública",
    visibility_subtitle: "Aparecerá en sc25-web.pages.dev para que otros puedan unirse.",
    visibility_private_badge: "Solo por invitación",
    visibility_public_badge: "En la lista pública",
    share_password_title: "Compartir contraseña en la lista pública",
    share_password_hint: "Escribe la contraseña",
    share_password_apply: "Aplicar",
    share_password_warning: "Quienes entren a la web podrán ver esta contraseña para unirse.",
    share_password_synced: "Sincronizada en la web",
    stop_and_close: "Detener y cerrar",
    closing_label: "Cerrando tu partida...",
    retry_button: "Reintentar",
    web_link_label: "sc25-web.pages.dev",
    err_no_internet_title: "Sin conexión a internet",
    err_no_internet_body: "Revisa tu conexión a internet e inténtalo de nuevo.",
    err_unavailable_title: "Servicio no disponible ahora mismo",
    err_unavailable_body:
        "No pudimos abrir tu partida en este momento. Espera unos segundos y vuelve a intentarlo.",
    err_world_closed_title: "Tu mundo se cerró",
    err_world_closed_body: "Vuelve a abrir tu mundo en Survivalcraft 2.5 y pulsa Reintentar.",
    err_config_title: "No pudimos iniciar",
    err_config_body: "Ocurrió un problema con los ajustes iniciales. Inténtalo de nuevo.",
};

const EN: Strings = Strings {
    app_title: "SC25 Host",
    status_scanning: "Looking for your world",
    status_connecting: "Connecting",
    status_active: "Your world is online",
    status_error: "Offline",
    status_stopped: "Closing",
    scanning_title: "Open your world to start",
    scanning_step1: "Open Survivalcraft 2.5 and enter your world with multiplayer enabled.",
    scanning_step2: "Wait here a few seconds: we'll detect it automatically.",
    scanning_note:
        "Keep the game window open (don't minimize it) so Windows doesn't pause your world.",
    world_closed_notice:
        "Your world was closed. Open a new one in Survivalcraft 2.5 and you'll be back online automatically.",
    connecting_title: "World found!",
    connecting_body: "Preparing the address for your friends. This only takes a few seconds...",
    address_section: "ADDRESS FOR YOUR FRIENDS",
    address_hint: "Paste it in Join Game → Server Address",
    copy_button: "Copy address",
    copied_button: "Address copied!",
    world_section: "YOUR WORLD",
    default_world_name: "My world",
    host_label: "Host",
    players_label: "Players",
    connected_friends_label: "Connected players",
    password_yes: "Password protected",
    password_no: "No password",
    visibility_title: "Show on the public list",
    visibility_subtitle: "It will appear on sc25-web.pages.dev so others can join.",
    visibility_private_badge: "Invite only",
    visibility_public_badge: "On the public list",
    share_password_title: "Share password on the public list",
    share_password_hint: "Enter password",
    share_password_apply: "Apply",
    share_password_warning: "Anyone visiting the website will be able to see this password to join.",
    share_password_synced: "Synced on the website",
    stop_and_close: "Stop & close",
    closing_label: "Closing your session...",
    retry_button: "Retry",
    web_link_label: "sc25-web.pages.dev",
    err_no_internet_title: "No internet connection",
    err_no_internet_body: "Check your internet connection and try again.",
    err_unavailable_title: "Service temporarily unavailable",
    err_unavailable_body:
        "We couldn't put your world online right now. Wait a few seconds and try again.",
    err_world_closed_title: "Your world was closed",
    err_world_closed_body: "Reopen your world in Survivalcraft 2.5 and click Retry.",
    err_config_title: "Couldn't start",
    err_config_body: "Something went wrong with the startup settings. Please try again.",
};

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn ui_copy_contains_zero_forbidden_technical_jargon() {
        let forbidden = [
            "udp",
            "relay",
            "oracle",
            "vps",
            "scdq",
            "scsi",
            "loopback",
            "tunnel_id",
            "peer_id",
            "127.0.1",
            "127.0.0.1",
        ];

        for lang in [Language::Es, Language::En] {
            let s = Strings::for_lang(lang);
            let all_texts = [
                s.app_title,
                s.status_scanning,
                s.status_connecting,
                s.status_active,
                s.status_error,
                s.status_stopped,
                s.scanning_title,
                s.scanning_step1,
                s.scanning_step2,
                s.scanning_note,
                s.world_closed_notice,
                s.connecting_title,
                s.connecting_body,
                s.address_section,
                s.address_hint,
                s.copy_button,
                s.copied_button,
                s.world_section,
                s.default_world_name,
                s.host_label,
                s.players_label,
                s.connected_friends_label,
                s.password_yes,
                s.password_no,
                s.visibility_title,
                s.visibility_subtitle,
                s.visibility_private_badge,
                s.visibility_public_badge,
                s.share_password_title,
                s.share_password_hint,
                s.share_password_apply,
                s.share_password_warning,
                s.share_password_synced,
                s.stop_and_close,
                s.closing_label,
                s.retry_button,
                s.web_link_label,
                s.err_no_internet_title,
                s.err_no_internet_body,
                s.err_unavailable_title,
                s.err_unavailable_body,
                s.err_world_closed_title,
                s.err_world_closed_body,
                s.err_config_title,
                s.err_config_body,
            ];

            for text in all_texts {
                let lower = text.to_ascii_lowercase();
                for term in forbidden {
                    assert!(
                        !lower.contains(term),
                        "forbidden term '{term}' found in UI string: '{text}'"
                    );
                }
            }
        }
    }
}
