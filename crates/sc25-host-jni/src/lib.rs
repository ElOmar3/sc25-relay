//! Native JNI bridge exposing the decoupled [`sc25_host`] engine to Android.
//!
//! Exports the JNI entry points bound to
//! `com.elomar3.sc25host.nativebridge.Sc25HostNative` and serializes
//! [`HostStatus`] snapshots into compact, properly escaped JSON strings without
//! pulling in `serde`.

use std::fmt::Write as _;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use jni::objects::{GlobalRef, JClass, JObject, JString, JValue};
use jni::sys::{jboolean, jint, JNI_FALSE, JNI_TRUE};
use jni::{JNIEnv, JavaVM};
use sc25_host::{
    normalize_local_port, spawn_host_engine, ActiveSessionInfo, FriendlyError, HostConfig,
    HostHandle, HostStatus, ScanReason, DEFAULT_RELAY_ADDR, RELAY_ENV_VAR,
};
use tokio::runtime::{Builder as RuntimeBuilder, Handle as RuntimeHandle, Runtime};
use tokio::task::JoinHandle;

const RUNTIME_WORKER_THREADS: usize = 2;
const SHUTDOWN_WAIT_TIMEOUT: Duration = Duration::from_millis(600);
const RUNTIME_SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(100);
const WATCHER_FLUSH_TIMEOUT: Duration = Duration::from_millis(50);
const ANDROID_MAX_REGISTER_ATTEMPTS: u32 = 6;

static GLOBAL_MANAGER: SessionManager = SessionManager::new();

struct ActiveSession {
    runtime: Runtime,
    handle: HostHandle,
    engine_task: JoinHandle<io::Result<()>>,
    watcher_task: JoinHandle<()>,
}

impl ActiveSession {
    fn shutdown_and_wait(self) {
        let _ = self.handle.shutdown();

        let ActiveSession {
            runtime,
            handle: _handle,
            engine_task,
            watcher_task,
        } = self;

        if RuntimeHandle::try_current().is_err() {
            runtime.block_on(async move {
                let _ = tokio::time::timeout(SHUTDOWN_WAIT_TIMEOUT, engine_task).await;
                let _ = tokio::time::timeout(WATCHER_FLUSH_TIMEOUT, watcher_task).await;
            });
            runtime.shutdown_timeout(RUNTIME_SHUTDOWN_TIMEOUT);
        } else {
            engine_task.abort();
            watcher_task.abort();
            runtime.shutdown_background();
        }
    }
}

/// Manages at most one active host engine session at a time.
pub struct SessionManager {
    session: Mutex<Option<ActiveSession>>,
}

impl SessionManager {
    /// Creates an empty session manager.
    pub const fn new() -> Self {
        Self {
            session: Mutex::new(None),
        }
    }

    fn lock_session(&self) -> std::sync::MutexGuard<'_, Option<ActiveSession>> {
        match self.session.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// Returns `true` if a host session is currently stored as active.
    pub fn is_active(&self) -> bool {
        self.lock_session().is_some()
    }

    /// Starts a new session with the provided configuration and status callback.
    ///
    /// If another session is already running, it is stopped cleanly first.
    pub fn start_with_config<F>(&self, config: HostConfig, on_status: F) -> bool
    where
        F: Fn(&str) + Send + Sync + 'static,
    {
        self.stop();

        let Ok(runtime) = RuntimeBuilder::new_multi_thread()
            .worker_threads(RUNTIME_WORKER_THREADS)
            .enable_all()
            .build()
        else {
            return false;
        };

        let (handle, engine_task) = {
            let _guard = runtime.enter();
            spawn_host_engine(config)
        };

        let mut status_rx = handle.subscribe();
        let watcher_task = runtime.spawn(async move {
            let initial_json = serialize_host_status(&status_rx.borrow().clone());
            on_status(&initial_json);

            while status_rx.changed().await.is_ok() {
                let next_json = serialize_host_status(&status_rx.borrow().clone());
                on_status(&next_json);
            }
        });

        let new_session = ActiveSession {
            runtime,
            handle,
            engine_task,
            watcher_task,
        };

        let replaced = {
            let mut guard = self.lock_session();
            guard.replace(new_session)
        };

        if let Some(prev) = replaced {
            prev.shutdown_and_wait();
        }

        true
    }

