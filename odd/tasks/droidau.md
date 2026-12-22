Objective: Build `droidau`, a Rust CLI + modern TUI receiver/bridge for streaming Android camera (`v4l2loopback`) and audio (PipeWire/PulseAudio) to Arch Linux via USB (`adb`) or Wi-Fi, with background daemon supervision and native Arch Linux `PKGBUILD` packaging.
Branch: feat/droidau | Delivery strategy: ask-on-risk (running count: 4,021 authored lines; Slices: `29f44e9` T1, `84a1200` T2, `7234d1e` T3, `9fc5814` T4, `5f3e91a` T5)
Test runner: cargo test && cargo clippy --all-targets -- -D warnings && cargo build --release

## Specs

- **S1**: "`droidau` debe ser un binario CLI + TUI que **orqueste herramientas reales de Linux** (no reimplementar codecs ni ADB desde cero)"
- **S2**: "**Cámara virtual:** `v4l2loopback` (`/dev/video*`, idealmente configurable, por defecto `/dev/video10`)."
- **S3**: "**Audio virtual:** PipeWire/PulseAudio vía `pipewire-pulse` o `pactl` (creando opcionalmente un *null-sink* / fuente virtual dedicada `droidau_audio` para no mezclar con `default`)."
- **S4**: "**Transporte:** Modo **USB**: gestionar `adb devices`, validar que haya dispositivo autorizado y configurar `adb forward tcp:<puerto> tcp:<puerto>` (y limpiar forwards al detener). Modo **Wi-Fi**: conectar a `<host>:<video_port>` y `<host>:<audio_port>` validando formato de IP/puerto."
- **S5**: "**Streaming:** lanzar y supervisar subprocesos `ffmpeg` (video y audio) con `-fflags nobuffer -flags low_delay`, capturando `stderr` en logs en lugar de ensuciar la TUI."
- **S6**: "Si se ejecuta `droidau` sin subcomandos (o `droidau tui`), abrir una interfaz TUI moderna con bordes redondeados, colores oscuros sobrios y barra inferior de atajos"
- **S7**: "Selector de modo: **USB (ADB)** o **Wi-Fi** (con campo editable para IP del teléfono, puertos de video/audio y ruta `/dev/video*`)."
- **S8**: "Panel de estado en vivo: estado del daemon (`Corriendo / Detenido`), PID, estado de `adb`, existencia del dispositivo `v4l2loopback`, estado de `ffmpeg` (video/audio) y tiempo activo."
- **S9**: "Panel de logs en vivo leyendo las últimas líneas del archivo de log (`~/.local/state/droidau/droidau.log` o `$XDG_RUNTIME_DIR/droidau/droidau.log`)."
- **S10**: "Controles por teclado: `Tab` cambiar sección, `s` iniciar/detener, `d` mandar a segundo plano (daemon) sin cortar el stream al salir de la TUI, `m` alternar USB/Wi-Fi, `r` refrescar estado y `q` salir."
- **S11**: "Restaurar SIEMPRE la terminal (raw mode / alternate screen) mediante un `Drop` guard y un `panic` hook para no dejar el TTY roto si ocurre un error."
- **S12**: "Implementar subcomandos con `clap`: `droidau tui` (acción por defecto si no hay argumentos). `droidau start --mode <usb|wifi> [--host <IP>] [--video-port 4747] [--audio-port 4748] [--video-dev /dev/video10] [--daemon]` `droidau stop` (terminar de forma limpia el proceso principal y los hijos `ffmpeg`, limpiar `adb forward` y el archivo PID). `droidau status` (verificar si el PID realmente sigue vivo en `/proc/<pid>` y detectar PIDs huérfanos). `droidau logs` (mostrar las últimas líneas del log)."
- **S13**: "Usar `$XDG_RUNTIME_DIR/droidau/` (con fallback a `/tmp/droidau-<uid>/`) para `droidau.pid` y `droidau.log`."
- **S14**: "Manejar señales (`SIGTERM`, `SIGINT`) para no dejar procesos `ffmpeg` zombis ni huérfanos."
- **S15**: "Incluye un directorio `packaging/arch/` con: `PKGBUILD` listo para `makepkg -si` que compile el binario con `cargo build --release --locked` (o `--release`), declare correctamente `depends` (`ffmpeg`, `android-tools`, `v4l2loopback-dkms`, `pipewire-pulse` o `libpulse`) y `makedepends` (`rust`, `cargo`), e instale: El binario en `/usr/bin/droidau`. Una unidad opcional `systemd --user` en `/usr/lib/systemd/user/droidau.service`. Un archivo de licencia en `/usr/share/licenses/droidau/`. `droidau.install` (opcional) con mensajes `post_install` / `post_remove` claros indicando cómo cargar `v4l2loopback` si no está activo y cómo habilitar/deshabilitar el servicio de usuario. De forma que desinstalarlo sea literalmente: `sudo pacman -Rns droidau` (sin dejar binarios sueltos en `/usr/local/bin` ni archivos huérfanos)."
- **S16**: "Incluye también en el `README.md` los comandos exactos para compilar, instalar con `makepkg -si`, probar y desinstalar con `sudo pacman -Rns droidau`." / "Documentar explícitamente en el `README.md` que `droidau` es el **receptor/puente en Linux** y qué protocolo/formato espera recibir desde el teléfono Android (por ejemplo, stream MJPEG/H264 por TCP para video y PCM/Opus por TCP para audio)."
- **S17**: "Organizar en módulos claros: `src/main.rs`, `src/cli.rs`, `src/config.rs`, `src/backend.rs` (adb, ffmpeg, v4l2, pipewire), `src/daemon.rs`, `src/tui.rs`. Verificar que todas las dependencias en `Cargo.toml` sean versiones vigentes y compatibles (`ratatui`, `crossterm`, `clap`, `anyhow`, `serde`, `toml`, `nix` o `ctrlc` para señales). No usar imports obsoletos de `tui-rs`."
- **S18**: "No usar `.unwrap()` en rutas de entrada de usuario, procesos externos ni archivos. Validar que `ffmpeg`, `adb` y `/dev/video*` existan y mostrar errores claros y accionables tanto en CLI como en la TUI. Ejecutar `cargo check`, `cargo clippy` y `cargo build --release` sin errores ni warnings críticos."

