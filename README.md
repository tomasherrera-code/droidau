# 📱🎥 droidau — Receptor de Cámara y Audio Android para Arch Linux 🦀🐧

> 🤖 **Proyecto de uso personal creado con IA:** Esta herramienta fue diseñada y construida para uso personal asistida por inteligencia artificial con **el modelo Gemini Carbon de Antigravity**, siguiendo un flujo estructurado de arquitectura, tests y verificación visual en terminal.

`droidau` es un **receptor y puente nativo en Linux** (CLI + interfaz **TUI moderna** escrita en Rust) para retransmitir cámara y micrófono en tiempo real desde un teléfono Android hacia **Arch Linux** vía **cable USB (`adb forward`)** o **Wi-Fi (TCP)**:

- 📷 **Cámara virtual:** inyecta el video en **`v4l2loopback`** (por defecto `/dev/video10`, listo para OBS, Meet, Zoom o Discord).
- 🎙️ **Audio virtual aislado:** crea automáticamente un *null-sink* y micrófono virtual dedicado **`droidau_audio`** en **PipeWire / PulseAudio** (`pactl`) para no mezclar el micrófono del teléfono con el audio `default` de tu escritorio.
- ⚡ **Baja latencia y segundo plano:** supervisa subprocesos `ffmpeg` (`-fflags nobuffer -flags low_delay`), soporta ejecución desacoplada como **daemon** (`setsid`) y permite pasar de la TUI a segundo plano con la tecla `d` **sin cortar un solo frame del stream**.
- 📦 **100% ciudadano nativo de Arch Linux:** incluye `PKGBUILD` y unidad `systemd --user` para instalar con `makepkg -si` y desinstalar limpiamente con `sudo pacman -Rns droidau`.

---

## 💡 ¿Cómo nació la idea a partir del prompt?

La idea surgió de una necesidad concreta de uso personal en **Arch Linux**: reutilizar la cámara y el micrófono de un teléfono Android con baja latencia desde la terminal, evitando clientes propietarios pesados o scripts sueltos en `/usr/local/bin` que dejan procesos `ffmpeg` huérfanos y ensucian el sistema.

En lugar de pedir código improvisado, el proyecto nació a partir de un **prompt arquitectónico detallado** entregado al **modelo Gemini Carbon de Antigravity**, definiendo 5 reglas de diseño claras:

1. 🛠️ **Orquestar herramientas reales de Linux** (`v4l2loopback`, `pactl` / PipeWire, `adb`, `ffmpeg`) en vez de reinventar códecs o el protocolo ADB desde cero.
2. 🖥️ **TUI moderna y a prueba de fallos** (`ratatui` + `crossterm`) con bordes redondeados, colores oscuros sobrios, panel de estado y logs en vivo, y restauración garantizada del TTY (`Drop` guard + `panic` hook).
3. 🔄 **Daemon real en Linux:** control de sesión con `setsid`, manejo limpio de señales (`SIGTERM`, `SIGINT`), verificación de procesos vivos en `/proc/<pid>` y detección de PIDs huérfanos.
4. 📦 **Empaquetado limpio para `pacman`:** nada de binarios huérfanos; todo gestionado por `PKGBUILD` para que instalar y desinstalar sea estándar en Arch.
5. 🦀 **Calidad estricta en Rust:** arquitectura modular (`main`, `cli`, `config`, `backend`, `daemon`, `tui`), cero `.unwrap()` en todo el código (`#![deny(clippy::unwrap_used)]`), tests de integración y validación con `clippy`.

<details>
<summary>📜 <b>Ver los pilares del prompt original con el que se construyó</b></summary>

<br>

