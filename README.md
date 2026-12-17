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
| `crates/sc25-relay` | Disponible | Servidor relay UDP público en `tokio` con pool de puertos por sala, límites por IP/peer, rebinding NAT validado por token y expiración automática de salas y peers inactivos. |
| `crates/sc25-host` | Disponible | Agente ligero en `tokio` para el host que autodetecta Survivalcraft 2.5 (`127.0.0.1:40200..=40209`), mantiene el túnel con keepalives y mapea un socket UDP local independiente por cada jugador remoto. |

---

## Roadmap por fases

| Fase | Alcance | Estado |
|---|---|---|
| **Fase 1** | Núcleo de protocolo (`sc25-proto`) y herramienta CLI de verificación en vivo (`sc25-probe`) | **Completada** |
| **Fase 2** | Túnel UDP-sobre-UDP MVP (`sc25-relay` + `sc25-host`) con mapeo 1:1 de sockets por peer | **Completada** |
| **Fase 3** | Despliegue 24/7, hardening operativo, métricas básicas y empaquetado amigable del cliente host | Próxima |
| **Fase 4** | Directorio público web opcional para descubrir y copiar direcciones `IP:PUERTO` activas | Planificada |

---

## Uso rápido y prueba local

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
