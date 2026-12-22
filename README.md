# droidau

`droidau` es el **receptor/puente en Linux** (con CLI + interfaz TUI moderna en Rust) para recibir video y audio en tiempo real desde un teléfono Android hacia Arch Linux vía **cable USB (`adb forward`)** o **Wi-Fi (TCP)**, inyectando el video en una cámara virtual **`v4l2loopback`** y el audio en un sink/fuente virtual dedicada de **PipeWire / PulseAudio** (`droidau_audio`).

No reimplementa códecs ni ADB desde cero: orquesta y supervisa de forma segura las herramientas nativas del sistema (`ffmpeg`, `adb`, `v4l2loopback`, `pactl`) con soporte de ejecución desacoplada en segundo plano (`daemon`) y manejo limpio de señales (`SIGTERM`, `SIGINT`).

---

## Inicio rápido en Arch Linux

1. **Instalar con `makepkg` y `pacman`:**

   ```bash
   cd packaging/arch
   makepkg -si
   ```

2. **Activar la cámara virtual `v4l2loopback` (`/dev/video10`):**

   ```bash
   sudo modprobe v4l2loopback video_nr=10 card_label="Droidau Camera" exclusive_caps=1
   ```

3. **Abrir la interfaz interactiva TUI:**

   ```bash
   droidau
   ```

---

## Arquitectura y protocolo esperado desde Android

`droidau` actúa exclusivamente como **receptor y puente en Linux**. Espera que la app o servicio emisor en el teléfono Android exponga dos sockets TCP (uno para video y otro para audio):

| Canal | Puerto por defecto | Transporte USB (`--mode usb`) | Transporte Wi-Fi (`--mode wifi`) | Destino en Linux |
|-------|--------------------|-------------------------------|----------------------------------|------------------|
| **Video** | `4747` | `adb forward tcp:4747 tcp:4747` → `tcp://127.0.0.1:4747` | `tcp://<IP_TELEFONO>:4747` | `/dev/video10` (`v4l2loopback`, `yuv420p`) |
| **Audio** | `4748` | `adb forward tcp:4748 tcp:4748` → `tcp://127.0.0.1:4748` | `tcp://<IP_TELEFONO>:4748` | PipeWire/PulseAudio sink `droidau_audio` |

### Formatos de stream soportados

`droidau` lanza subprocesos `ffmpeg` con banderas de ultra-baja latencia (`-fflags nobuffer -flags low_delay`) y redirige todo `stderr` a `$XDG_RUNTIME_DIR/droidau/droidau.log`:

- **Video (`--video-format`, por defecto `mjpeg`):**
  - `mjpeg`: stream continuo MJPEG sobre TCP (latencia mínima, ideal para cámaras IP/apps Android simples).
  - `h264`: stream Annex-B H.264 crudo sobre TCP (`MediaCodec` Android).
  - `mpegts`: contenedor MPEG-TS con H.264/HEVC sobre TCP.
  - `auto`: autodetección de formato por `ffmpeg`.
- **Audio (`--audio-format`, por defecto `s16le`):**
  - `s16le`: PCM crudo signed 16-bit little-endian, `44100 Hz`, `1` canal (mono).
  - `opus`, `ogg`, `aac`, `mp3` o `auto`: stream de audio comprimido sobre TCP.
- **Aislamiento de audio virtual:**
  - Por defecto `droidau` crea un *null-sink* dedicado `droidau_audio` (y fuente virtual `droidau_audio_mic` / `droidau_audio.monitor`) mediante `pactl` para no mezclar el micrófono del teléfono con el audio `default` de tu escritorio, y descarga los módulos automáticamente al detener el daemon. Puedes seleccionar *Droidau Microphone* / *Monitor of Droidau_Audio* en OBS, Zoom, Meet o Discord.

---

## Uso de la interfaz TUI y CLI

### Interfaz TUI (`droidau` o `droidau tui`)

