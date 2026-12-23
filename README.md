# 📱🎥 droidau — Cámara y Micrófono Android en Arch Linux (Sin instalar APK) 🦀🐧

> 🤖 **Herramienta de uso personal hecha con IA:** `droidau` fue diseñada y construida para uso personal utilizando inteligencia artificial (**el modelo Gemini Carbon de Antigravity**), combinando arquitectura de sistemas en Linux, tests automatizados, verificación visual de la TUI y pruebas reales sobre hardware Android por USB y Wi-Fi.

`droidau` convierte cualquier teléfono Android (Android 12+) en una **webcam HD (`v4l2loopback`) y micrófono virtual aislado (`PipeWire / PulseAudio`)** en **Arch Linux**, tanto por **cable USB** como por **Wi-Fi**, **sin instalar ninguna aplicación ni APK en el teléfono**:

- 📷 **Cámara virtual `/dev/video10` (`Droidau Camera`):** captura `Camera2` codificada por hardware (`H.264`) desde la lente **trasera o frontal** del teléfono y la inyecta en `v4l2loopback` lista para OBS, Google Meet, Zoom, Discord o navegadores.
- 🎙️ **Micrófono virtual nativo sin eco (`Droidau_Microphone` / `droidau_audio_mic`):** captura el micrófono del teléfono con DSP de voz (`mic-voice-communication`: cancelación de eco acústico AEC, supresión de ruido y control automático de ganancia en Android), enruta el audio exclusivamente hacia un nodo `Audio/Source/Virtual` real en PipeWire (`pw-link` + `-device droidau_audio`, **cero retorno a tus parlantes/auriculares**) y lo promueve automáticamente para **WhatsApp (Web/Desktop), llamadas de Discord**, OBS, Zoom y navegadores.
- 📡 **USB y Wi-Fi automático resiliente:** detecta sola la IP Wi-Fi del teléfono, limpia sesiones `offline`, activa `adb tcpip 5555` + `adb connect` con reintentos automáticos y reconecta sola si el Wi-Fi fluctúa.
- 🖥️ **TUI moderna + Modo Daemon real:** interfaz en `ratatui` + `crossterm` donde podés iniciar con `s`, alternar cámara trasera/frontal con `c` y mandar el stream a **segundo plano con `d` sin cortar un solo cuadro al salir**.
- 📦 **Empaquetado 100% nativo para Arch Linux (`PKGBUILD`):** instala binario, servicio `systemd --user` y carga automática de `v4l2loopback` al arrancar; se desinstala limpio con `sudo pacman -Rns droidau`.

---

## 💡 ¿Cómo nació la idea a partir del prompt?

La idea nació de una necesidad real de uso personal en **Arch Linux**: usar la cámara y el micrófono del teléfono Android desde la terminal con baja latencia, sin depender de clientes propietarios cerrados ni dejar binarios sueltos en `/usr/local/bin` o procesos `ffmpeg` huérfanos.

A partir de un **prompt arquitectónico estructurado** con **el modelo Gemini Carbon de Antigravity**, se definieron 5 pilares:

1. 🛠️ **Orquestar herramientas reales de Linux** (`v4l2loopback`, `PipeWire/pactl`, `adb`, `scrcpy-server`, `ffmpeg`) en lugar de reinventar códecs desde cero.
2. 🖥️ **TUI moderna y segura** (`ratatui` + `crossterm`) con bordes redondeados, paleta oscura sobria, logs en vivo y restauración garantizada del TTY (`Drop` guard + `panic` hook).
3. 🔄 **Supervisor en segundo plano (`setsid`):** manejo limpio de señales (`SIGTERM`, `SIGINT`), validación real en `/proc/<pid>` y limpieza de PIDs huérfanos.
4. 📦 **Ciudadano nativo de `pacman`:** todo empaquetado en `PKGBUILD` (incluyendo configuración de arranque para `/dev/video10`) para instalar con `makepkg -si` y borrar con `sudo pacman -Rns droidau`.
5. 🦀 **Calidad estricta en Rust:** módulos desacoplados (`main`, `cli`, `config`, `backend`, `daemon`, `tui`), cero `.unwrap()` (`#![deny(clippy::unwrap_used)]`) y validación real en hardware por USB y Wi-Fi.

---

## 🐧📦 Instalación en Arch Linux

> 💡 **Requisito previo para `v4l2loopback-dkms`:** tené instalados los headers de tu kernel actual (por ejemplo `sudo pacman -S linux-headers` o `linux-cachyos-headers` / `linux-zen-headers`) para que DKMS compile el módulo de cámara virtual.

### 1️⃣ Clonar (o actualizar) e instalar con `makepkg -si`