    /// Starts a new session using the default Android host configuration.
    pub fn start_with_callback<F>(
        &self,
        initial_public: bool,
        initial_password: Option<String>,
        local_port: Option<u16>,
        on_status: F,
    ) -> bool
    where
        F: Fn(&str) + Send + Sync + 'static,
    {
        let config = build_android_host_config(initial_public, initial_password, local_port);
        self.start_with_config(config, on_status)
    }

    /// Sends a live `HostCommand::SetPublic` update to the active session.
    pub fn set_public(&self, is_public: bool) -> bool {
        let handle = {
            let guard = self.lock_session();
            guard.as_ref().map(|session| session.handle.clone())
        };
        handle.is_some_and(|h| h.set_public(is_public))
    }

    /// Sends a live `HostCommand::SetPublicPassword` update to the active session.
    pub fn set_public_password(&self, password: Option<String>) -> bool {
        let normalized = normalize_optional_password(password);
        let handle = {
            let guard = self.lock_session();
            guard.as_ref().map(|session| session.handle.clone())
        };
        handle.is_some_and(|h| h.set_public_password(normalized))
    }

    /// Cleanly stops the active session (sending `Unregister` and waiting up to 600 ms).
    pub fn stop(&self) {
        let existing = {
            let mut guard = self.lock_session();
            guard.take()
        };
        if let Some(session) = existing {
            session.shutdown_and_wait();
        }
    }
}

impl Default for SessionManager {
    fn default() -> Self {
        Self::new()
    }
}

fn normalize_optional_password(password: Option<String>) -> Option<String> {
    password.and_then(|raw| {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_owned())
        }
    })
}

/// Validates a raw JNI `localPort` integer (`0` = automatic `40200..=40209`, `1..=65535` = custom).
pub fn parse_android_local_port(raw_port: i32) -> Result<Option<u16>, String> {
    if raw_port == 0 {
        Ok(None)
    } else if (1..=i32::from(u16::MAX)).contains(&raw_port) {
        Ok(Some(raw_port as u16))
    } else {
        Err(format!(
            "invalid local_port {raw_port}: expected 0 (automatic) or 1..=65535"
        ))
    }
}

/// Builds the default [`HostConfig`] used by Android sessions.
pub fn build_android_host_config(
    initial_public: bool,
    initial_password: Option<String>,
    local_port: Option<u16>,
) -> HostConfig {
    let relay = std::env::var(RELAY_ENV_VAR)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_RELAY_ADDR.to_owned());

    let mut cfg = HostConfig::new(relay);
    cfg.local_port = normalize_local_port(local_port);
    cfg.emit_console_logs = false;
    cfg.copy_to_clipboard = false;
    cfg.public_listing = initial_public;
    cfg.public_password = if initial_public {
        normalize_optional_password(initial_password)
    } else {
        None
    };
    cfg.max_register_attempts = Some(ANDROID_MAX_REGISTER_ATTEMPTS);
    cfg
}

