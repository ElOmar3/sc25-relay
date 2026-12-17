# Despliegue 24/7 de `sc25-relay` en VPS Linux

Esta guía explica cómo instalar y operar `sc25-relay` como servicio `systemd` aislado en un VPS Linux (**x86_64** o **ARM64 / aarch64**) sin interferir con otros servicios existentes (web, SSH, bases de datos, etc.).

`sc25-relay` utiliza únicamente puertos UDP no privilegiados (`40199/udp` y `41000–45000/udp`), no requiere permisos de `root`, no escribe en disco y consume muy poca memoria/CPU.

---

## 1. Obtener el binario (`x86_64` o `ARM64`)

### Opción A: Descargar binario precompilado desde GitHub Releases (recomendado)

```bash
# Detectar arquitectura automáticamente (x86_64 o aarch64)
ARCH="$(uname -m)"
VERSION="v0.1.0" # ajusta al tag publicado en Releases

curl -fsSLO "https://github.com/ElOmar3/sc25-relay/releases/download/${VERSION}/sc25-relay-linux-${ARCH}"
curl -fsSLO "https://github.com/ElOmar3/sc25-relay/releases/download/${VERSION}/SHA256SUMS.txt"

# Verificar integridad SHA-256
grep "sc25-relay-linux-${ARCH}$" SHA256SUMS.txt | sha256sum -c -

# Instalar binario
sudo install -m 0755 "sc25-relay-linux-${ARCH}" /usr/local/bin/sc25-relay
```

### Opción B: Compilar directamente en el VPS

```bash
git clone https://github.com/ElOmar3/sc25-relay.git
cd sc25-relay
cargo build --release -p sc25-relay
sudo install -m 0755 target/release/sc25-relay /usr/local/bin/sc25-relay
```

---

## 2. Crear usuario dedicado sin privilegios

```bash
sudo useradd --system --no-create-home --shell /usr/sbin/nologin sc25relay
```

---

## 3. Instalar la unidad `systemd`

Copia el archivo [`deploy/sc25-relay.service`](sc25-relay.service) al servidor:

```bash
sudo install -m 0644 deploy/sc25-relay.service /etc/systemd/system/sc25-relay.service
```

### Personalización opcional de argumentos y directorio público HTTP (`/api/rooms`)

Los argumentos por defecto de la unidad son:

```text
--control-bind 0.0.0.0:40199 --public-bind-ip 0.0.0.0 --port-start 41000 --port-end 45000 --max-rooms-per-ip 3 --max-peers-per-room 64
```

El servidor HTTP de solo lectura (`/health` y `/api/rooms`) viene **desactivado por defecto** (`--http-bind` omitido). Para activarlo de forma segura (y opcionalmente ajustar `SC25_RELAY_ARGS`), configura `/etc/default/sc25-relay` usando variables de entorno —así el secreto `SC25_HTTP_TOKEN` nunca aparece en la línea de comandos (`ps aux`)— y restringe el archivo con permisos **`0600`**:

```bash
# Genera un secreto aleatorio fuerte para proteger GET /api/rooms
SECRET="$(openssl rand -hex 32)"

sudo install -m 0600 -o root -g root /dev/null /etc/default/sc25-relay
sudo tee /etc/default/sc25-relay >/dev/null <<EOF
SC25_RELAY_ARGS="--control-bind 0.0.0.0:40199 --public-bind-ip 0.0.0.0 --port-start 41000 --port-end 45000 --max-rooms-per-ip 3 --max-peers-per-room 64"
SC25_HTTP_BIND="127.0.0.1:40299"
SC25_PUBLIC_ADVERTISED_IP="<TU_IPV4_PUBLICA_DEL_VPS>"
SC25_HTTP_TOKEN="${SECRET}"
EOF
sudo chmod 0600 /etc/default/sc25-relay
```