## Tasks

- **T1** (`S2`, `S4`, `S12`, `S13`, `S17`, `S18`) | route: parent-inline | status: done | commit: `29f44e9` (RED/GREEN 6/6 tests) — Initialize crate `Cargo.toml`, `src/config.rs` (validation, TOML config, `$XDG_RUNTIME_DIR/droidau/` with `/tmp/droidau-<uid>/` fallback), and `src/cli.rs` (`clap` parser for `tui`, `start`, `stop`, `status`, `logs`) with unit tests.
- **T2** (`S1`, `S2`, `S3`, `S4`, `S5`, `S17`, `S18`) | route: parent-inline | status: done | commit: `84a1200` (RED/GREEN 10/10 tests) — Implement `src/backend.rs` (`adb devices` check & `adb forward` setup/cleanup, `v4l2loopback` node check, `pactl` `droidau_audio` virtual sink/source lifecycle, `ffmpeg` low-latency video/audio builders capturing `stderr` to log) with mock-backed unit tests.
- **T3** (`S5`, `S12`, `S13`, `S14`, `S17`, `S18`) | route: parent-inline (Risk: item 4 — concurrency/signals) | status: done | commit: `7234d1e` (RED/GREEN 13/13 unit+e2e tests) — Implement `src/daemon.rs` and `src/main.rs` CLI lifecycle (`start --daemon`, `setsid` supervisor, `/proc/<pid>` alive & orphan PID detection, `SIGTERM`/`SIGINT` clean child teardown, `stop`, `status`, `logs`) with integration tests.
- **T4** (`S6`, `S7`, `S8`, `S9`, `S10`, `S11`, `S17`, `S18`) | route: parent-inline | status: done | commit: `9fc5814` (RED/GREEN 16/16 tests + visual PNG verification 140x36 & 80x24) — Implement `src/tui.rs` (`ratatui` + `crossterm`, `Drop` guard + `panic` hook TTY restore, rounded dark theme, USB/Wi-Fi editable fields, live status `Corriendo / Detenido`, live log tail, `Tab`/`s`/`d`/`m`/`r`/`q`, seamless `d` background detach) with render tests.
- **T5** (`S15`, `S16`, `S18`) | route: parent-inline (Risk: item 5 — Arch Linux PKGBUILD & systemd unit) | status: done | commit: `5f3e91a` (`cargo build --release --locked`, `clippy`, `16/16` tests, `makepkg` archive verified; `gentle-ai-verify` unavailable: `gemini-4-argon` 404) — Add `LICENSE`, `packaging/arch/PKGBUILD`, `packaging/arch/droidau.install`, `packaging/arch/droidau.service`, and `README.md`; verify `cargo check`, `cargo clippy`, `cargo test`, `cargo build --release`, and `makepkg` build.
- **T6** (`S1`, `S4`, `S5`, `S7`, `S14`, `S15`, `S18`) | route: parent-inline (Risk: item 4 & 5) | status: partial (code + 15/15 unit/e2e + clippy + makepkg verified; independent `gentle-ai-verify` `mxywu5qv-1-ym3x` unavailable: `models/gemini-4-argon` HTTP 404) | commit: `201f5cb` — Fix `0-byte EOF` / `ffmpeg exit 234` by integrating zero-APK Android Camera2 H.264 + Mic PCM 48kHz bridge via `scrcpy-server`, `/proc/net/unix` socket readiness sync, automatic Wireless ADB (`adb tcpip 5555` + `adb connect <IP>:5555`) for Wi-Fi mode, front/back camera selector, `use_wallclock_as_timestamps`, and Arch `modules-load.d`/`modprobe.d` + `scrcpy` packaging dependency.
- **T7** (`S4`, `S5`, `S12`, `S16`) | route: parent-inline | status: done (live `/dev/video10` + PipeWire `droidau_audio` verified over USB & Wi-Fi in `v0.2.1`) | commit: `201f5cb` — Live hardware verification on connected Android device (`27dc5f56`) over USB and Wi-Fi (`192.168.1.191`), update `README.md` with step-by-step usage guide and root-cause explanation, and push fixes to GitHub.
- **T8** (`S4`, `S5`, `S12`, `S14`, `S18`) | route: parent-inline (Risk: item 4 & 5) | status: partial (`9daf11a`: RED/GREEN `16/16` unit+e2e tests, `clippy` clean, live `./target/release/droidau` USB front cam + Wi-Fi back cam -> `/dev/video10` consumer readback & PipeWire `droidau_audio` + GitHub push verified; independent `gentle-ai-verify` `mxyxl6ch-1-lce0` unavailable: `models/gemini-4-argon` HTTP 404) | commit: `9daf11a` — Fix 5s TCP `Connection timed out`, raise Android abstract-socket wait to 15s, fix supervisor reconnect loop & half-open agent cleanup when an iteration fails, verify `./target/release/droidau` v0.2.1 live against real `/dev/video10` + PipeWire `droidau_audio` over USB and Wi-Fi, and push to GitHub.

