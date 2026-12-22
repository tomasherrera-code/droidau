use std::env;
use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::config::{StreamConfig, validate_v4l2_path};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolPaths {
    pub adb: Option<PathBuf>,
    pub ffmpeg: Option<PathBuf>,
    pub pactl: Option<PathBuf>,
}

impl ToolPaths {
    pub fn discover() -> Self {
        let path_var = env::var_os("PATH");
        Self::discover_in(path_var.as_deref())
    }

    pub fn discover_in(path_var: Option<&OsStr>) -> Self {
        Self {
            adb: find_executable("adb", path_var),
            ffmpeg: find_executable("ffmpeg", path_var),
            pactl: find_executable("pactl", path_var),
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
                format!("No autorizado ({}) — acepta RSA en el teléfono", serials.join(", "))
            }
            Self::Offline { serials } => {
                format!("Offline ({})", serials.join(", "))
            }
            Self::NoDevices => "Sin dispositivos USB".to_string(),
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
                "No se detectó ningún dispositivo Android por USB. Conecta el cable, activa 'Depuración por USB' y verifica con 'adb devices'."
            ),
            Self::MissingBinary => bail!(
                "No se encontró 'adb' en el sistema. Instálalo con: sudo pacman -S android-tools"
            ),
            Self::Error(msg) => bail!("Fallo al consultar 'adb devices': {msg}"),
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

pub fn setup_adb_forwards(
    adb_bin: &Path,
    serial: &str,
    video_port: u16,
    audio_port: Option<u16>,
) -> Result<()> {
    run_adb_forward(adb_bin, serial, video_port)?;
    if let Some(aport) = audio_port
        && let Err(err) = run_adb_forward(adb_bin, serial, aport)
    {
        let _ = remove_adb_forward(adb_bin, video_port);
        return Err(err);
    }
    Ok(())
}

fn run_adb_forward(adb_bin: &Path, serial: &str, port: u16) -> Result<()> {
    let spec = format!("tcp:{port}");
    let output = Command::new(adb_bin)
        .args(["-s", serial, "forward", &spec, &spec])
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("No se pudo ejecutar '{}' para forward {spec}", adb_bin.display()))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        bail!("Fallo en 'adb -s {serial} forward {spec} {spec}': {stderr}");
    }
    Ok(())
}

fn remove_adb_forward(adb_bin: &Path, port: u16) -> Result<()> {
    let spec = format!("tcp:{port}");
    let _ = Command::new(adb_bin)
        .args(["forward", "--remove", &spec])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    Ok(())
}