- **Objetivo:** Construir `droidau`, herramienta CLI + TUI en Rust para retransmitir cámara y audio desde Android hacia Arch Linux por USB (`adb`) o Wi-Fi, con modo daemon y `PKGBUILD` nativo.
- **Transporte y streaming:** `adb devices` + `adb forward` en USB, validación estricta IP/puertos en Wi-Fi, y `ffmpeg` con `-fflags nobuffer -flags low_delay` volcando `stderr` a `$XDG_RUNTIME_DIR/droidau/droidau.log`.
- **Controles TUI:** `Tab` (sección), `s` (iniciar/detener), `d` (mandar a segundo plano sin cortar el stream), `m` (alternar USB/Wi-Fi), `r` (refrescar), `q` (salir).
- **Subcomandos CLI:** `droidau tui`, `droidau start`, `droidau stop`, `droidau status`, `droidau logs`.
- **Ciclo en Arch Linux:** instalar con `makepkg -si` (`/usr/bin/droidau`, `/usr/lib/systemd/user/droidau.service`, licencia MIT) y desinstalar con `sudo pacman -Rns droidau`.

</details>

---

## 🐧📦 Instalación en Arch Linux

> 💡 **Nota previa para `v4l2loopback-dkms`:** asegurate de tener instalados los headers de tu kernel actual (por ejemplo `sudo pacman -S linux-headers` o `linux-zen-headers`) para que DKMS compile el módulo de cámara virtual sin problemas.

### 1️⃣ Clonar el repositorio e instalar con `makepkg`

`makepkg -si` resuelve las dependencias oficiales (`ffmpeg`, `android-tools`, `v4l2loopback-dkms`, `pipewire-pulse`, `libpulse`, `rust`, `cargo`), compila el binario optimizado con `cargo build --release --locked` y lo registra en `pacman`:

```bash
git clone https://github.com/tomasherrera-code/droidau.git
cd droidau/packaging/arch
makepkg -si
```

### 2️⃣ Activar el módulo de cámara virtual (`v4l2loopback`)

Cargá el dispositivo `/dev/video10` en el kernel:

```bash
sudo modprobe v4l2loopback video_nr=10 card_label="Droidau Camera" exclusive_caps=1
```

*(Opcional)* Si querés que `/dev/video10` se cargue automáticamente cada vez que encendés Arch Linux:

```bash
echo "v4l2loopback" | sudo tee /etc/modules-load.d/droidau.conf
echo 'options v4l2loopback video_nr=10 card_label="Droidau Camera" exclusive_caps=1' | sudo tee /etc/modprobe.d/droidau.conf
```

### 3️⃣ ¡Ejecutar `droidau`! 🚀

```bash
# Abrir la interfaz interactiva TUI
droidau
```

### 🧹 Desinstalación limpia con `pacman`

Como todo el paquete está gestionado por `pacman`, desinstalarlo no deja ningún archivo suelto en tu sistema:

```bash
# Si habilitaste el servicio opcional de usuario, desactivalo primero:
systemctl --user disable --now droidau.service 2>/dev/null || true

# Desinstalar droidau y sus dependencias huérfanas:
sudo pacman -Rns droidau
```

---

## ⌨️ Uso de la Interfaz TUI y Comandos CLI

### Atajos en la TUI (`droidau` o `droidau tui`)

| Tecla | Acción |
|-------|--------|
| `Tab` / `Shift+Tab` | Cambiar de sección (`Configuración` → `Estado en vivo` → `Logs en vivo`) |
| `↑`/`↓` o `j`/`k` | Moverse entre campos editables o desplazar los logs |
| `Enter` o `e` | Editar el campo seleccionado (`Host / IP`, `Puerto video`, `Puerto audio`, `/dev/video*`) o alternar opción |
| `m` | Alternar modo **USB (ADB)** ↔ **Wi-Fi** |
| `s` | Iniciar o detener la retransmisión |
| `d` | **Mandar a segundo plano (daemon)** y cerrar la TUI **sin cortar el stream** |
| `r` | Refrescar estado en vivo (`adb`, `/proc/<pid>`, `v4l2loopback`, logs) |
| `q` / `Ctrl+C` | Salir de la TUI restaurando siempre la terminal |