## Log

- **L1** (2026-12-21): Original user request verbatim:
  Construye `droidau`, una herramienta en Rust con interfaz TUI moderna para retransmitir cámara y audio desde un teléfono Android hacia Linux (Arch Linux) vía cable USB (`adb`) o Wi-Fi, con soporte para correr en segundo plano (daemon) y empaquetado nativo para Arch Linux (`PKGBUILD`) para instalarla y desinstalarla limpiamente con `pacman`.

  ### 1. Arquitectura y dependencias del sistema
  - `droidau` debe ser un binario CLI + TUI que **orqueste herramientas reales de Linux** (no reimplementar codecs ni ADB desde cero):
    - **Cámara virtual:** `v4l2loopback` (`/dev/video*`, idealmente configurable, por defecto `/dev/video10`).
    - **Audio virtual:** PipeWire/PulseAudio vía `pipewire-pulse` o `pactl` (creando opcionalmente un *null-sink* / fuente virtual dedicada `droidau_audio` para no mezclar con `default`).
    - **Transporte:**
      - Modo **USB**: gestionar `adb devices`, validar que haya dispositivo autorizado y configurar `adb forward tcp:<puerto> tcp:<puerto>` (y limpiar forwards al detener).
      - Modo **Wi-Fi**: conectar a `<host>:<video_port>` y `<host>:<audio_port>` validando formato de IP/puerto.
    - **Streaming:** lanzar y supervisar subprocesos `ffmpeg` (video y audio) con `-fflags nobuffer -flags low_delay`, capturando `stderr` en logs en lugar de ensuciar la TUI.

  ### 2. Interfaz TUI (`ratatui` + `crossterm`)
  - Si se ejecuta `droidau` sin subcomandos (o `droidau tui`), abrir una interfaz TUI moderna con bordes redondeados, colores oscuros sobrios y barra inferior de atajos:
    - Selector de modo: **USB (ADB)** o **Wi-Fi** (con campo editable para IP del teléfono, puertos de video/audio y ruta `/dev/video*`).
    - Panel de estado en vivo: estado del daemon (`Corriendo / Detenido`), PID, estado de `adb`, existencia del dispositivo `v4l2loopback`, estado de `ffmpeg` (video/audio) y tiempo activo.
    - Panel de logs en vivo leyendo las últimas líneas del archivo de log (`~/.local/state/droidau/droidau.log` o `$XDG_RUNTIME_DIR/droidau/droidau.log`).
    - Controles por teclado: `Tab` cambiar sección, `s` iniciar/detener, `d` mandar a segundo plano (daemon) sin cortar el stream al salir de la TUI, `m` alternar USB/Wi-Fi, `r` refrescar estado y `q` salir.
  - Restaurar SIEMPRE la terminal (raw mode / alternate screen) mediante un `Drop` guard y un `panic` hook para no dejar el TTY roto si ocurre un error.

  ### 3. Modo CLI y segundo plano (Daemon)
  - Implementar subcomandos con `clap`:
    - `droidau tui` (acción por defecto si no hay argumentos).
    - `droidau start --mode <usb|wifi> [--host <IP>] [--video-port 4747] [--audio-port 4748] [--video-dev /dev/video10] [--daemon]`
    - `droidau stop` (terminar de forma limpia el proceso principal y los hijos `ffmpeg`, limpiar `adb forward` y el archivo PID).
    - `droidau status` (verificar si el PID realmente sigue vivo en `/proc/<pid>` y detectar PIDs huérfanos).
    - `droidau logs` (mostrar las últimas líneas del log).
  - Usar `$XDG_RUNTIME_DIR/droidau/` (con fallback a `/tmp/droidau-<uid>/`) para `droidau.pid` y `droidau.log`.
  - Manejar señales (`SIGTERM`, `SIGINT`) para no dejar procesos `ffmpeg` zombis ni huérfanos.

  ### 4. Empaquetado nativo para Arch Linux (instalar y desinstalar con `pacman`)
  - Incluye un directorio `packaging/arch/` con:
    - `PKGBUILD` listo para `makepkg -si` que compile el binario con `cargo build --release --locked` (o `--release`), declare correctamente `depends` (`ffmpeg`, `android-tools`, `v4l2loopback-dkms`, `pipewire-pulse` o `libpulse`) y `makedepends` (`rust`, `cargo`), e instale:
      - El binario en `/usr/bin/droidau`.
      - Una unidad opcional `systemd --user` en `/usr/lib/systemd/user/droidau.service`.
      - Un archivo de licencia en `/usr/share/licenses/droidau/`.
    - `droidau.install` (opcional) con mensajes `post_install` / `post_remove` claros indicando cómo cargar `v4l2loopback` si no está activo y cómo habilitar/deshabilitar el servicio de usuario.
  - De forma que desinstalarlo sea literalmente: `sudo pacman -Rns droidau` (sin dejar binarios sueltos en `/usr/local/bin` ni archivos huérfanos).
  - Incluye también en el `README.md` los comandos exactos para compilar, instalar con `makepkg -si`, probar y desinstalar con `sudo pacman -Rns droidau`.

  ### 5. Estructura del proyecto y criterios de calidad (evitar errores)
  - Organizar en módulos claros: `src/main.rs`, `src/cli.rs`, `src/config.rs`, `src/backend.rs` (adb, ffmpeg, v4l2, pipewire), `src/daemon.rs`, `src/tui.rs`.
  - Verificar que todas las dependencias en `Cargo.toml` sean versiones vigentes y compatibles (`ratatui`, `crossterm`, `clap`, `anyhow`, `serde`, `toml`, `nix` o `ctrlc` para señales). No usar imports obsoletos de `tui-rs`.
  - No usar `.unwrap()` en rutas de entrada de usuario, procesos externos ni archivos. Validar que `ffmpeg`, `adb` y `/dev/video*` existan y mostrar errores claros y accionables tanto en CLI como en la TUI.
  - Ejecutar `cargo check`, `cargo clippy` y `cargo build --release` sin errores ni warnings críticos.
  - Documentar explícitamente en el `README.md` que `droidau` es el **receptor/puente en Linux** y qué protocolo/formato espera recibir desde el teléfono Android (por ejemplo, stream MJPEG/H264 por TCP para video y PCM/Opus por TCP para audio).
