# sc25-relay

Puente y túnel ligero **UDP-sobre-UDP** escrito en Rust para el multijugador oficial de **Survivalcraft 2.5**.

---

## ¿Qué problema resuelve?

Survivalcraft 2.5 incorpora multijugador nativo sobre **UDP puro** (puertos **40200–40209** por defecto). En red local (LAN) funciona de inmediato, pero al jugar por internet aparecen dos barreras habituales:

1. **NAT / CGNAT y routers domésticos:** la mayoría de proveedores de internet domésticos y móviles no permiten abrir puertos hacia la PC del host.
2. **Conexión solo por IP numérica:** el campo *Server Address* del juego acepta únicamente direcciones IPv4 o IPv6 numéricas con puerto (`IP:PUERTO`), sin resolución DNS.

`sc25-relay` resuelve esto mediante un relay UDP minimalista que expone un endpoint público numérico y reenvía los datagramas del juego intactos hacia la partida local del host.

## Cómo funciona (cero fricción para los jugadores)

```text
[Jugador (SC 2.5 oficial)] ──UDP──▶ [VPS: sc25-relay (IP:PUERTO)] ──Túnel UDP──▶ [PC Host: sc25-host] ──UDP──▶ [SC 2.5 local (127.0.0.1:40200)]
```

- **Solo el host** ejecuta el agente ligero (`sc25-host`).
- **Los amigos no instalan nada extra:** abren **Survivalcraft 2.5 oficial** (Windows o Android), van a *Join Game → Server Address* y pegan directamente `IP:PUERTO` asignado por el relay.
- Los datagramas del juego se preservan de extremo a extremo sin modificar el protocolo nativo.

## Relación con Survivalcraft 2.4

