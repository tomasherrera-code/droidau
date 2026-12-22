use std::env;
use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::net::{SocketAddr, TcpStream};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::config::{StreamConfig, validate_v4l2_path};

pub const ANDROID_SERVER_REMOTE_PATH: &str = "/data/local/tmp/droidau-server.jar";
static SCID_COUNTER: AtomicU32 = AtomicU32::new(1);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolPaths {
    pub adb: Option<PathBuf>,
    pub ffmpeg: Option<PathBuf>,
    pub pactl: Option<PathBuf>,
    pub scrcpy_bin: Option<PathBuf>,
    pub scrcpy_server: Option<PathBuf>,
}

impl ToolPaths {
    pub fn discover() -> Self {
        let path_var = env::var_os("PATH");
        let mut tools = Self::discover_in(path_var.as_deref());
        tools.scrcpy_server = discover_scrcpy_server_jar(true);
        tools
    }

    pub fn discover_in(path_var: Option<&OsStr>) -> Self {
        Self {
            adb: find_executable("adb", path_var),
            ffmpeg: find_executable("ffmpeg", path_var),
            pactl: find_executable("pactl", path_var),
            scrcpy_bin: find_executable("scrcpy", path_var),
            scrcpy_server: discover_scrcpy_server_jar(false),
        }
    }

    pub fn require_ffmpeg(&self) -> Result<&Path> {
        self.ffmpeg.as_deref().context(
            "No se encontró el binario 'ffmpeg' en PATH. Instálalo en Arch Linux con: sudo pacman -S ffmpeg",
        )
    }

    pub fn require_adb(&self) -> Result<&Path> {
        self.adb.as_deref().context(
            "No se encontró el binario 'adb' en PATH. Instálalo en Arch Linux con: sudo pacman -S android-tools",
        )
    }

    pub fn require_pactl(&self) -> Result<&Path> {
        self.pactl.as_deref().context(
            "No se encontró 'pactl' en PATH. Instálalo en Arch Linux con: sudo pacman -S libpulse pipewire-pulse",
        )
    }

    pub fn require_scrcpy_server(&self) -> Result<&Path> {
        self.scrcpy_server.as_deref().context(
            "No se encontró 'scrcpy-server' (/usr/share/scrcpy/scrcpy-server). Instálalo en Arch Linux con: sudo pacman -S scrcpy",
        )
    }
}

fn discover_scrcpy_server_jar(check_system_paths: bool) -> Option<PathBuf> {
    if let Some(custom) = env::var_os("DROIDAU_SCRCPY_SERVER") {
        let p = PathBuf::from(custom);
        if p.is_file() {
            return Some(p);
        }
    }
    if !check_system_paths {
        return None;
    }
    let mut candidates = vec![
        PathBuf::from("/usr/share/scrcpy/scrcpy-server"),
        PathBuf::from("/usr/local/share/scrcpy/scrcpy-server"),
        PathBuf::from("/usr/share/droidau/scrcpy-server"),
    ];
    if let Some(home) = env::var_os("HOME") {
        candidates.push(
            PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("droidau")
                .join("scrcpy-server"),
        );
    }
    candidates.into_iter().find(|p| p.is_file())
}

fn find_executable(binary_name: &str, path_var: Option<&OsStr>) -> Option<PathBuf> {
    let paths = path_var?;
    for dir in env::split_paths(paths) {
        let candidate = dir.join(binary_name);
        if let Ok(meta) = fs::metadata(&candidate)
            && meta.is_file()
            && (meta.permissions().mode() & 0o111) != 0
        {
            return Some(candidate);
        }
    }
    None
}