- **L2** (2026-12-21): Environment & routing note: `gentle-ai-explore` unavailable (`models/gemini-4-argon` HTTP 404); `gentle-ai` CLI not installed (`Receipt-driven development: unknown`). Toolchain verified: `rustc 1.100.1`, `cargo 1.100.1`, `ffmpeg`, `pactl`, `makepkg`, `git` installed (`adb` absent on host, tested via mock PATH binaries and actionable missing-binary errors). Dependent Rust crate modules execute inline on feature branch `feat/droidau` in `/home/armando/Projects/droidau`.
- **L3** (2026-12-21): T1 completed (`29f44e9`, RED 0/6 -> GREEN 6/6 `cargo test`). Slice boundary 1 recorded at `29f44e9` (736 authored lines). Starting T2 (`src/backend.rs`).
- **L4** (2026-12-21): T2 completed (`84a1200`, RED 6/10 -> GREEN 10/10 `cargo test`). Slice boundary 2 recorded at `84a1200` (1,450 authored lines). Starting T3 (`src/daemon.rs` + `src/main.rs`).
- **L5** (2026-12-21): T3 completed (`7234d1e`, RED 10/12 -> GREEN 12/12 unit + 1/1 CLI e2e integration test). Dedicated commit isolates Risk item 4 (concurrency/signals/process cleanup). Starting T4 (`src/tui.rs`).
- **L6** (2026-12-22): `gentle-ai-worker` delegation attempted at context backstop returned `Writer repository preparation was unavailable` (session cwd `/home/armando/Projects` is not a git root). Completed T4 inline (`9fc5814`, RED 0/2 -> GREEN 16/16 tests, `cargo clippy --all-targets -- -D warnings` clean, visual loop PNG check at 140x36 and 80x24 fixed missing Dingbat glyphs `✓`/`✗` -> `●`/`×` and removed 2 blank rows). Starting T5 (Arch Linux packaging + README).
- **L7** (2026-12-22): T5 committed (`5f3e91a`): `cargo check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` (16/16), `cargo build --release --locked`, and `makepkg --nodeps -f` package archive verified (`/usr/bin/droidau`, `/usr/lib/systemd/user/droidau.service`, `/usr/share/licenses/droidau/LICENSE`, `.INSTALL`). Independent verifier `gentle-ai-verify` launched (`mxy4rzeo-2-1s21`).
- **L8** (2026-12-22): `gentle-ai-verify` (`mxy4rzeo-2-1s21`) reported unavailable (`models/gemini-4-argon` HTTP 404, not retried per ODD Step 7). Parent ran full release spot-checks: 0 `.unwrap()` in `src/`, `$XDG_RUNTIME_DIR` unset fallback `/tmp/droidau-1000` verified, actionable missing-device/binary diagnostics verified, `16/16` unit+e2e tests and `makepkg` verified. Feature complete on `feat/droidau`.
- **L9** (2026-12-22): User bug report & hardware verification request verbatim: "arregla esto: [Logs showing Stream #0:0: Video: mjpeg, none... Output file does not contain any stream / Error opening output file /dev/video10: Invalid argument (exit status: 234) and pulse Output file is empty (exit status: 0)] y luego haz un test, pruebalo con el dispositivo conectado via usb y luego wifi para saber si anda todo correctamente luego si esta funcionando todo correctamente, subelo a github con las correciones y tambien pon como se usa paso a paso. menciona los errores que tenia". Root causes reproduced on Xiaomi Redmi `220333QL` (`27dc5f56`, Wi-Fi `192.168.1.191`, Android 17): (1) no emitter listening on phone ports 4747/4748 caused `adb forward` 0-byte EOF; (2) `-analyzeduration 0` + missing `-use_wallclock_as_timestamps 1` + `-fflags nobuffer` dropping initial H.264 IDR without `i-frame-interval=1`; (3) 44.1kHz mono vs Android native 48kHz stereo PCM; (4) Wi-Fi mode needed automatic Wireless ADB `tcpip 5555` + `adb connect`. Proven live over USB and Wi-Fi with `scrcpy-server` v5.1 (`raw_stream=true`).
- **L10** (2026-12-22): Completed T6 & T7 (`v0.2.0`): fixed 40KB H.264 IDR probe truncation with `-probesize 1048576 -analyzeduration 3000000` + `video_codec_options=i-frame-interval=1` + `-use_wallclock_as_timestamps 1`. Verified `14/14` unit + `1/1` USB+Wi-Fi e2e tests, `cargo clippy --all-targets -- -D warnings`, `makepkg` `droidau-0.2.0-1`, and live hardware streaming on Xiaomi Redmi `220333QL` over USB (`27dc5f56`, back camera 1280x720 + mic 960KiB -> PipeWire `droidau_audio`, exit 0) and Wi-Fi (`192.168.1.191:5555`, front camera 1280x720 + mic 960KiB -> PipeWire `droidau_audio`, exit 0). Added `/usr/lib/modules-load.d/droidau.conf` + `/usr/lib/modprobe.d/droidau.conf` to `PKGBUILD` so `/dev/video10` persists across reboots.
- **L11** (2026-12-22): Independent verifier `gentle-ai-verify` (`mxywu5qv-1-ym3x`) on candidate `201f5cb` returned unavailable (`models/gemini-4-argon` HTTP 404). Recorded `status: partial` for missing independent-verifier proof and unloaded `/dev/video10` kernel module (`sudo` password required).
- **L12** (2026-12-22): User reported front-camera log (`Camera capture failed: frame 36..39`, `Connection timed out`, `Tiempo agotado esperando socket`, and stuck `Reconectando / en espera`) and requested: "aplica esos arreglos y luego comprueba que todo ande correctamente y luego subelo github". Starting T8 (`v0.2.1`).
- **L13** (2026-12-22): T8 (`v0.2.1`, `9daf11a`) implemented & verified: RED 13/15 -> GREEN 16/16 unit+e2e tests, `cargo clippy --all-targets -- -D warnings` clean, live `./target/release/droidau` daemon verified over USB (`27dc5f56` front camera -> `/dev/video10` `1280x720@30fps` 5 frames read back in 0.15s + PipeWire `droidau_audio` active) and Wi-Fi (`192.168.1.191:5555` back camera -> `/dev/video10` `1280x720@30fps` 5 frames read back in 0.45s + PipeWire `droidau_audio` active), both cleanly stopped.
- **L14** (2026-12-22): Independent verifier `gentle-ai-verify` (`mxyxl6ch-1-lce0`) on `9daf11a` returned unavailable (`models/gemini-4-argon` HTTP 404). Recorded `status: partial` for missing external subagent verification proof.