### Comandos CLI y Modo Daemon

```bash
# Iniciar por cable USB (ADB) en segundo plano (daemon)
droidau start --mode usb --video-port 4747 --audio-port 4748 --video-dev /dev/video10 --daemon

# Iniciar por Wi-Fi validando IP y puertos en segundo plano
droidau start --mode wifi --host 192.168.1.50 --video-port 4747 --audio-port 4748 --video-dev /dev/video10 --daemon

# Consultar estado real (verifica /proc/<pid> y detecta PIDs huérfanos)
droidau status

# Ver últimas líneas del log ($XDG_RUNTIME_DIR/droidau/droidau.log)
droidau logs
droidau logs -n 80

# Detener limpiamente daemon, hijos ffmpeg, adb forward, audio virtual y PID
droidau stop
```

### ⚙️ Servicio opcional con `systemd --user`

El paquete instala `/usr/lib/systemd/user/droidau.service`:

```bash
systemctl --user daemon-reload
systemctl --user enable --now droidau.service
systemctl --user status droidau.service
```

Para personalizar el modo o la IP del servicio sin editar archivos de `/usr/lib`, creá `~/.config/droidau/droidau.env`:

```ini
DROIDAU_ARGS=--mode wifi --host 192.168.1.50 --video-port 4747 --audio-port 4748 --video-dev /dev/video10
```

---

## 📡 Protocolo esperado desde el teléfono Android

`droidau` funciona como **receptor/puente en Linux**. Espera que la app o servidor emisor en Android exponga sockets TCP para video y audio:

| Canal | Puerto por defecto | Modo USB (`--mode usb`) | Modo Wi-Fi (`--mode wifi`) | Salida en Linux |
|-------|--------------------|-------------------------|----------------------------|-----------------|
| 🎥 **Video** | `4747` | `adb forward tcp:4747 tcp:4747` → `tcp://127.0.0.1:4747` | `tcp://<IP_ANDROID>:4747` | `/dev/video10` (`v4l2loopback`, `yuv420p`) |
| 🎙️ **Audio** | `4748` | `adb forward tcp:4748 tcp:4748` → `tcp://127.0.0.1:4748` | `tcp://<IP_ANDROID>:4748` | Sink virtual `droidau_audio` (PipeWire/PulseAudio) |

- **Formatos de video (`--video-format`, por defecto `mjpeg`):** `mjpeg`, `h264` (Annex-B crudo), `mpegts` o `auto`.
- **Formatos de audio (`--audio-format`, por defecto `s16le`):** `s16le` (PCM 16-bit LE, `44100 Hz`, mono), `opus`, `ogg`, `aac`, `mp3` o `auto`.
- **Solo cámara (sin audio):** agregá `--no-audio` en `droidau start`.

---

## 🛠️ Compilación manual y prueba rápida sin teléfono

Si querés compilar desde el código fuente sin instalar el paquete todavía:

```bash
cargo check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
```

Para probar la cámara virtual localmente simulando un emisor Android por TCP:

```bash
# 1. Cargar v4l2loopback
sudo modprobe v4l2loopback video_nr=10 card_label="Droidau Camera" exclusive_caps=1

# 2. En otra terminal, emitir un patrón de prueba MJPEG en TCP 4747
ffmpeg -re -f lavfi -i testsrc=size=1280x720:rate=30 -f mjpeg "tcp://127.0.0.1:4747?listen=1"

# 3. Conectar droidau al emisor local en segundo plano
./target/release/droidau start --mode wifi --host 127.0.0.1 --no-audio --daemon
./target/release/droidau status

# 4. Visualizar la cámara virtual /dev/video10
ffplay /dev/video10

# 5. Detener limpiamente
./target/release/droidau stop
```

---

## 📄 Licencia

Distribuido bajo licencia [MIT](LICENSE).