| Tecla | Acción |
|-------|--------|
| `Tab` / `Shift+Tab` | Cambiar de panel (`Configuración` → `Estado en vivo` → `Logs en vivo`) |
| `↑`/`↓` o `j`/`k` | Navegar campos en `Configuración` o desplazar historial en `Logs` |
| `Enter` o `e` | Editar campo seleccionado (`Host / IP`, `Puerto video`, `Puerto audio`, `Cámara v4l2`) o alternar opción |
| `m` | Alternar transporte **USB (ADB)** / **Wi-Fi** |
| `s` | Iniciar / detener el stream |
| `d` | Mandar a **segundo plano (daemon)** y salir de la TUI **sin cortar el stream** |
| `r` | Refrescar estado en vivo (`adb`, `/proc/<pid>`, `v4l2loopback`, logs) |
| `q` / `Ctrl+C` | Salir de la TUI (restaura siempre el TTY mediante `Drop` guard + `panic` hook) |

### Subcomandos CLI

```bash
# Abrir la TUI (acción por defecto)
droidau
droidau tui

# Iniciar por USB (ADB) en segundo plano (daemon)
droidau start --mode usb --video-port 4747 --audio-port 4748 --video-dev /dev/video10 --daemon

# Iniciar por Wi-Fi validando IP y puertos en segundo plano
droidau start --mode wifi --host 192.168.1.50 --video-port 4747 --audio-port 4748 --video-dev /dev/video10 --daemon

# Consultar estado real verificando /proc/<pid> y detectando PIDs huérfanos
droidau status

# Ver las últimas líneas del log ($XDG_RUNTIME_DIR/droidau/droidau.log)
droidau logs
droidau logs -n 80

# Detener limpiamente el daemon, hijos ffmpeg, adb forward, audio virtual y archivo PID
droidau stop
```

> **Archivos de runtime:** `droidau` utiliza `$XDG_RUNTIME_DIR/droidau/` (con fallback automático a `/tmp/droidau-<uid>/`) para `droidau.pid`, `droidau.log` y `droidau.state.toml`.

---

## Compilación manual, pruebas y verificación

```bash
# Verificar tipos, lints estrictos (sin .unwrap()) y suite de tests
cargo check
cargo clippy --all-targets -- -D warnings
cargo test

# Compilar binario optimizado de producción
cargo build --release
```

### Prueba rápida local (simulando emisor Android por TCP)

Si quieres probar el puente en Linux antes de conectar el teléfono:

```bash
# 1. Cargar v4l2loopback
sudo modprobe v4l2loopback video_nr=10 card_label="Droidau Camera" exclusive_caps=1

# 2. En otra terminal, simular un emisor Android MJPEG en TCP 4747
ffmpeg -re -f lavfi -i testsrc=size=1280x720:rate=30 -f mjpeg "tcp://127.0.0.1:4747?listen=1"

# 3. Iniciar droidau apuntando al emisor local
./target/release/droidau start --mode wifi --host 127.0.0.1 --no-audio --daemon
./target/release/droidau status

# 4. Abrir la cámara virtual /dev/video10 en mpv, ffplay u OBS
ffplay /dev/video10

# 5. Detener limpiamente
./target/release/droidau stop
```

---

## Instalación, servicio `systemd --user` y desinstalación en Arch Linux

### Instalar con `makepkg -si`

`packaging/arch/PKGBUILD` compila con `cargo build --release --locked` e instala únicamente rutas gestionadas por `pacman` (`/usr/bin/droidau`, `/usr/lib/systemd/user/droidau.service` y `/usr/share/licenses/droidau/LICENSE`):

```bash
cd packaging/arch
makepkg -si
```

### (Opcional) Servicio de usuario `systemd --user`

```bash
systemctl --user daemon-reload
systemctl --user enable --now droidau.service
systemctl --user status droidau.service
```

Para personalizar argumentos del servicio sin tocar `/usr/lib/systemd/user/droidau.service`, crea `~/.config/droidau/droidau.env`:

```ini
DROIDAU_ARGS=--mode wifi --host 192.168.1.50 --video-port 4747 --audio-port 4748 --video-dev /dev/video10
```

### Desinstalar limpiamente con `pacman`

```bash
# Si habilitaste el servicio de usuario, desactívalo primero:
systemctl --user disable --now droidau.service 2>/dev/null || true

# Desinstalar el paquete y sus dependencias no utilizadas sin dejar archivos huérfanos:
sudo pacman -Rns droidau
```