> **Seguridad recomendada para `/api/rooms`:**
> - `systemd` lee `EnvironmentFile=-/etc/default/sc25-relay` como `root` antes de bajar privilegios a `User=sc25relay`, por lo que `chmod 0600` (propiedad `root:root`) impide que otros usuarios locales lean `SC25_HTTP_TOKEN`.
> - Si expones el endpoint a la Cloudflare Pages Function (`sc25-web`), enlaza `SC25_HTTP_BIND` en `127.0.0.1:40299` detrás de un reverse proxy HTTPS (Caddy/Nginx/Cloudflare Tunnel) y configura `RELAY_API_URL` + el mismo token en Cloudflare Pages (`Authorization: Bearer <token>` o `X-Relay-Token: <token>`).
> - Las salas privadas (hosts ejecutados sin `--public`) **nunca** aparecen en `/api/rooms`.

### Habilitar e iniciar el servicio

```bash
sudo systemctl daemon-reload
sudo systemctl enable --now sc25-relay
```

---

## 4. Configurar el firewall (SO y proveedor cloud)

Debes abrir dos elementos **UDP** entrantes:
- **`40199/udp`**: canal de control/túnel entre `sc25-host` y el relay.
- **`41000:45000/udp`**: puertos públicos de salas a los que se conectan los jugadores de Survivalcraft 2.5.

### Opción A: `ufw` (Ubuntu / Debian)

```bash
sudo ufw allow 40199/udp comment 'sc25-relay control'
sudo ufw allow 41000:45000/udp comment 'sc25-relay public rooms'
sudo ufw status verbose
```

### Opción B: `iptables`

> **Nota para Oracle Cloud (Ubuntu/Oracle Linux):** las imágenes por defecto suelen incluir una regla `REJECT` al final de la cadena `INPUT`. Usa `-I INPUT` (insertar) o coloca las reglas **antes** del `REJECT`, y persiste los cambios con `netfilter-persistent`.

```bash
sudo iptables -I INPUT -p udp --dport 40199 -j ACCEPT
sudo iptables -I INPUT -p udp --dport 41000:45000 -j ACCEPT

# Persistir reglas en Debian/Ubuntu (si tienes iptables-persistent instalado):
sudo netfilter-persistent save
```

### Firewall del proveedor cloud (OBLIGATORIO)

Abrir los puertos dentro del VPS no basta si el firewall externo del proveedor los bloquea. Agrega estas mismas reglas entrantes UDP (`0.0.0.0/0`) en tu panel cloud:

- **Oracle Cloud (OCI):** *Networking → Virtual Cloud Networks → tu VCN → Security Lists → Ingress Rules* → Protocolo **UDP**, puertos destino `40199` y `41000-45000`.
- **AWS EC2:** *Security Groups → Inbound Rules* → Custom UDP `40199` y `41000-45000` desde `0.0.0.0/0`.
- **Otros VPS (Hetzner / DigitalOcean / Vultr):** abre `40199/udp` y `41000-45000/udp` en el Cloud Firewall si está activo.

---

## 5. Configurar DNS (registro A solo-DNS)

Si vas a usar un subdominio (por ejemplo `relay.laniatek.online`):

1. Crea un registro **DNS `A`** apuntando a la **IPv4 pública** del VPS.
2. Si usas **Cloudflare**, deja el registro en modo **Solo DNS (nube gris)** — el proxy naranja de Cloudflare no reenvía tráfico UDP arbitrario.

---

## 6. Verificación operativa

Comprueba que el servicio está activo, escuchando en UDP y sin errores:

```bash
# Estado del servicio systemd
sudo systemctl status sc25-relay

# Logs en tiempo real (salas abiertas, peers, timeouts)
sudo journalctl -u sc25-relay -f

# Verificar que el puerto UDP 40199 está abierto y asociado a sc25-relay
sudo ss -lunp | grep 40199

# Si activaste el servidor HTTP en 127.0.0.1:40299, verifica /health y /api/rooms:
curl -s http://127.0.0.1:40299/health
curl -s -H "Authorization: Bearer <TU_SC25_HTTP_TOKEN>" http://127.0.0.1:40299/api/rooms
```

Desde tu PC Windows con Survivalcraft 2.5 hosteando un mundo, ejecuta:

```powershell
.\sc25-host.exe --relay relay.laniatek.online:40199
```

(O haz doble clic directamente en `sc25-host.exe` si tu dominio por defecto es `relay.laniatek.online:40199`.)