pub fn cleanup_adb_forwards(adb_bin: &Path, video_port: u16, audio_port: Option<u16>) {
    let _ = remove_adb_forward(adb_bin, video_port);
    if let Some(aport) = audio_port {
        let _ = remove_adb_forward(adb_bin, aport);
    }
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
        .args([
            "load-module",
            "module-null-sink",
            &sink_arg,
            sink_props,
        ])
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

    // Best-effort virtual microphone remap source from <sink_name>.monitor
    let master_arg = format!("master={sink_name}.monitor");
    let source_arg = format!("source_name={sink_name}_mic");
    let source_props = "source_properties=device.description=Droidau_Microphone";
    if let Ok(remap_out) = Command::new(pactl_bin)
        .args([
            "load-module",
            "module-remap-source",
            &master_arg,
            &source_arg,
            source_props,
        ])
        .stdin(Stdio::null())
        .output()
        && remap_out.status.success()
        && let Ok(id) = String::from_utf8_lossy(&remap_out.stdout)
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
        "info".to_string(),
        "-nostdin".to_string(),
        "-fflags".to_string(),
        "nobuffer".to_string(),
        "-flags".to_string(),
        "low_delay".to_string(),
        "-probesize".to_string(),
        "32768".to_string(),
        "-analyzeduration".to_string(),
        "0".to_string(),
    ];

    let fmt = cfg.video_format.trim().to_ascii_lowercase();
    if fmt != "auto" && !fmt.is_empty() {
        args.push("-f".to_string());
        args.push(fmt);
    }

    let url = format!(
        "tcp://{}:{}?timeout=5000000",
        cfg.target_host(),
        cfg.video_port
    );
    args.extend([
        "-i".to_string(),
        url,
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
        "info".to_string(),
        "-nostdin".to_string(),
        "-fflags".to_string(),
        "nobuffer".to_string(),
        "-flags".to_string(),
        "low_delay".to_string(),
    ];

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

    let url = format!(
        "tcp://{}:{}?timeout=5000000",
        cfg.target_host(),
        cfg.audio_port
    );
    let pulse_target = if cfg.virtual_audio {
        cfg.audio_sink_name.clone()
    } else {
        "default".to_string()
    };

    args.extend(["-i".to_string(), url, "-f".to_string(), "pulse".to_string(), pulse_target]);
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

    // Howard Hinnant civil-from-days algorithm (UTC)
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
        fs::write(&script, body)?;
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755))?;
        Ok(script)
    }

    #[test]
    fn parses_adb_devices_authorized_unauthorized_offline_and_empty() {
        let auth = "List of devices attached\n* daemon started successfully\nR58M42ABCDE\tdevice\n\n";
        let state = parse_adb_devices(auth);
        assert_eq!(
            state,
            AdbState::Authorized {
                serials: vec!["R58M42ABCDE".to_string()]
            }
        );
        assert_eq!(state.primary_serial().ok(), Some("R58M42ABCDE"));

        let unauth = "List of devices attached\nR58M42ABCDE\tunauthorized\n";
        let unauth_state = parse_adb_devices(unauth);
        assert_eq!(
            unauth_state,
            AdbState::Unauthorized {
                serials: vec!["R58M42ABCDE".to_string()]
            }
        );
        assert!(unauth_state.primary_serial().is_err());

        let offline = "List of devices attached\nemulator-5554\toffline\n";
        assert_eq!(
            parse_adb_devices(offline),
            AdbState::Offline {
                serials: vec!["emulator-5554".to_string()]
            }
        );

        let empty = "List of devices attached\n\n";
        assert_eq!(parse_adb_devices(empty), AdbState::NoDevices);
    }

    #[test]
    fn adb_forwards_setup_and_cleanup_invoke_expected_commands() -> Result<()> {
        let tmp = std::env::temp_dir().join(format!("droidau-adb-test-{}", std::process::id()));
        fs::create_dir_all(&tmp)?;
        let log = tmp.join("adb_calls.txt");
        let adb = write_executable(
            &tmp,
            "adb",
            &format!(
                "#!/bin/sh\necho \"$@\" >> '{}'\nexit 0\n",
                log.display()
            ),
        )?;

        setup_adb_forwards(&adb, "SER123", 4747, Some(4748))?;
        cleanup_adb_forwards(&adb, 4747, Some(4748));

        let recorded = fs::read_to_string(&log)?;
        fs::remove_dir_all(&tmp)?;
        assert!(recorded.contains("-s SER123 forward tcp:4747 tcp:4747"));
        assert!(recorded.contains("-s SER123 forward tcp:4748 tcp:4748"));
        assert!(recorded.contains("forward --remove tcp:4747"));
        assert!(recorded.contains("forward --remove tcp:4748"));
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
                "#!/bin/sh\necho \"$@\" >> '{}'\nif [ \"$1\" = \"list\" ]; then\n  echo \"0\talsa_output.pci\"\n  exit 0\nelif [ \"$1\" = \"load-module\" ] && [ \"$2\" = \"module-null-sink\" ]; then\n  echo \"42\"\n  exit 0\nelif [ \"$1\" = \"load-module\" ] && [ \"$2\" = \"module-remap-source\" ]; then\n  echo \"43\"\n  exit 0\nfi\nexit 0\n",
                log.display()
            ),
        )?;

        let setup = setup_virtual_audio(&pactl, "droidau_audio")?;
        assert_eq!(setup.sink_name, "droidau_audio");
        assert_eq!(setup.loaded_modules, vec![42, 43]);

        teardown_virtual_audio(&pactl, &setup.loaded_modules);
        let recorded = fs::read_to_string(&log)?;
        fs::remove_dir_all(&tmp)?;
        assert!(recorded.contains("load-module module-null-sink sink_name=droidau_audio"));
        assert!(recorded.contains("unload-module 43"));
        assert!(recorded.contains("unload-module 42"));
        Ok(())
    }

    #[test]
    fn ffmpeg_builders_include_low_latency_flags_and_redirect_stderr_to_log() -> Result<()> {
        let cfg = StreamConfig::default();
        let v_args = build_video_ffmpeg_args(&cfg);
        assert!(v_args.windows(2).any(|w| w == ["-fflags", "nobuffer"]));
        assert!(v_args.windows(2).any(|w| w == ["-flags", "low_delay"]));
        assert!(v_args.windows(2).any(|w| w == ["-f", "v4l2"]));
        assert_eq!(v_args.last().map(String::as_str), Some("/dev/video10"));

        let a_args = build_audio_ffmpeg_args(&cfg);
        assert!(a_args.windows(2).any(|w| w == ["-fflags", "nobuffer"]));
        assert!(a_args.windows(2).any(|w| w == ["-flags", "low_delay"]));
        assert!(a_args.windows(2).any(|w| w == ["-f", "pulse"]));
        assert_eq!(a_args.last().map(String::as_str), Some("droidau_audio"));

        let tmp = std::env::temp_dir().join(format!("droidau-ffmpeg-test-{}", std::process::id()));
        fs::create_dir_all(&tmp)?;
        let log_file = tmp.join("droidau.log");
        let mock_ffmpeg = write_executable(
            &tmp,
            "ffmpeg",
            "#!/bin/sh\necho \"ffmpeg-stderr-marker $*\" >&2\nexit 0\n",
        )?;

        let mut child = spawn_logged_ffmpeg(&mock_ffmpeg, &v_args, &log_file)?;
        let status = child.wait()?;
        assert!(status.success());

        let log_contents = fs::read_to_string(&log_file)?;
        fs::remove_dir_all(&tmp)?;
        assert!(log_contents.contains("ffmpeg-stderr-marker"));
        assert!(log_contents.contains("-fflags nobuffer"));
        Ok(())
    }
}