pub fn is_tcp_adb_serial(serial: &str) -> bool {
    serial.contains(':')
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdbState {
    Authorized { serials: Vec<String> },
    Unauthorized { serials: Vec<String> },
    Offline { serials: Vec<String> },
    NoDevices,
    MissingBinary,
    Error(String),
}

impl AdbState {
    pub fn summary(&self) -> String {
        match self {
            Self::Authorized { serials } => {
                format!("Autorizado ({})", serials.join(", "))
            }
            Self::Unauthorized { serials } => {
                format!(
                    "No autorizado ({}) — acepta RSA en el teléfono",
                    serials.join(", ")
                )
            }
            Self::Offline { serials } => {
                format!("Offline ({})", serials.join(", "))
            }
            Self::NoDevices => "Sin dispositivos conectados".to_string(),
            Self::MissingBinary => "adb no instalado (android-tools)".to_string(),
            Self::Error(err) => format!("Error adb: {err}"),
        }
    }

    pub fn is_authorized(&self) -> bool {
        matches!(self, Self::Authorized { .. })
    }

    pub fn primary_serial(&self) -> Result<&str> {
        match self {
            Self::Authorized { serials } => serials
                .first()
                .map(String::as_str)
                .context("Lista de dispositivos ADB autorizados vacía"),
            Self::Unauthorized { serials } => bail!(
                "Teléfono Android detectado ({}) pero NO autorizado. Desbloquea el teléfono y acepta el diálogo de Depuración USB (clave RSA).",
                serials.join(", ")
            ),
            Self::Offline { serials } => bail!(
                "Teléfono Android ({}) en estado offline. Reconecta el cable USB o ejecuta 'adb reconnect'.",
                serials.join(", ")
            ),
            Self::NoDevices => bail!(
                "No se detectó ningún dispositivo Android. Conecta el cable USB, activa 'Depuración por USB' y verifica con 'adb devices'."
            ),
            Self::MissingBinary => bail!(
                "No se encontró 'adb' en el sistema. Instálalo con: sudo pacman -S android-tools"
            ),
            Self::Error(msg) => bail!("Fallo al consultar 'adb devices': {msg}"),
        }
    }

    pub fn usb_serial(&self) -> Result<&str> {
        match self {
            Self::Authorized { serials } => {
                if let Some(usb) = serials.iter().find(|s| !is_tcp_adb_serial(s)) {
                    Ok(usb.as_str())
                } else if let Some(only) = serials.first() {
                    bail!(
                        "No hay teléfono conectado por cable USB (solo sesión Wi-Fi '{only}'). Conecta el cable USB o cambia a modo Wi-Fi."
                    )
                } else {
                    bail!("Lista de dispositivos ADB vacía")
                }
            }
            other => other.primary_serial(),
        }
    }
}

pub fn parse_adb_devices(stdout: &str) -> AdbState {
    let mut authorized = Vec::new();
    let mut unauthorized = Vec::new();
    let mut offline = Vec::new();

    for raw_line in stdout.lines() {
        let line = raw_line.trim();
        if line.is_empty()
            || line.starts_with("List of devices")
            || line.starts_with('*')
            || line.starts_with("adb server")
        {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(serial) = parts.next() else {
            continue;
        };
        let Some(state) = parts.next() else {
            continue;
        };
        match state {
            "device" => authorized.push(serial.to_string()),
            "unauthorized" => unauthorized.push(serial.to_string()),
            "offline" | "connecting" | "authorizing" => offline.push(serial.to_string()),
            _ => {}
        }
    }

    if !authorized.is_empty() {
        AdbState::Authorized {
            serials: authorized,
        }
    } else if !unauthorized.is_empty() {
        AdbState::Unauthorized {
            serials: unauthorized,
        }
    } else if !offline.is_empty() {
        AdbState::Offline { serials: offline }
    } else {
        AdbState::NoDevices
    }
}

pub fn probe_adb_state(tools: &ToolPaths) -> AdbState {
    let Some(adb_bin) = tools.adb.as_deref() else {
        return AdbState::MissingBinary;
    };
    probe_adb_state_with_bin(adb_bin)
}

pub fn probe_adb_state_with_bin(adb_bin: &Path) -> AdbState {
    match Command::new(adb_bin)
        .arg("devices")
        .stdin(Stdio::null())
        .output()
    {
        Ok(output) if output.status.success() => {
            let stdout = String::from_utf8_lossy(&output.stdout);
            parse_adb_devices(&stdout)
        }
        Ok(output) => {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            AdbState::Error(if stderr.is_empty() {
                format!("código {}", output.status)
            } else {
                stderr
            })
        }
        Err(err) => AdbState::Error(err.to_string()),
    }
}

/// Queries the connected USB device's `wlan0` IPv4 address so the TUI can pre-fill the Wi-Fi IP.
pub fn probe_phone_wifi_ip(adb_bin: &Path, serial: &str) -> Option<String> {
    let out = Command::new(adb_bin)
        .args(["-s", serial, "shell", "ip -4 addr show wlan0"])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("inet ")
            && let Some(cidr) = rest.split_whitespace().next()
        {
            let ip = cidr.split('/').next().unwrap_or(cidr).trim();
            if !ip.is_empty() && ip.parse::<std::net::Ipv4Addr>().is_ok() {
                return Some(ip.to_string());
            }
        }
    }
    None
}

fn is_serial_responsive(adb_bin: &Path, serial: &str) -> bool {
    Command::new(adb_bin)
        .args(["-s", serial, "get-state"])
        .stdin(Stdio::null())
        .output()
        .is_ok_and(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).trim() == "device")
}