/// Escapes a UTF-8 string into a double-quoted JSON string literal.
pub fn push_json_string(out: &mut String, value: &str) {
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn push_json_opt_string(out: &mut String, value: Option<&str>) {
    match value {
        Some(text) => push_json_string(out, text),
        None => out.push_str("null"),
    }
}

/// Serializes a [`HostStatus`] snapshot into the compact JSON schema consumed by Android.
pub fn serialize_host_status(status: &HostStatus) -> String {
    match status {
        HostStatus::Scanning { reason } => {
            let reason_str = match reason {
                ScanReason::Initial => "initial",
                ScanReason::WorldClosed => "world_closed",
            };
            let mut out = String::with_capacity(64);
            out.push_str("{\"state\":\"scanning\",\"reason\":");
            push_json_string(&mut out, reason_str);
            out.push('}');
            out
        }
        HostStatus::Connecting => {
            String::from("{\"state\":\"connecting\",\"worldName\":\"\",\"hostName\":\"\"}")
        }
        HostStatus::Active(info) => serialize_active_status(info),
        HostStatus::Error(err) => {
            let code = match err {
                FriendlyError::NoInternet => "no_internet",
                FriendlyError::ServiceUnavailable => "service_unavailable",
                FriendlyError::WorldClosed => "world_closed",
                FriendlyError::InvalidConfig => "unknown",
            };
            let mut out = String::with_capacity(64);
            out.push_str("{\"state\":\"error\",\"code\":");
            push_json_string(&mut out, code);
            out.push('}');
            out
        }
        HostStatus::Stopped => String::from("{\"state\":\"stopped\"}"),
    }
}

fn serialize_active_status(info: &ActiveSessionInfo) -> String {
    let mut out = String::with_capacity(256);
    out.push_str("{\"state\":\"active\",\"publicAddress\":");
    push_json_string(&mut out, &info.public_address);
    out.push_str(",\"worldName\":");
    push_json_string(&mut out, &info.world_name);
    out.push_str(",\"hostName\":");
    push_json_string(&mut out, &info.host_name);
    let _ = write!(
        out,
        ",\"players\":{},\"maxPlayers\":{},\"passwordRequired\":{},\"publicPassword\":",
        info.players, info.max_players, info.password_required
    );
    push_json_opt_string(&mut out, info.public_password.as_deref());
    out.push_str(",\"gameVersion\":");
    push_json_string(&mut out, &info.game_version);
    let _ = write!(
        out,
        ",\"isPublic\":{},\"activePeers\":{}}}",
        info.is_public, info.active_peers
    );
    out
}

fn read_nullable_jstring(env: &mut JNIEnv<'_>, input: &JString<'_>) -> Option<String> {
    if input.is_null() {
        return None;
    }
    match env.get_string(input) {
        Ok(java_str) => Some(java_str.into()),
        Err(_) => {
            let _ = env.exception_clear();
            None
        }
    }
}

fn invoke_java_status_callback(jvm: &JavaVM, callback: &GlobalRef, json: &str) {
    let Ok(mut env) = jvm.attach_current_thread() else {
        return;
    };
    let Ok(jstr) = env.new_string(json) else {
        let _ = env.exception_clear();
        return;
    };
    let obj = JObject::from(jstr);
    if env
        .call_method(
            callback.as_obj(),
            "onStatusJson",
            "(Ljava/lang/String;)V",
            &[JValue::Object(&obj)],
        )
        .is_err()
    {
        let _ = env.exception_clear();
    }
}

/// JNI entry point for `Sc25HostNative.nativeStart(callback, initialPublic, initialPassword, localPort)`.
///
/// `localPort == 0` preserves automatic discovery on `40200..=40209`; `1..=65535` targets that port.
#[no_mangle]
pub extern "system" fn Java_com_elomar3_sc25host_nativebridge_Sc25HostNative_nativeStart<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    callback: JObject<'local>,
    initial_public: jboolean,
    initial_password: JString<'local>,
    local_port: jint,
) -> jboolean {
    if callback.is_null() {
        return JNI_FALSE;
    }

    let Ok(parsed_local_port) = parse_android_local_port(local_port) else {
        return JNI_FALSE;
    };

    let Ok(jvm) = env.get_java_vm() else {
        let _ = env.exception_clear();
        return JNI_FALSE;
    };
    let Ok(callback_ref) = env.new_global_ref(callback) else {
        let _ = env.exception_clear();
        return JNI_FALSE;
    };

    let password = read_nullable_jstring(&mut env, &initial_password);
    let jvm = Arc::new(jvm);
    let started = GLOBAL_MANAGER.start_with_callback(
        initial_public != JNI_FALSE,
        password,
        parsed_local_port,
        move |json| {
            invoke_java_status_callback(&jvm, &callback_ref, json);
        },
    );

    if started {
        JNI_TRUE
    } else {
        JNI_FALSE
    }
}