`makepkg -si` instala automáticamente las dependencias oficiales de Arch (`ffmpeg`, `android-tools`, `scrcpy`, `v4l2loopback-dkms`, `pipewire-pulse`, `libpulse`, `rust`, `cargo`), compila en modo `--release --locked` e instala el paquete en `pacman`:

```bash
git clone https://github.com/tomasherrera-code/droidau.git
cd droidau/packaging/arch
makepkg -si
```

*(Si ya tenías una versión anterior clonada: `cd droidau && git pull && cd packaging/arch && makepkg -si`)*.

### 2️⃣ Activar `/dev/video10` en la sesión actual

El paquete instala `/usr/lib/modules-load.d/droidau.conf` y `/usr/lib/modprobe.d/droidau.conf` para que `/dev/video10` (**`Droidau Camera`**) **se cargue solo en cada arranque**. Para activarlo inmediatamente sin reiniciar:

```bash
sudo modprobe v4l2loopback video_nr=10 card_label="Droidau Camera" exclusive_caps=1
```

---

## 🚀 Cómo se usa paso a paso

### Paso previo en tu teléfono Android (una sola vez) 📱
1. Abrí **Ajustes → Acerca del teléfono** y tocá 7 veces en **Número de compilación** ( o *Versión del SO*) para activar las **Opciones de desarrollador**.
2. Entrá en **Opciones de desarrollador** y activá **Depuración por USB** *(en Xiaomi/MIUI/HyperOS o ROMs personalizadas, verificá que esté permitido mientras está conectado)*.
3. Conectá el teléfono por USB a tu PC y tocá **«Permitir siempre desde esta computadora»** cuando aparezca el diálogo de clave RSA en la pantalla del móvil.
   *(¡No tenés que instalar ninguna app en el teléfono!)*.

---

### 🔌 Opción A: Usar por Cable USB (paso a paso)

#### Desde la interfaz TUI (recomendado):
1. Ejecutá en tu terminal:
   ```bash
   droidau
   ```
2. Verificá en el panel **Estado en vivo** que `ADB` aparezca **`● Autorizado`** y `v4l2loopback` aparezca **`● Disponible (/dev/video10)`**.
3. *(Opcional)* Presioná **`c`** para elegir entre lente **Trasera** o **Frontal**.
4. Presioná **`s`** para **iniciar** la transmisión: en ~1 segundo vas a ver `Daemon: ● Corriendo` y ambos `ffmpeg video` y `ffmpeg audio` en `● Activo`.
5. Si querés cerrar la terminal y **dejar la cámara y el micrófono funcionando en segundo plano**, presioná **`d`** (*Daemon 2º plano*). Si querés detener todo y salir, presioná **`q`**.

#### Desde la línea de comandos (CLI):
```bash
# Iniciar cámara trasera + micrófono por USB en segundo plano
droidau start --mode usb --camera-facing back --daemon

# O cámara frontal (selfie) en 1920x1080
droidau start --mode usb --camera-facing front --camera-size 1920x1080 --daemon

# Ver estado en vivo (/proc/<pid>, cámara, ADB y subprocesos)
droidau status

# Ver logs en tiempo real
droidau logs

# Detener limpiamente todo
droidau stop
```

---

### 📶 Opción B: Usar por Wi-Fi sin cables (paso a paso)

1. **Conecta el cable USB un segundo la primera vez** tras reiniciar el teléfono (con el teléfono y tu PC conectados a la misma red Wi-Fi).
2. Abrí `droidau`:
   - La TUI **detecta automáticamente la IP Wi-Fi de tu teléfono** (ej. `192.168.1.191`) y la completa en `Host / IP`.
   - Presioná **`m`** para cambiar el modo a **`● Wi-Fi`**.
   - Presioná **`s`** (o **`d`** para segundo plano): `droidau` activa automáticamente `adb tcpip 5555` en el teléfono y establece el enlace inalámbrico `<IP>:5555`.
3. **¡Ya podés desenchufar el cable USB!** 🎉 Mientras el teléfono no se reinicie, podés iniciar y detener `droidau` por Wi-Fi cuantas veces quieras sin volver a conectar el cable:

```bash
# Iniciar directamente por Wi-Fi desde CLI
droidau start --mode wifi --host 192.168.1.191 --camera-facing front --daemon

# Verificar estado y detener cuando termines
droidau status
droidau stop
```

---

### 🎬 Paso final: Usar el micrófono y cámara en WhatsApp, Discord y tus apps

- 💬 **En WhatsApp Web (Firefox / Zen / Chrome / Brave) o WhatsApp Desktop:**
  - Al iniciar `droidau`, el micrófono virtual **`Droidau_Microphone`** (`droidau_audio_mic`, clase nativa `Audio/Source/Virtual` en PipeWire) queda seleccionado automáticamente como **micrófono predeterminado del sistema** (y al ejecutar `droidau stop` se restaura tu micrófono anterior).
  - Solo tocá el ícono de micrófono en WhatsApp para grabar y enviar notas de voz hablando al celular (**sin escuchar tu propio eco en la PC**).