/// Ensures Wireless ADB (`<host>:5555`) is active and authorized:
/// 1. Reuses existing `<host>:<port>` session if responsive.
/// 2. If a USB device is currently plugged in, automatically bootstraps `adb -s <usb> tcpip 5555`.
/// 3. Runs `adb connect <host>:5555` and verifies authorization.
pub fn ensure_wifi_adb_serial(
    adb_bin: &Path,
    host: &str,
    log_file: Option<&Path>,
) -> Result<String> {
    let clean_host = host.trim();
    let target = format!("{clean_host}:5555");
    let prefix = format!("{clean_host}:");

    let initial = probe_adb_state_with_bin(adb_bin);
    if let AdbState::Authorized { ref serials } = initial
        && let Some(existing) = serials
            .iter()
            .find(|s| *s == &target || s.starts_with(&prefix))
    {
        if is_serial_responsive(adb_bin, existing) {
            return Ok(existing.clone());
        }
        let _ = Command::new(adb_bin)
            .args(["disconnect", existing])
            .stdin(Stdio::null())
            .output();
    }

    // Bootstrap `adb tcpip 5555` automatically if phone is plugged in via USB
    if let AdbState::Authorized { ref serials } = initial
        && let Some(usb_serial) = serials.iter().find(|s| !is_tcp_adb_serial(s))
    {
        if let Some(log) = log_file {
            append_log_line(
                log,
                "INFO",
                &format!(
                    "Activando ADB inalámbrico (tcpip 5555) en el dispositivo USB {usb_serial}..."
                ),
            );
        }
        let _ = Command::new(adb_bin)
            .args(["-s", usb_serial, "tcpip", "5555"])
            .stdin(Stdio::null())
            .output();
        thread::sleep(Duration::from_millis(1400));
    }

    let connect_out = Command::new(adb_bin)
        .args(["connect", &target])
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("No se pudo ejecutar 'adb connect {target}'"))?;

    let connect_msg = format!(
        "{} {}",
        String::from_utf8_lossy(&connect_out.stdout).trim(),
        String::from_utf8_lossy(&connect_out.stderr).trim()
    );

    for _ in 0..8 {
        if let AdbState::Authorized { serials } = probe_adb_state_with_bin(adb_bin)
            && let Some(found) = serials
                .iter()
                .find(|s| *s == &target || s.starts_with(&prefix))
        {
            return Ok(found.clone());
        }
        thread::sleep(Duration::from_millis(250));
    }

    bail!(
        "No se pudo conectar por ADB Wi-Fi a '{target}' ({}). Conecta el teléfono una vez por cable USB para habilitar 'adb tcpip 5555' automáticamente y verifica que PC y teléfono estén en la misma red Wi-Fi.",
        connect_msg.trim()
    )
}

pub fn setup_adb_forwards(
    adb_bin: &Path,
    serial: &str,
    video_port: u16,
    audio_port: Option<u16>,
) -> Result<()> {
    let v_spec = format!("tcp:{video_port}");
    run_adb_forward_target(adb_bin, serial, video_port, &v_spec)?;
    if let Some(aport) = audio_port {
        let a_spec = format!("tcp:{aport}");
        if let Err(err) = run_adb_forward_target(adb_bin, serial, aport, &a_spec) {
            let _ = remove_adb_forward(adb_bin, Some(serial), video_port);
            return Err(err);
        }
    }
    Ok(())
}

pub fn setup_adb_abstract_forwards(
    adb_bin: &Path,
    serial: &str,
    video_port: u16,
    video_scid: &str,
    audio_port_and_scid: Option<(u16, &str)>,
) -> Result<()> {
    let v_remote = format!("localabstract:scrcpy_{video_scid}");
    run_adb_forward_target(adb_bin, serial, video_port, &v_remote)?;
    if let Some((aport, ascid)) = audio_port_and_scid {
        let a_remote = format!("localabstract:scrcpy_{ascid}");
        if let Err(err) = run_adb_forward_target(adb_bin, serial, aport, &a_remote) {
            let _ = remove_adb_forward(adb_bin, Some(serial), video_port);
            return Err(err);
        }
    }
    Ok(())
}

fn run_adb_forward_target(
    adb_bin: &Path,
    serial: &str,
    local_port: u16,
    remote_spec: &str,
) -> Result<()> {
    let local_spec = format!("tcp:{local_port}");
    let output = Command::new(adb_bin)
        .args(["-s", serial, "forward", &local_spec, remote_spec])
        .stdin(Stdio::null())
        .output()
        .with_context(|| {
            format!(
                "No se pudo ejecutar '{}' para forward {local_spec} -> {remote_spec}",
                adb_bin.display()
            )
        })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        bail!("Fallo en 'adb -s {serial} forward {local_spec} {remote_spec}': {stderr}");
    }
    Ok(())
}

fn remove_adb_forward(adb_bin: &Path, serial: Option<&str>, port: u16) -> Result<()> {
    let spec = format!("tcp:{port}");
    let mut cmd = Command::new(adb_bin);
    if let Some(s) = serial {
        cmd.args(["-s", s]);
    }
    let _ = cmd
        .args(["forward", "--remove", &spec])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    Ok(())
}

pub fn cleanup_adb_forwards(adb_bin: &Path, video_port: u16, audio_port: Option<u16>) {
    cleanup_adb_forwards_for_serial(adb_bin, None, video_port, audio_port);
}

pub fn cleanup_adb_forwards_for_serial(
    adb_bin: &Path,
    serial: Option<&str>,
    video_port: u16,
    audio_port: Option<u16>,
) {
    let _ = remove_adb_forward(adb_bin, serial, video_port);
    if let Some(aport) = audio_port {
        let _ = remove_adb_forward(adb_bin, serial, aport);
    }
}