El mod multijugador anterior para **Survivalcraft 2.4** sigue disponible como proyecto legado en [`ElOmar3/sc2-rust-mp`](https://github.com/ElOmar3/sc2-rust-mp).

Este repositorio (`sc25-relay`) es una arquitectura nueva y limpia enfocada exclusivamente en la interoperabilidad con el multijugador oficial de **Survivalcraft 2.5**, sin parches ni modificaciones al cliente del juego.

---

## Arquitectura del workspace

El proyecto está organizado como un workspace de Cargo con cero dependencias pesadas innecesarias:

| Crate | Estado | Responsabilidad |
|---|---|---|
| `crates/sc25-proto` | Disponible | Librería de protocolo: codecs defensivos del descubrimiento UDP nativo de SC 2.5 (`SCDQ`/`SCSI`, puertos `40200–40209`) y especificación binaria *zero-alloc* del túnel UDP-sobre-UDP (cabecera compacta de 16 bytes, `MAX_GAME_DATAGRAM_LEN = 1400`, pensada para no fragmentar paquetes de 1024 B bajo MTU de 1280 B). |
| `crates/sc25-probe` | Disponible | Herramienta CLI para sondear en vivo servidores Survivalcraft 2.5 locales o remotos, medir RTT, inspeccionar `ServerInfo` y volcar tramas en hexadecimal. |
| `crates/sc25-relay` | Disponible | Servidor relay UDP público en `tokio` con pool de puertos por sala, límites por IP/peer, rebinding NAT validado por token, expiración automática y servidor HTTP/1.1 opcional de solo lectura (`/health`, `/api/rooms`) para el directorio público opt-in. |
| `crates/sc25-host` | Disponible | Motor desacoplado (`HostCommand`/`HostStatus`) y agente CLI ligero en `tokio` que autodetecta Survivalcraft 2.5 (`127.0.0.1:40200..=40209`), usa `relay.laniatek.online:40199` por defecto, soporta cambio de visibilidad pública en vivo (`--public` / `SC25_PUBLIC=1`) y aísla cada jugador remoto en un socket loopback dedicado (`127.0.1.X` con fallback a `127.0.0.1:0`). |
| `crates/sc25-host-gui` | Disponible | Aplicación gráfica ligera para Windows (`eframe`/`egui`) con estética Carbon OLED + cobre, sin consola negra, idioma ES/EN, copia automática al portapapeles e interruptor en vivo para mostrar u ocultar la partida en [sc25-web.pages.dev](https://sc25-web.pages.dev/). |

---

## Roadmap por fases

| Fase | Alcance | Estado |
|---|---|---|
| **Fase 1** | Núcleo de protocolo (`sc25-proto`) y herramienta CLI de verificación en vivo (`sc25-probe`) | **Completada** |
| **Fase 2** | Túnel UDP-sobre-UDP MVP (`sc25-relay` + `sc25-host`) con mapeo 1:1 de sockets por peer | **Completada** |
| **Fase 3** | Pulido UX de `sc25-host` (doble clic, portapapeles, aislamiento loopback), despliegue `systemd` 24/7 y CI/Release automático | **Completada** |
| **Fase 4** | Directorio de partidas públicas opt-in (`--public`) y endpoint HTTP `/api/rooms` integrado con [sc25-web.pages.dev](https://sc25-web.pages.dev/) | **Completada** |
| **Fase 5** | Motor desacoplado en `sc25-host` (eventos/comandos en vivo) y aplicación gráfica ligera para Windows (`sc25-host-gui`) | **Completada** |

---

## Uso rápido

### Para anfitriones en Windows (App gráfica recomendada)

La descarga recomendada para jugadores en Windows es **`sc25-host-gui-windows-x86_64.exe`** (disponible en [Releases](https://github.com/ElOmar3/sc25-relay/releases)):

1. Abre **Survivalcraft 2.5** y entra a tu mundo con el multijugador activado.
2. Abre **`sc25-host-gui-windows-x86_64.exe`** (sin consola negra, con interfaz en español/inglés):
   - Detecta automáticamente tu mundo y prepara la dirección lista para compartir.
   - **Copia automáticamente la dirección al portapapeles** y muestra los datos de tu mundo en vivo.
   - Incluye un interruptor en vivo **"Mostrar en la lista pública"** (apagado por defecto) para aparecer u ocultarte al instante en **[https://sc25-web.pages.dev/](https://sc25-web.pages.dev/)** sin desconectar a nadie.
3. Comparte la dirección con tus amigos para que la peguen en *Join Game → Server Address*.

### Para usuarios avanzados / scripts (CLI `sc25-host`)

1. Abre **Survivalcraft 2.5** y entra a tu mundo con multijugador activo.
2. Ejecuta `sc25-host.exe` (doble clic o desde consola):
   - Se conecta automáticamente al relay por defecto **`relay.laniatek.online:40199`** (configurable con `--relay <HOST:PUERTO>` o la variable de entorno `SC25_RELAY`).
   - Autodetecta tu mundo local en `127.0.0.1:40200..=40209`, muestra la dirección `IP:PUERTO` y la copia al portapapeles en Windows (desactivable con `--no-clipboard`).
3. *(Opcional)* Para publicar desde consola en **[https://sc25-web.pages.dev/](https://sc25-web.pages.dev/)**, inicia con `--public` (o `SC25_PUBLIC=1`).

```bash
# Uso directo en modo privado (relay por defecto: relay.laniatek.online:40199)
sc25-host

# Publicar la partida en el directorio público web (https://sc25-web.pages.dev/)
sc25-host --public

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

### Requisitos

- [Rust](https://www.rust-lang.org/) (toolchain estable `1.75+`).
- Una partida abierta/hosteando en **Survivalcraft 2.5** para pruebas en vivo.

### Túnel local extremo a extremo (`sc25-relay` + `sc25-host` + `sc25-probe`)

```bash
# Terminal 1: levantar el relay local (control en 127.0.0.1:40199, puertos públicos 41000..=41010)
cargo run -p sc25-relay -- --control-bind 127.0.0.1:40199 --public-bind-ip 127.0.0.1 --port-start 41000 --port-end 41010

# Terminal 2: levantar el agente host (autodetecta SC 2.5 en 127.0.0.1:40200..=40209)
cargo run -p sc25-host -- --relay 127.0.0.1:40199

# Terminal 3: verificar el túnel usando la dirección IP:PUERTO impresa por sc25-host (ej. 127.0.0.1:41000)
cargo run -p sc25-probe -- --target 127.0.0.1:41000 --hex
```

También puedes fijar manualmente el puerto local de Survivalcraft 2.5 (con o sin espera `SCSI`):

```bash
cargo run -p sc25-host -- --relay 127.0.0.1:40199 --local-port 40200
cargo run -p sc25-host -- --relay 127.0.0.1:40199 --local-port 40200 --no-wait
```

### Comandos de `sc25-probe` y verificación

```bash
# Escanear automáticamente 127.0.0.1:40200..=40209 (sondeo dirigido, timeout 1.5 s)
cargo run -p sc25-probe

# Incluir volcado hexadecimal completo de cada datagrama recibido
cargo run -p sc25-probe -- --hex

# Sondear un endpoint específico (IPv4 o IPv6; si se omite puerto usa 40200)
cargo run -p sc25-probe -- --target 127.0.0.1:40200 --hex

# Ejecutar suite completa de pruebas (unitarias + integración UDP) y lints del workspace
cargo test --all-targets
cargo clippy --all-targets -- -D warnings
```

---

## Seguridad y licencia

- Consulta [SECURITY.md](SECURITY.md) para reportar vulnerabilidades y conocer el modelo de reenvío de tráfico.
- Distribuido bajo licencia [MIT](LICENSE).

## Aviso de independencia

`sc25-relay` es un proyecto comunitario open-source independiente y **no está afiliado, patrocinado ni respaldado oficialmente por Candy Rufus Games**. Survivalcraft es marca registrada de su respectivo propietario.
