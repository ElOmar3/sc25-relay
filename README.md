# sc25-relay

> **Página oficial para jugadores y partidas públicas en vivo:** **[https://sc25-web.pages.dev/](https://sc25-web.pages.dev/)**

Puente y túnel ligero **UDP-sobre-UDP** escrito en Rust para el multijugador oficial de **Survivalcraft 2.5** en **Windows** y **Android**, sin root, sin VPN y sin mods.

---

## Descargas por plataforma

| Plataforma | Binario / Paquete | Uso recomendado |
|---|---|---|
| **Windows App** | `sc25-host-gui-windows-x86_64.exe` | App gráfica ligera (Carbon OLED + cobre, ES/EN) para abrir tu mundo en PC con 1 clic. |
| **Android APK** | `sc25-host-android.apk` | App nativa Kotlin + Jetpack Compose (`arm64-v8a` + `armeabi-v7a`, Android 8.0+) con notificación persistente para copiar la dirección sin salir del juego. |
| **Windows CLI** | `sc25-host-windows-x86_64.exe` / `sc25-probe-windows-x86_64.exe` | Agente de consola ligero y herramienta de sondeo para usuarios avanzados o scripts. |
| **Linux Relay** | `sc25-relay-linux-x86_64` / `sc25-relay-linux-aarch64` | Servidor relay 24/7 para desplegar en tu propio VPS Linux (`systemd`). |

Todas las versiones compiladas y sus sumas `SHA256SUMS.txt` se publican en [GitHub Releases](https://github.com/ElOmar3/sc25-relay/releases).

---

## ¿Qué problema resuelve?

Survivalcraft 2.5 incorpora multijugador nativo sobre **UDP puro** (puertos **40200–40209** por defecto, o un puerto manual configurable desde **Survivalcraft `2.5.62.0`**). En red local (LAN) funciona de inmediato, pero al jugar por internet aparecen dos barreras habituales:

1. **NAT / CGNAT y routers domésticos:** la mayoría de proveedores de internet domésticos y móviles no permiten abrir puertos hacia la PC o celular del host.
2. **Conexión solo por IP numérica:** el campo *Server Address* del juego acepta únicamente direcciones IPv4 o IPv6 numéricas con puerto (`IP:PUERTO`), sin resolución DNS.

`sc25-relay` resuelve esto mediante un relay UDP minimalista que expone un endpoint público numérico y reenvía los datagramas del juego intactos hacia la partida local del host.

## Cómo funciona (cero fricción para los jugadores)

```text
[Jugador (SC 2.5 oficial)] ──UDP──▶ [VPS: sc25-relay (IP:PUERTO)] ──Túnel UDP──▶ [Host Windows/Android: sc25-host] ──UDP──▶ [SC 2.5 local (127.0.0.1:40200)]
```

- **Solo el host** ejecuta la app de Windows o Android.
- **Los amigos no instalan nada extra:** abren **Survivalcraft 2.5 oficial** (Windows o Android), van a *Join Game → Server Address* y pegan directamente `IP:PUERTO` (o consultan salas abiertas en **[https://sc25-web.pages.dev/](https://sc25-web.pages.dev/)**).
- Los datagramas del juego se preservan de extremo a extremo sin modificar el protocolo nativo.

## Relación con Survivalcraft 2.4

El mod multijugador anterior para **Survivalcraft 2.4** sigue disponible como proyecto legado en [`ElOmar3/sc2-rust-mp`](https://github.com/ElOmar3/sc2-rust-mp).

Este repositorio (`sc25-relay`) es una arquitectura nueva y limpia enfocada exclusivamente en la interoperabilidad con el multijugador oficial de **Survivalcraft 2.5**, sin parches ni modificaciones al cliente del juego.

---

## Arquitectura del workspace

El proyecto está organizado como un workspace de Cargo + módulo nativo Android:

| Módulo / Crate | Estado | Responsabilidad |
|---|---|---|
| `crates/sc25-proto` | Disponible | Librería de protocolo: codecs defensivos del descubrimiento UDP nativo de SC 2.5 (`SCDQ`/`SCSI`, puertos `40200–40209`) y especificación binaria *zero-alloc* del túnel UDP-sobre-UDP (cabecera compacta de 16 bytes, `MAX_GAME_DATAGRAM_LEN = 1400`, pensada para no fragmentar paquetes de 1024 B bajo MTU de 1280 B). |
| `crates/sc25-probe` | Disponible | Herramienta CLI para sondear en vivo servidores Survivalcraft 2.5 locales o remotos, medir RTT, inspeccionar `ServerInfo` y volcar tramas en hexadecimal. |
| `crates/sc25-relay` | Disponible | Servidor relay UDP público en `tokio` con pool de puertos por sala, límites por IP/peer, rebinding NAT validado por token, expiración automática y servidor HTTP/1.1 opcional de solo lectura (`/health`, `/api/rooms`) para el directorio público opt-in. |
| `crates/sc25-host` | Disponible | Motor desacoplado (`HostCommand`/`HostStatus`) y agente CLI ligero en `tokio` que autodetecta Survivalcraft 2.5 (`127.0.0.1:40200..=40209`), detecta cierre de mundo automáticamente, soporta lista pública y contraseña compartida en vivo, y aísla cada jugador remoto en un socket loopback dedicado. |
| `crates/sc25-host-gui` | Disponible | Aplicación gráfica ligera para Windows (`eframe`/`egui`) con estética Carbon OLED + cobre, sin consola negra, idioma ES/EN, copia automática al portapapeles e interruptor en vivo para [sc25-web.pages.dev](https://sc25-web.pages.dev/). |
| `crates/sc25-host-jni` | Disponible | Puente nativo Rust (`cdylib` + `rlib`) que expone `sc25-host` por JNI (`Sc25HostNative`) con runtime ligero de 2 hilos y serialización JSON manual sin `serde`. |
| `android/` | Disponible | App nativa Android en Kotlin + Jetpack Compose (`com.elomar3.sc25host`, `minSdk 26`, `targetSdk 35`) con servicio en primer plano (`specialUse`), `WifiLock`/`WakeLock`, notificación con botones **Copiar dirección** y **Detener**, y estética Carbon OLED + cobre (ES/EN). |

---

## Roadmap por fases

| Fase | Alcance | Estado |
|---|---|---|
| **Fase 1** | Núcleo de protocolo (`sc25-proto`) y herramienta CLI de verificación en vivo (`sc25-probe`) | **Completada** |
| **Fase 2** | Túnel UDP-sobre-UDP MVP (`sc25-relay` + `sc25-host`) con mapeo 1:1 de sockets por peer | **Completada** |
| **Fase 3** | Pulido UX de `sc25-host` (doble clic, portapapeles, aislamiento loopback), despliegue `systemd` 24/7 y CI/Release automático | **Completada** |
| **Fase 4** | Directorio de partidas públicas opt-in (`--public`) y endpoint HTTP `/api/rooms` integrado con [sc25-web.pages.dev](https://sc25-web.pages.dev/) | **Completada** |
| **Fase 5** | Motor desacoplado en `sc25-host` (eventos/comandos en vivo, detección de cierre de mundo y contraseña pública) y app gráfica Windows (`sc25-host-gui`) | **Completada** |
| **Fase 6** | Puente nativo JNI (`sc25-host-jni`) y app nativa Android en Kotlin + Jetpack Compose (`android/`) | **Completada** |

---

## Uso rápido

### Para anfitriones en Android (App nativa)

Descarga **`sc25-host-android.apk`** desde [GitHub Releases](https://github.com/ElOmar3/sc25-relay/releases) (puedes verificar su integridad con `SHA256SUMS.txt`):

1. Abre **SC25 Host** y pulsa **"Iniciar anfitrión"** (permite notificaciones y exclusión de optimización de batería si Android lo sugiere).
   - *Opcional (Survivalcraft `2.5.62.0+`):* si cambiaste el puerto manual en el juego, despliega **"Ajustes avanzados → Puerto del juego"** antes de iniciar (vacío = autodetección `40200–40209`).
2. Abre **Survivalcraft 2.5** y entra a tu mundo con el multijugador activado.
3. En cuanto aparezca la notificación persistente **"En línea"**, pulsa **"Copiar dirección"** sin salir del juego y compártela con tus amigos.

### Para anfitriones en Windows (App gráfica recomendada)

La descarga recomendada para jugadores en Windows es **`sc25-host-gui-windows-x86_64.exe`** (disponible en [Releases](https://github.com/ElOmar3/sc25-relay/releases)):

1. Abre **Survivalcraft 2.5** y entra a tu mundo con el multijugador activado.
2. Abre **`sc25-host-gui-windows-x86_64.exe`** (sin consola negra, con interfaz en español/inglés) y pulsa **"Iniciar anfitrión"**:
   - Detecta automáticamente tu mundo (`40200–40209`) y prepara la dirección lista para compartir.
   - *Opcional (Survivalcraft `2.5.62.0+`):* si configuraste un puerto manual en el juego, despliega **"Opciones avanzadas → Puerto del juego"** antes de iniciar.
   - **Copia automáticamente la dirección al portapapeles** y muestra los datos de tu mundo en vivo.
   - Incluye interruptor en vivo **"Mostrar en la lista pública"** (apagado por defecto) y opción para compartir contraseña si tu mundo tiene clave, sincronizado en **[https://sc25-web.pages.dev/](https://sc25-web.pages.dev/)** sin desconectar a nadie.
3. Comparte la dirección con tus amigos para que la peguen en *Join Game → Server Address*.

### Para usuarios avanzados / scripts (CLI `sc25-host`)

```bash
# Uso directo en modo privado (relay por defecto: relay.laniatek.online:40199; autodetección 40200–40209)
sc25-host

# Apuntar a un puerto local personalizado (Survivalcraft 2.5.62.0+)
sc25-host --local-port 45123

# Sondear un puerto local personalizado con sc25-probe
sc25-probe --local-port 45123

# Publicar la partida en el directorio público web (https://sc25-web.pages.dev/)
sc25-host --public

# Publicar con contraseña compartida en el listado público
sc25-host --public --public-password "tuclave"

# Usar otro relay por flag o variable de entorno SC25_RELAY
sc25-host --relay 203.0.113.10:40199

# Opciones útiles para scripts o consola Windows
sc25-host --no-clipboard
sc25-host --pause-on-exit
```

### Despliegue 24/7 en tu propio VPS Linux

Consulta la guía paso a paso (servicio `systemd` endurecido, firewall `ufw`/`iptables`, reglas cloud y DNS) en [**`deploy/README.md`**](deploy/README.md).

---

## Compilación y prueba local

### Workspace Rust

```bash
# Ejecutar suite completa de pruebas, formato y lints del workspace
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
```

### Túnel local extremo a extremo (`sc25-relay` + `sc25-host` + `sc25-probe`)

```bash
# Terminal 1: levantar el relay local (control en 127.0.0.1:40199, puertos públicos 41000..=41010)
cargo run -p sc25-relay -- --control-bind 127.0.0.1:40199 --public-bind-ip 127.0.0.1 --port-start 41000 --port-end 41010

# Terminal 2: levantar el agente host (autodetecta SC 2.5 en 127.0.0.1:40200..=40209)
cargo run -p sc25-host -- --relay 127.0.0.1:40199

# Terminal 3: verificar el túnel usando la dirección IP:PUERTO impresa por sc25-host (ej. 127.0.0.1:41000)
cargo run -p sc25-probe -- --target 127.0.0.1:41000 --hex
```

### Compilación local de la app Android

Requisitos: JDK 17, Android SDK (API 35), Android NDK, `cargo-ndk` y los targets Rust de Android:

```bash
# 1. Instalar targets y cargo-ndk (una sola vez)
rustup target add aarch64-linux-android armv7-linux-androideabi
cargo install --locked cargo-ndk

# 2. Compilar librerías nativas (.so) para arm64-v8a y armeabi-v7a (alineación 16 KB para Android 15+)
RUSTFLAGS="-C link-arg=-Wl,-z,max-page-size=16384" \
  cargo ndk -t arm64-v8a -t armeabi-v7a --platform 26 -o android/app/src/main/jniLibs build -p sc25-host-jni

# 3. Ejecutar pruebas unitarias Kotlin y generar el APK debug (en Windows usa .\gradlew.bat)
cd android
./gradlew testDebugUnitTest assembleDebug
# Salida: android/app/build/outputs/apk/debug/app-debug.apk
```

### Firma de producción en GitHub Actions (Release APK)

La firma de producción es **obligatoria** en `release.yml`: si falta cualquiera de los 4 secretos o el APK resulta firmado con un certificado debug, el workflow aborta antes de publicar. Además, el release se crea inicialmente como **borrador (`--draft`)** para descargar y probar el APK release firmado en un teléfono real antes de hacerlo público.

1. Genera tu keystore una sola vez (fuera del repositorio y con respaldo seguro):
   ```bash
   keytool -genkeypair -v -keystore sc25-host-release.jks -alias sc25host \
     -keyalg RSA -keysize 2048 -validity 10000
   ```
2. Codifica el keystore a Base64 y configura estos 4 secretos en **Settings → Secrets and variables → Actions** del repositorio:
   - `ANDROID_KEYSTORE_BASE64`: contenido de `sc25-host-release.jks` en Base64.
   - `ANDROID_KEYSTORE_PASSWORD`: contraseña del keystore.
   - `ANDROID_KEY_ALIAS`: alias de la llave (ej. `sc25host`).
   - `ANDROID_KEY_PASSWORD`: contraseña de la llave.

*(Nunca subas archivos `.jks` ni `.keystore` al repositorio.)*

---

## Seguridad y licencia

- Consulta [SECURITY.md](SECURITY.md) para reportar vulnerabilidades y conocer el modelo de reenvío de tráfico.
- Distribuido bajo licencia [MIT](LICENSE).

## Aviso de independencia

`sc25-relay` es un proyecto comunitario open-source independiente y **no está afiliado, patrocinado ni respaldado oficialmente por Candy Rufus Games**. Survivalcraft es marca registrada de su respectivo propietario.