pub fn generate_scid_pair() -> (String, String) {
    let seq = SCID_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let base = (std::process::id() ^ nanos ^ seq.wrapping_mul(0x9e37)) & 0x3fff_ffff;
    let vid = (base | 0x0100_0000) & 0x7fff_ffff;
    let aud = ((base ^ 0x0200_55aa) | 0x0200_0000) & 0x7fff_ffff;
    (format!("{vid:08x}"), format!("{aud:08x}"))
}

pub fn push_scrcpy_server(adb_bin: &Path, serial: &str, server_jar: &Path) -> Result<()> {
    let out = Command::new(adb_bin)
        .args([
            "-s",
            serial,
            "push",
            &server_jar.to_string_lossy(),
            ANDROID_SERVER_REMOTE_PATH,
        ])
        .stdin(Stdio::null())
        .output()
        .with_context(|| {
            format!(
                "No se pudo enviar scrcpy-server ('{}') al dispositivo {serial}",
                server_jar.display()
            )
        })?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        bail!("Error en 'adb -s {serial} push scrcpy-server': {stderr}");
    }
    Ok(())
}

pub fn detect_scrcpy_server_version(tools: &ToolPaths, adb_bin: &Path, serial: &str) -> String {
    if let Some(scrcpy_bin) = tools.scrcpy_bin.as_deref()
        && let Ok(out) = Command::new(scrcpy_bin)
            .arg("--version")
            .stdin(Stdio::null())
            .output()
        && out.status.success()
    {
        let text = String::from_utf8_lossy(&out.stdout);
        if let Some(first_line) = text.lines().next()
            && let Some(ver) = first_line.split_whitespace().nth(1)
            && !ver.is_empty()
        {
            return ver.to_string();
        }
    }

    // Fallback: ask the pushed server JAR directly; on mismatch it logs `Server version (X.Y) does not match`
    if let Ok(out) = Command::new(adb_bin)
        .args([
            "-s",
            serial,
            "shell",
            &format!(
                "CLASSPATH={ANDROID_SERVER_REMOTE_PATH} app_process / com.genymobile.scrcpy.Server 0.0 cleanup=false"
            ),
        ])
        .stdin(Stdio::null())
        .output()
    {
        let combined = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        if let Some(idx) = combined.find("Server version (") {
            let after = &combined[idx + "Server version (".len()..];
            if let Some(end) = after.find(')') {
                let ver = after[..end].trim();
                if !ver.is_empty() {
                    return ver.to_string();
                }
            }
        }
    }

    "5.1".to_string()
}

pub fn spawn_android_camera_server(
    adb_bin: &Path,
    serial: &str,
    server_version: &str,
    scid: &str,
    cfg: &StreamConfig,
    log_file: &Path,
) -> Result<Child> {
    let remote_cmd = format!(
        "CLASSPATH={ANDROID_SERVER_REMOTE_PATH} exec app_process / com.genymobile.scrcpy.Server {server_version} scid={scid} log_level=info video=true audio=false control=false video_source=camera camera_facing={} camera_size={} camera_fps={} video_codec=h264 video_codec_options=i-frame-interval=1 tunnel_forward=true raw_stream=true cleanup=false",
        cfg.camera_facing.as_scrcpy_str(),
        cfg.camera_size.trim(),
        cfg.camera_fps
    );
    spawn_logged_adb_shell(adb_bin, serial, &remote_cmd, log_file, "android-camera")
}

pub fn spawn_android_mic_server(
    adb_bin: &Path,
    serial: &str,
    server_version: &str,
    scid: &str,
    log_file: &Path,
) -> Result<Child> {
    let remote_cmd = format!(
        "CLASSPATH={ANDROID_SERVER_REMOTE_PATH} exec app_process / com.genymobile.scrcpy.Server {server_version} scid={scid} log_level=info video=false audio=true control=false audio_source=mic audio_codec=raw tunnel_forward=true raw_stream=true cleanup=false"
    );
    spawn_logged_adb_shell(adb_bin, serial, &remote_cmd, log_file, "android-mic")
}

fn spawn_logged_adb_shell(
    adb_bin: &Path,
    serial: &str,
    remote_cmd: &str,
    log_file: &Path,
    tag: &str,
) -> Result<Child> {
    if let Some(parent) = log_file.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let stderr_file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_file)
        .with_context(|| format!("No se pudo abrir log '{}'", log_file.display()))?;
    let stdout_file = stderr_file
        .try_clone()
        .context("No se pudo duplicar descriptor de log")?;

    append_log_line(
        log_file,
        "INFO",
        &format!("Iniciando agente {tag} en Android ({serial})"),
    );

    Command::new(adb_bin)
        .args(["-s", serial, "shell", remote_cmd])
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout_file))
        .stderr(Stdio::from(stderr_file))
        .spawn()
        .with_context(|| format!("No se pudo lanzar agente {tag} vía adb"))
}