- 🎧 **En llamadas de Discord / Zoom / Google Meet / OBS Studio:**
  - **Dispositivo de entrada (Micrófono):** elegí **`Default`** o **`Droidau_Microphone`** (`droidau_audio_mic`).
  - **Cámara:** elegí **`Droidau Camera`** (`/dev/video10`).
- 🧪 **Probar vista previa rápida desde terminal:**
  ```bash
  ffplay -fflags nobuffer -flags low_delay /dev/video10
  ```

---

## ⌨️ Referencia rápida de atajos en la TUI

| Tecla | Acción |
|-------|--------|
| `Tab` / `Shift+Tab` | Cambiar de panel (`Configuración` → `Estado en vivo` → `Logs en vivo`) |
| `↑`/`↓` o `j`/`k` | Moverse entre campos en `Configuración` o desplazar `Logs` |
| `Enter` o `e` | Editar campo seleccionado (`Host / IP`, puertos, `/dev/video*`) o alternar opción |
| `m` | Alternar transporte **USB (ADB)** ↔ **Wi-Fi** |
| `c` | Alternar lente **Trasera (`back`)** ↔ **Frontal (`front`)** |
| `s` | Iniciar / detener el stream |
| `d` | **Mandar a segundo plano (daemon)** y cerrar la TUI **sin cortar el stream** |
| `r` | Refrescar estado y re-detectar IP Wi-Fi del teléfono |
| `q` / `Ctrl+C` | Salir de la TUI (restaura siempre el TTY con `Drop` guard + `panic` hook) |

---

## 🛠️ Qué se corrigió en `v0.2.0` → `v0.2.2`

1. **Eliminación total del auto-eco y micrófono virtual nativo para WhatsApp y Discord (`v0.2.2`):**
   - En el muxer `pulse` de FFmpeg, el argumento posicional solo define el título del stream mientras que `-device <sink>` elige el dispositivo; sin `-device droidau_audio`, FFmpeg reproducía el micrófono por los parlantes/auriculares `default` (`alsa_output`), generando eco de tu propia voz al hablar. Ahora se pasa explícitamente `-device droidau_audio -buffer_duration 20`.
   - Se revirtió la regresión de downmix `-ac 1` en el demuxer de entrada (`s16le` debe declararse `-ar 48000 -ac 2` antes de `-i` para coincidir con los `192,000 B/s` reales de Android sin ralentizar la voz a `0.5x`) y se eliminó el `module-loopback` inválido que apuntaba `sink=` hacia una fuente.
   - En PipeWire se crea un micrófono `media.class=Audio/Source/Virtual` real (`droidau_audio_mic`, registrado bajo `Sources:` en WirePlumber en vez de `Filters:`) enlazado vía `pw-link` desde el bus aislado `droidau_audio`, activando además `audio_source=mic-voice-communication` en Android (AEC + supresión de ruido + AGC por hardware).
2. **Endurecimiento del modo Wi-Fi y rotación de IP DHCP (`v0.2.2`):** auto-detección y fallback automático hacia la IP actual de `wlan0` cuando el router rota la IP por DHCP (actualizando `config.toml` sin intervención manual), limpieza automática de sesiones TCP `offline` en ADB, reintentos activos de `adb connect <IP>:5555` tras `adb tcpip 5555`, auto-resolución de IP al iniciar por CLI con `droidau start --mode wifi --daemon` sin `--host`, auto-curación de ADB inalámbrico en el supervisor ante micro-cortes Wi-Fi y limpieza instantánea (`<10 ms` vía `pidof app_process`) de procesos `droidau-server.jar` huérfanos en Android.
3. **Agente integrado Camera2 + Micrófono sin APK (`scrcpy-server`, `v0.2.0`):** despliegue automático de `scrcpy-server` (`raw_stream=true`) vía ADB y sincronización del socket abstracto en `/proc/net/unix` (hasta `15s`) antes de lanzar `ffmpeg`.
4. **Eliminación de cortes por `Connection timed out` (5s) y sondeo H.264 de baja latencia (`v0.2.1`):** URLs TCP sin `rw_timeout` agresivo, `video_codec_options=i-frame-interval=1`, `-probesize 1048576 -analyzeduration 3000000 -use_wallclock_as_timestamps 1` y persistencia de `/dev/video10` en Arch Linux (`modules-load.d` + `modprobe.d`).

---

## 🧹 Desinstalación limpia con `pacman`

```bash
systemctl --user disable --now droidau.service 2>/dev/null || true
sudo pacman -Rns droidau
```

---

## 📄 Licencia

Distribuido bajo licencia [MIT](LICENSE).