- **L15** (2026-12-22): User reported audio issue: "cuando hablo se escucha mi voz" (loopback) y WhatsApp no detecta el micrófono virtual. **Fix aplicado** (modelo: **Nemotron 3 Ultra 550B A55B**):
  1. **Cambio `module-remap-source` → `module-virtual-source` + `module-loopback`** en `setup_virtual_audio()` (`src/backend.rs`): crea fuente virtual dedicada con propiedades correctas para PipeWire/WhatsApp:
     - `media.class=Audio/Source/Virtual` (reconocido como micrófono virtual)
     - `device.icon_name=audio-input-microphone` (icono de micrófono)
     - `node.name=output.droidau_audio_mic` (nombre estándar PipeWire)
     - `format=s16le`, `rate=48000`, `channels=1` (mono, compatible)
  2. **Audio ffmpeg downmix a mono** (`-ac 1` en `build_audio_ffmpeg_args`): Android envía stereo 48kHz, ffmpeg downmixea a mono para el micrófono virtual.
  3. **Loopback controlado** (`module-loopback` con `latency_msec=1`): conecta `droidau_audio.monitor` → `output.droidau_audio_mic` sin loopback audible local.
  4. **Verificación**: 16/16 tests pasan, `clippy` limpio, build release OK, probado en vivo: `/dev/video10` 1280x720@30fps + `output.droidau_audio_mic` mono 48kHz capturando audio del Android, limpieza completa al `stop`.