pub fn wait_for_android_abstract_socket(
    adb_bin: &Path,
    serial: &str,
    scid: &str,
    timeout: Duration,
) -> Result<()> {
    let socket_name = format!("scrcpy_{scid}");
    let probe_cmd = format!("grep -q {socket_name} /proc/net/unix");
    let deadline = Instant::now() + timeout;

    while Instant::now() < deadline {
        if let Ok(status) = Command::new(adb_bin)
            .args(["-s", serial, "shell", &probe_cmd])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            && status.success()
        {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(80));
    }

    bail!(
        "Tiempo agotado esperando socket '{socket_name}' en el teléfono ({serial}). Verifica que la cámara/micrófono no estén bloqueados."
    )
}

pub fn poke_local_tcp_port(port: u16) {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let _ = TcpStream::connect_timeout(&addr, Duration::from_millis(40));
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum V4l2Status {
    ReadyCharDevice,
    ReadyTestFile,
    NotCharDevice,
    Missing,
}

impl V4l2Status {
    pub fn is_ready(self) -> bool {
        matches!(self, Self::ReadyCharDevice | Self::ReadyTestFile)
    }

    pub fn label(self, path: &Path) -> String {
        match self {
            Self::ReadyCharDevice | Self::ReadyTestFile => {
                format!("Disponible ({})", path.display())
            }
            Self::NotCharDevice => {
                format!("Inválido ({} no es char device)", path.display())
            }
            Self::Missing => {
                format!("No encontrado ({})", path.display())
            }
        }
    }
}

pub fn allow_regular_file_video_dev() -> bool {
    env::var("DROIDAU_ALLOW_FILE_VIDEO_DEV")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

pub fn probe_v4l2_device(path: &Path, allow_regular_file: bool) -> V4l2Status {
    match fs::metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_char_device() {
                V4l2Status::ReadyCharDevice
            } else if allow_regular_file && meta.is_file() {
                V4l2Status::ReadyTestFile
            } else {
                V4l2Status::NotCharDevice
            }
        }
        Err(_) => V4l2Status::Missing,
    }
}