/// JNI entry point for `Sc25HostNative.nativeSetPublic(isPublic)`.
#[no_mangle]
pub extern "system" fn Java_com_elomar3_sc25host_nativebridge_Sc25HostNative_nativeSetPublic<
    'local,
>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
    is_public: jboolean,
) -> jboolean {
    if GLOBAL_MANAGER.set_public(is_public != JNI_FALSE) {
        JNI_TRUE
    } else {
        JNI_FALSE
    }
}

/// JNI entry point for `Sc25HostNative.nativeSetPublicPassword(password)`.
#[no_mangle]
pub extern "system" fn Java_com_elomar3_sc25host_nativebridge_Sc25HostNative_nativeSetPublicPassword<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    password: JString<'local>,
) -> jboolean {
    let parsed = read_nullable_jstring(&mut env, &password);
    if GLOBAL_MANAGER.set_public_password(parsed) {
        JNI_TRUE
    } else {
        JNI_FALSE
    }
}

/// JNI entry point for `Sc25HostNative.nativeStop()`.
#[no_mangle]
pub extern "system" fn Java_com_elomar3_sc25host_nativebridge_Sc25HostNative_nativeStop<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
) {
    GLOBAL_MANAGER.stop();
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn serializes_scanning_connecting_error_and_stopped_states() {
        assert_eq!(
            serialize_host_status(&HostStatus::Scanning {
                reason: ScanReason::Initial,
            }),
            r#"{"state":"scanning","reason":"initial"}"#
        );
        assert_eq!(
            serialize_host_status(&HostStatus::Scanning {
                reason: ScanReason::WorldClosed,
            }),
            r#"{"state":"scanning","reason":"world_closed"}"#
        );
        assert_eq!(
            serialize_host_status(&HostStatus::Connecting),
            r#"{"state":"connecting","worldName":"","hostName":""}"#
        );
        assert_eq!(
            serialize_host_status(&HostStatus::Error(FriendlyError::NoInternet)),
            r#"{"state":"error","code":"no_internet"}"#
        );
        assert_eq!(
            serialize_host_status(&HostStatus::Error(FriendlyError::ServiceUnavailable)),
            r#"{"state":"error","code":"service_unavailable"}"#
        );
        assert_eq!(
            serialize_host_status(&HostStatus::Error(FriendlyError::WorldClosed)),
            r#"{"state":"error","code":"world_closed"}"#
        );
        assert_eq!(
            serialize_host_status(&HostStatus::Error(FriendlyError::InvalidConfig)),
            r#"{"state":"error","code":"unknown"}"#
        );
        assert_eq!(
            serialize_host_status(&HostStatus::Stopped),
            r#"{"state":"stopped"}"#
        );
    }

    #[test]
    fn serializes_active_state_with_null_password_and_escaping() {
        let info = ActiveSessionInfo {
            public_address: String::from("160.34.220.57:41000"),
            world_name: String::from("Mi \"Mundo\" \\ Año\nNuevo\t\x01"),
            host_name: String::from("El\"Omar\"\\3\r"),
            players: 3,
            max_players: 8,
            password_required: true,
            game_version: String::from("2.5.42.0"),
            is_public: false,
            public_password: None,
            active_peers: 2,
        };

        let json = serialize_host_status(&HostStatus::Active(info));
        assert_eq!(
            json,
            concat!(
                r#"{"state":"active","publicAddress":"160.34.220.57:41000","#,
                r#""worldName":"Mi \"Mundo\" \\ Año\nNuevo\t\u0001","#,
                r#""hostName":"El\"Omar\"\\3\r","#,
                r#""players":3,"maxPlayers":8,"passwordRequired":true,"publicPassword":null,"#,
                r#""gameVersion":"2.5.42.0","isPublic":false,"activePeers":2}"#
            )
        );
    }

    #[test]
    fn serializes_active_state_with_special_chars_in_public_password() {
        let info = ActiveSessionInfo {
            public_address: String::from("203.0.113.9:41002"),
            world_name: String::from("Survival Isla"),
            host_name: String::from("Player1"),
            players: 1,
            max_players: 8,
            password_required: true,
            game_version: String::from("2.5.42.0"),
            is_public: true,
            public_password: Some(String::from("p@\"ss\\line\n\u{0008}\u{000C}")),
            active_peers: 0,
        };

        let json = serialize_host_status(&HostStatus::Active(info));
        assert_eq!(
            json,
            concat!(
                r#"{"state":"active","publicAddress":"203.0.113.9:41002","#,
                r#""worldName":"Survival Isla","hostName":"Player1","#,
                r#""players":1,"maxPlayers":8,"passwordRequired":true,"#,
                r#""publicPassword":"p@\"ss\\line\n\b\f","#,
                r#""gameVersion":"2.5.42.0","isPublic":true,"activePeers":0}"#
            )
        );
    }

    #[test]
    fn android_config_respects_privacy_and_sanitizes_blank_password() {
        let private_cfg = build_android_host_config(false, Some(String::from("secret")), None);
        assert!(!private_cfg.public_listing);
        assert_eq!(private_cfg.public_password, None);
        assert_eq!(private_cfg.local_port, None);
        assert!(!private_cfg.emit_console_logs);
        assert!(!private_cfg.copy_to_clipboard);
        assert_eq!(
            private_cfg.max_register_attempts,
            Some(ANDROID_MAX_REGISTER_ATTEMPTS)
        );

        let public_blank = build_android_host_config(true, Some(String::from("   ")), Some(0));
        assert!(public_blank.public_listing);
        assert_eq!(public_blank.public_password, None);
        assert_eq!(public_blank.local_port, None);

        let public_pw =
            build_android_host_config(true, Some(String::from("  clave123  ")), Some(45123));
        assert!(public_pw.public_listing);
        assert_eq!(public_pw.public_password.as_deref(), Some("clave123"));
        assert_eq!(public_pw.local_port, Some(45123));
        assert!(public_pw.validate().is_ok());
    }

    #[test]
    fn parse_android_local_port_accepts_zero_and_valid_range_and_rejects_invalid() {
        assert_eq!(parse_android_local_port(0), Ok(None));
        assert_eq!(parse_android_local_port(1), Ok(Some(1)));
        assert_eq!(parse_android_local_port(40200), Ok(Some(40200)));
        assert_eq!(parse_android_local_port(45123), Ok(Some(45123)));
        assert_eq!(parse_android_local_port(65535), Ok(Some(65535)));

        assert!(parse_android_local_port(-1).is_err());
        assert!(parse_android_local_port(-40200).is_err());
        assert!(parse_android_local_port(65536).is_err());
        assert!(parse_android_local_port(i32::MAX).is_err());
    }

    #[test]
    fn session_manager_lifecycle_handles_commands_restart_and_clean_stop() {
        let manager = SessionManager::new();
        assert!(!manager.is_active());
        assert!(!manager.set_public(true));
        assert!(!manager.set_public_password(Some(String::from("abc"))));

        let mut cfg = HostConfig::new("127.0.0.1:40199");
        cfg.emit_console_logs = false;
        cfg.copy_to_clipboard = false;
        cfg.detect_interval = Duration::from_secs(60);
        cfg.detect_probe_window = Duration::from_millis(50);

        let (tx1, rx1) = mpsc::channel::<String>();
        assert!(manager.start_with_config(cfg.clone(), move |json| {
            let _ = tx1.send(json.to_owned());
        }));
        assert!(manager.is_active());

        let first = rx1.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(first, r#"{"state":"scanning","reason":"initial"}"#);

        assert!(manager.set_public(true));
        assert!(manager.set_public_password(Some(String::from("1234"))));
        assert!(manager.set_public_password(None));

        // Restarting replaces the active session cleanly without leaving duplicates.
        let (tx2, rx2) = mpsc::channel::<String>();
        assert!(manager.start_with_config(cfg, move |json| {
            let _ = tx2.send(json.to_owned());
        }));
        assert!(manager.is_active());

        let second = rx2.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(second, r#"{"state":"scanning","reason":"initial"}"#);

        manager.stop();
        assert!(!manager.is_active());
        assert!(!manager.set_public(false));
    }
}