pub fn validate_v4l2_ready(path: &Path, allow_regular_file: bool) -> Result<()> {
    if !allow_regular_file {
        validate_v4l2_path(path)?;
    }
    let video_nr = path
        .to_str()
        .and_then(|s| s.strip_prefix("/dev/video"))
        .unwrap_or("10");

    match probe_v4l2_device(path, allow_regular_file) {
        V4l2Status::ReadyCharDevice | V4l2Status::ReadyTestFile => Ok(()),
        V4l2Status::NotCharDevice => bail!(
            "La ruta '{}' existe pero no es un dispositivo de caracteres v4l2loopback.",
            path.display()
        ),
        V4l2Status::Missing => bail!(
            "No existe el dispositivo v4l2loopback '{}'. Cárgalo con:\n  sudo modprobe v4l2loopback video_nr={video_nr} card_label=\"Droidau Camera\" exclusive_caps=1",
            path.display()
        ),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VirtualAudioSetup {
    pub sink_name: String,
    pub loaded_modules: Vec<u32>,
}

pub fn setup_virtual_audio(pactl_bin: &Path, sink_name: &str) -> Result<VirtualAudioSetup> {
    let list_out = Command::new(pactl_bin)
        .args(["list", "short", "sinks"])
        .stdin(Stdio::null())
        .output()
        .with_context(|| {
            format!(
                "No se pudo ejecutar '{}' para consultar sinks de PipeWire/PulseAudio",
                pactl_bin.display()
            )
        })?;

    if !list_out.status.success() {
        let stderr = String::from_utf8_lossy(&list_out.stderr).trim().to_string();
        bail!(
            "PipeWire/PulseAudio no respondió a 'pactl list short sinks': {stderr}. Verifica que pipewire-pulse esté activo."
        );
    }

    let sinks_text = String::from_utf8_lossy(&list_out.stdout);
    let already_exists = sinks_text.lines().any(|line| {
        line.split_whitespace()
            .nth(1)
            .is_some_and(|name| name == sink_name)
    });

    if already_exists {
        return Ok(VirtualAudioSetup {
            sink_name: sink_name.to_string(),
            loaded_modules: Vec::new(),
        });
    }

    let mut loaded_modules = Vec::new();
    let sink_arg = format!("sink_name={sink_name}");
    let sink_props = "sink_properties=device.description=Droidau_Audio";
    let sink_mod_out = Command::new(pactl_bin)
        .args(["load-module", "module-null-sink", &sink_arg, sink_props])
        .stdin(Stdio::null())
        .output()
        .context("Error al ejecutar 'pactl load-module module-null-sink'")?;

    if !sink_mod_out.status.success() {
        let stderr = String::from_utf8_lossy(&sink_mod_out.stderr).trim().to_string();
        bail!("No se pudo crear el sink virtual '{sink_name}' con pactl: {stderr}");
    }

    if let Ok(id) = String::from_utf8_lossy(&sink_mod_out.stdout)
        .trim()
        .parse::<u32>()
    {
        loaded_modules.push(id);
    }

    // Create a virtual microphone source (not a remap of the monitor)
    // Using module-virtual-source with proper properties so PipeWire/WhatsApp recognizes it as a real microphone
    // Format: mono, 48kHz, s16le to match Android AudioRecord output (downmixed in ffmpeg)
    let source_name = format!("{sink_name}_mic");
    let source_props = format!(
        "source_properties=device.description=Droidau_Microphone media.class=Audio/Source/Virtual device.icon_name=audio-input-microphone node.name={source_name} node.description=Droidau_Microphone");
    let source_mod_out = Command::new(pactl_bin)
        .args([
            "load-module",
            "module-virtual-source",
            &format!("source_name={source_name}"),
            "format=s16le",
            "rate=48000",
            "channels=1",
            &source_props,
        ])
        .stdin(Stdio::null())
        .output()
        .context("Error al ejecutar 'pactl load-module module-virtual-source'")?;

    if !source_mod_out.status.success() {
        let stderr = String::from_utf8_lossy(&source_mod_out.stderr).trim().to_string();
        bail!("No se pudo crear la fuente virtual '{source_name}' con pactl: {stderr}");
    }

    if let Ok(id) = String::from_utf8_lossy(&source_mod_out.stdout)
        .trim()
        .parse::<u32>()
    {
        loaded_modules.push(id);
    }

    // Also create a loopback from the sink monitor to the virtual source
    // so audio from Android mic flows into the virtual microphone
    let master_arg = format!("source={sink_name}.monitor");
    let sink_arg = format!("sink={source_name}");
    let loopback_props = "source_properties=device.description=Droidau_Loopback";
    let loopback_out = Command::new(pactl_bin)
        .args([
            "load-module",
            "module-loopback",
            &master_arg,
            &sink_arg,
            "latency_msec=1",
            loopback_props,
        ])
        .stdin(Stdio::null())
        .output()
        .context("Error al ejecutar 'pactl load-module module-loopback'")?;

    if loopback_out.status.success()
        && let Ok(id) = String::from_utf8_lossy(&loopback_out.stdout)
            .trim()
            .parse::<u32>()
    {
        loaded_modules.push(id);
    }

    Ok(VirtualAudioSetup {
        sink_name: sink_name.to_string(),
        loaded_modules,
    })
}

pub fn teardown_virtual_audio(pactl_bin: &Path, modules: &[u32]) {
    for module_id in modules.iter().rev() {
        let _ = Command::new(pactl_bin)
            .args(["unload-module", &module_id.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

pub fn build_video_ffmpeg_args(cfg: &StreamConfig) -> Vec<String> {
    let mut args = vec![
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "warning".to_string(),
        "-nostdin".to_string(),
        "-fflags".to_string(),
        "nobuffer".to_string(),
        "-flags".to_string(),
        "low_delay".to_string(),
        "-probesize".to_string(),
        "1048576".to_string(),
        "-analyzeduration".to_string(),
        "3000000".to_string(),
        "-use_wallclock_as_timestamps".to_string(),
        "1".to_string(),
    ];

    let fmt = if !cfg.external_tcp {
        "h264".to_string()
    } else {
        cfg.video_format.trim().to_ascii_lowercase()
    };
    if fmt != "auto" && !fmt.is_empty() {
        args.push("-f".to_string());
        args.push(fmt);
    }

    let url = format!("tcp://{}:{}", cfg.ffmpeg_connect_host(), cfg.video_port);
    args.extend([
        "-i".to_string(),
        url,
        "-vf".to_string(),
        "format=yuv420p".to_string(),
        "-pix_fmt".to_string(),
        "yuv420p".to_string(),
        "-f".to_string(),
        "v4l2".to_string(),
        cfg.video_dev.to_string_lossy().into_owned(),
    ]);
    args
}

pub fn build_audio_ffmpeg_args(cfg: &StreamConfig) -> Vec<String> {
    let mut args = vec![
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "warning".to_string(),
        "-nostdin".to_string(),
        "-fflags".to_string(),
        "nobuffer".to_string(),
        "-flags".to_string(),
        "low_delay".to_string(),
        "-probesize".to_string(),
        "16384".to_string(),
        "-analyzeduration".to_string(),
        "500000".to_string(),
    ];

    if !cfg.external_tcp {
        // Android AudioRecord / scrcpy-server `audio_codec=raw` emits 48kHz stereo signed 16-bit LE PCM
        // Downmix to mono (1 channel) for virtual microphone compatibility
        args.extend([
            "-f".to_string(),
            "s16le".to_string(),
            "-ar".to_string(),
            "48000".to_string(),
            "-ac".to_string(),
            "1".to_string(),
        ]);
    } else {
        let fmt = cfg.audio_format.trim().to_ascii_lowercase();
        if fmt == "s16le" {
            args.extend([
                "-f".to_string(),
                "s16le".to_string(),
                "-ar".to_string(),
                "44100".to_string(),
                "-ac".to_string(),
                "1".to_string(),
            ]);
        } else if fmt != "auto" && !fmt.is_empty() {
            args.push("-f".to_string());
            args.push(fmt);
        }
    }

    let url = format!("tcp://{}:{}", cfg.ffmpeg_connect_host(), cfg.audio_port);
    let pulse_target = if cfg.virtual_audio {
        cfg.audio_sink_name.clone()
    } else {
        "default".to_string()
    };

    args.extend([
        "-i".to_string(),
        url,
        "-f".to_string(),
        "pulse".to_string(),
        pulse_target,
    ]);
    args
}

pub fn spawn_logged_ffmpeg(ffmpeg_bin: &Path, args: &[String], log_file: &Path) -> Result<Child> {
    if let Some(parent) = log_file.parent() {
        fs::create_dir_all(parent).with_context(|| {
            format!(
                "No se pudo crear el directorio de logs '{}'",
                parent.display()
            )
        })?;
    }

    let stderr_file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_file)
        .with_context(|| format!("No se pudo abrir el archivo de log '{}'", log_file.display()))?;

    let stdout_file = stderr_file
        .try_clone()
        .context("No se pudo clonar el descriptor del archivo de log")?;

    append_log_line(
        log_file,
        "INFO",
        &format!("Lanzando: {} {}", ffmpeg_bin.display(), args.join(" ")),
    );

    let child = Command::new(ffmpeg_bin)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout_file))
        .stderr(Stdio::from(stderr_file))
        .spawn()
        .with_context(|| format!("Fallo al iniciar subproceso '{}'", ffmpeg_bin.display()))?;

    Ok(child)
}

pub fn append_log_line(log_file: &Path, level: &str, message: &str) {
    if let Some(parent) = log_file.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(log_file) {
        let ts = format_utc_timestamp();
        let _ = writeln!(file, "[{ts}] [{level}] {message}");
    }
}

pub fn read_log_tail(log_file: &Path, max_lines: usize) -> Vec<String> {
    let Ok(contents) = fs::read_to_string(log_file) else {
        return Vec::new();
    };
    let all_lines: Vec<&str> = contents.lines().collect();
    let start = all_lines.len().saturating_sub(max_lines);
    all_lines[start..].iter().map(|s| (*s).to_string()).collect()
}

fn format_utc_timestamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3_600;
    let min = (rem % 3_600) / 60;
    let sec = rem % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };

    format!("{year:04}-{m:02}-{d:02} {hour:02}:{min:02}:{sec:02}Z")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_executable(dir: &Path, name: &str, body: &str) -> Result<PathBuf> {
        let script = dir.join(name);
        let staging = dir.join(format!(".{name}.tmp"));
        {
            let mut f = OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(&staging)?;
            f.write_all(body.as_bytes())?;
            f.sync_all()?;
        }
        fs::set_permissions(&staging, fs::Permissions::from_mode(0o755))?;
        fs::rename(&staging, &script)?;
        Ok(script)
    }

    #[test]
    fn parses_adb_devices_and_separates_usb_from_wifi_serials() {
        let mixed = "List of devices attached\n192.168.1.191:5555\tdevice\n27dc5f56\tdevice\n";
        let state = parse_adb_devices(mixed);
        assert_eq!(state.usb_serial().ok(), Some("27dc5f56"));

        let wifi_only = "List of devices attached\n192.168.1.191:5555\tdevice\n";
        assert!(parse_adb_devices(wifi_only).usb_serial().is_err());

        let unauth = "List of devices attached\n27dc5f56\tunauthorized\n";
        assert!(parse_adb_devices(unauth).primary_serial().is_err());

        let empty = "List of devices attached\n\n";
        assert_eq!(parse_adb_devices(empty), AdbState::NoDevices);
    }

    #[test]
    fn adb_abstract_and_tcp_forwards_setup_and_cleanup_invoke_expected_commands() -> Result<()> {
        let tmp = std::env::temp_dir().join(format!("droidau-adb-test-{}", std::process::id()));
        fs::create_dir_all(&tmp)?;
        let log = tmp.join("adb_calls.txt");
        let adb = write_executable(
            &tmp,
            "adb",
            &format!("#!/bin/sh\necho \"$@\" >> '{}'\nexit 0\n", log.display()),
        )?;

        setup_adb_abstract_forwards(&adb, "SER123", 4747, "01001111", Some((4748, "02002222")))?;
        cleanup_adb_forwards_for_serial(&adb, Some("SER123"), 4747, Some(4748));

        let recorded = fs::read_to_string(&log)?;
        fs::remove_dir_all(&tmp)?;
        assert!(recorded.contains("-s SER123 forward tcp:4747 localabstract:scrcpy_01001111"));
        assert!(recorded.contains("-s SER123 forward tcp:4748 localabstract:scrcpy_02002222"));
        assert!(recorded.contains("-s SER123 forward --remove tcp:4747"));
        assert!(recorded.contains("-s SER123 forward --remove tcp:4748"));
        Ok(())
    }

    #[test]
    fn pactl_virtual_audio_loads_and_unloads_null_sink_modules() -> Result<()> {
        let tmp = std::env::temp_dir().join(format!("droidau-pactl-test-{}", std::process::id()));
        fs::create_dir_all(&tmp)?;
        let log = tmp.join("pactl_calls.txt");
        let pactl = write_executable(
            &tmp,
            "pactl",
            &format!(
                "#!/bin/sh\necho \"$@\" >> '{}'\nif [ \"$1\" = \"list\" ]; then\n  echo \"0\talsa_output.pci\"\n  exit 0\nelif [ \"$1\" = \"load-module\" ] && [ \"$2\" = \"module-null-sink\" ]; then\n  echo \"42\"\n  exit 0\nelif [ \"$1\" = \"load-module\" ] && [ \"$2\" = \"module-virtual-source\" ]; then\n  echo \"43\"\n  exit 0\nelif [ \"$1\" = \"load-module\" ] && [ \"$2\" = \"module-loopback\" ]; then\n  echo \"44\"\n  exit 0\nfi\nexit 0\n",
                log.display()
            ),
        )?;

        let setup = setup_virtual_audio(&pactl, "droidau_audio")?;
        assert_eq!(setup.sink_name, "droidau_audio");
        assert_eq!(setup.loaded_modules, vec![42, 43, 44]);

        teardown_virtual_audio(&pactl, &setup.loaded_modules);
        let recorded = fs::read_to_string(&log)?;
        fs::remove_dir_all(&tmp)?;
        assert!(recorded.contains("load-module module-null-sink sink_name=droidau_audio"));
        assert!(recorded.contains("load-module module-virtual-source"));
        assert!(recorded.contains("load-module module-loopback"));
        assert!(recorded.contains("unload-module 44"));
        assert!(recorded.contains("unload-module 43"));
        assert!(recorded.contains("unload-module 42"));
        Ok(())
    }

    #[test]
    fn ffmpeg_builders_include_low_latency_wallclock_48khz_stereo_and_redirect_stderr() -> Result<()> {
        let cfg = StreamConfig::default();
        let v_args = build_video_ffmpeg_args(&cfg);
        assert!(v_args.windows(2).any(|w| w == ["-fflags", "nobuffer"]));
        assert!(v_args.windows(2).any(|w| w == ["-flags", "low_delay"]));
        assert!(
            v_args
                .windows(2)
                .any(|w| w == ["-use_wallclock_as_timestamps", "1"])
        );
        assert!(v_args.windows(2).any(|w| w == ["-f", "h264"]));
        assert!(v_args.windows(2).any(|w| w == ["-f", "v4l2"]));
        assert!(
            !v_args.iter().any(|a| a.contains("?timeout=5000000")),
            "video TCP URL must not carry aggressive 5s rw_timeout"
        );
        assert_eq!(v_args.last().map(String::as_str), Some("/dev/video10"));

        let a_args = build_audio_ffmpeg_args(&cfg);
        assert!(a_args.windows(2).any(|w| w == ["-fflags", "nobuffer"]));
        assert!(a_args.windows(2).any(|w| w == ["-flags", "low_delay"]));
        assert!(a_args.windows(2).any(|w| w == ["-ar", "48000"]));
        assert!(a_args.windows(2).any(|w| w == ["-ac", "1"]));
        assert!(a_args.windows(2).any(|w| w == ["-f", "pulse"]));
        assert!(
            !a_args.iter().any(|a| a.contains("?timeout=5000000")),
            "audio TCP URL must not carry aggressive 5s rw_timeout"
        );
        assert_eq!(a_args.last().map(String::as_str), Some("droidau_audio"));

        let tmp = std::env::temp_dir().join(format!("droidau-ffmpeg-test-{}", std::process::id()));
        fs::create_dir_all(&tmp)?;
        let log_file = tmp.join("droidau.log");
        let mock_ffmpeg = write_executable(
            &tmp,
            "ffmpeg",
            "#!/bin/sh\necho \"ffmpeg-stderr-marker $*\" >&2\nexit 0\n",
        )?;

        let mut child = loop {
            match spawn_logged_ffmpeg(&mock_ffmpeg, &v_args, &log_file) {
                Ok(c) => break c,
                Err(e) if format!("{e:#}").contains("Text file busy") => {
                    thread::sleep(Duration::from_millis(15));
                }
                Err(e) => return Err(e),
            }
        };
        let status = child.wait()?;
        assert!(status.success());

        let log_contents = fs::read_to_string(&log_file)?;
        fs::remove_dir_all(&tmp)?;
        assert!(log_contents.contains("ffmpeg-stderr-marker"));
        assert!(log_contents.contains("-fflags nobuffer"));
        Ok(())
    }
}
