use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::net::IpAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use anyhow::{Context, Result, bail};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};

pub const DEFAULT_HOST: &str = "192.168.1.100";
pub const DEFAULT_VIDEO_PORT: u16 = 4747;
pub const DEFAULT_AUDIO_PORT: u16 = 4748;
pub const DEFAULT_VIDEO_DEV: &str = "/dev/video10";
pub const DEFAULT_AUDIO_SINK: &str = "droidau_audio";
pub const DEFAULT_VIDEO_FORMAT: &str = "h264";
pub const DEFAULT_AUDIO_FORMAT: &str = "s16le";
pub const DEFAULT_CAMERA_SIZE: &str = "1280x720";
pub const DEFAULT_CAMERA_FPS: u16 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ValueEnum, Default)]
#[serde(rename_all = "lowercase")]
pub enum TransportMode {
    #[default]
    Usb,
    Wifi,
}

impl TransportMode {
    pub fn toggle(self) -> Self {
        match self {
            Self::Usb => Self::Wifi,
            Self::Wifi => Self::Usb,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Usb => "USB (ADB)",
            Self::Wifi => "Wi-Fi",
        }
    }
}

impl fmt::Display for TransportMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Usb => write!(f, "usb"),
            Self::Wifi => write!(f, "wifi"),
        }
    }
}

impl FromStr for TransportMode {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "usb" | "adb" => Ok(Self::Usb),
            "wifi" | "wi-fi" => Ok(Self::Wifi),
            other => bail!("Modo inválido '{other}': usa 'usb' o 'wifi'"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ValueEnum, Default)]
#[serde(rename_all = "lowercase")]
pub enum CameraFacing {
    #[default]
    Back,
    Front,
}

impl CameraFacing {
    pub fn toggle(self) -> Self {
        match self {
            Self::Back => Self::Front,
            Self::Front => Self::Back,
        }
    }

    pub fn as_scrcpy_str(self) -> &'static str {
        match self {
            Self::Back => "back",
            Self::Front => "front",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Back => "Trasera (back)",
            Self::Front => "Frontal (front)",
        }
    }
}

impl fmt::Display for CameraFacing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_scrcpy_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StreamConfig {
    pub mode: TransportMode,
    pub host: String,
    pub video_port: u16,
    pub audio_port: u16,
    pub video_dev: PathBuf,
    pub virtual_audio: bool,
    pub audio_enabled: bool,
    pub audio_sink_name: String,
    pub video_format: String,
    pub audio_format: String,
    pub camera_facing: CameraFacing,
    pub camera_size: String,
    pub camera_fps: u16,
    pub external_tcp: bool,
}

impl Default for StreamConfig {
    fn default() -> Self {
        Self {
            mode: TransportMode::Usb,
            host: DEFAULT_HOST.to_string(),
            video_port: DEFAULT_VIDEO_PORT,
            audio_port: DEFAULT_AUDIO_PORT,
            video_dev: PathBuf::from(DEFAULT_VIDEO_DEV),
            virtual_audio: true,
            audio_enabled: true,
            audio_sink_name: DEFAULT_AUDIO_SINK.to_string(),
            video_format: DEFAULT_VIDEO_FORMAT.to_string(),
            audio_format: DEFAULT_AUDIO_FORMAT.to_string(),
            camera_facing: CameraFacing::Back,
            camera_size: DEFAULT_CAMERA_SIZE.to_string(),
            camera_fps: DEFAULT_CAMERA_FPS,
            external_tcp: false,
        }
    }
}

impl StreamConfig {
    /// Logical remote host shown to the user (127.0.0.1 for USB, phone IP for Wi-Fi).
    pub fn target_host(&self) -> &str {
        match self.mode {
            TransportMode::Usb => "127.0.0.1",
            TransportMode::Wifi => self.host.trim(),
        }
    }

    /// Actual TCP host that local `ffmpeg` connects to:
    /// - Built-in Android Camera2/Mic bridge (`!external_tcp`) always tunnels via local `adb forward` (`127.0.0.1`),
    ///   whether ADB is connected over USB cable or over Wi-Fi (`<host>:5555`).
    /// - External TCP mode (`external_tcp == true`) connects directly to `<host>` in Wi-Fi mode.
    pub fn ffmpeg_connect_host(&self) -> &str {
        if !self.external_tcp || self.mode == TransportMode::Usb {
            "127.0.0.1"
        } else {
            self.host.trim()
        }
    }

    pub fn validate_format(&self) -> Result<()> {
        let allow_file = std::env::var("DROIDAU_ALLOW_FILE_VIDEO_DEV")
            .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        self.validate_format_with_file_override(allow_file)
    }

    pub fn validate_format_with_file_override(&self, allow_file_video_dev: bool) -> Result<()> {
        if self.video_port == 0 {
            bail!("El puerto de video debe estar entre 1 y 65535");
        }
        if self.audio_enabled && self.audio_port == 0 {
            bail!("El puerto de audio debe estar entre 1 y 65535");
        }
        if self.audio_enabled && self.video_port == self.audio_port {
            bail!(
                "Los puertos de video y audio deben ser distintos (ambos usan {})",
                self.video_port
            );
        }

        if !allow_file_video_dev {
            validate_v4l2_path(&self.video_dev)?;
        }

        validate_camera_size(&self.camera_size)?;
        if !(5..=120).contains(&self.camera_fps) {
            bail!(
                "FPS de cámara inválido ({}): usa un valor entre 5 y 120",
                self.camera_fps
            );
        }

        let vfmt = self.video_format.trim().to_ascii_lowercase();
        if !matches!(vfmt.as_str(), "auto" | "mjpeg" | "h264" | "mpegts") {
            bail!(
                "Formato de video no soportado '{}': usa h264, mjpeg, mpegts o auto",
                self.video_format
            );
        }

        let afmt = self.audio_format.trim().to_ascii_lowercase();
        if !matches!(afmt.as_str(), "auto" | "s16le" | "opus" | "ogg" | "aac" | "mp3") {
            bail!(
                "Formato de audio no soportado '{}': usa s16le, opus, ogg, aac, mp3 o auto",
                self.audio_format
            );
        }

        if self.mode == TransportMode::Wifi {
            validate_host_or_ip(&self.host)?;
        }

        Ok(())
    }
}

pub fn validate_camera_size(raw: &str) -> Result<()> {
    let trimmed = raw.trim();
    let Some((w_str, h_str)) = trimmed.split_once('x') else {
        bail!("Resolución inválida '{trimmed}': usa formato ANCHOxALTO (ej. 1280x720 o 1920x1080)");
    };
    let Ok(w) = w_str.parse::<u32>() else {
        bail!("Ancho de cámara inválido en '{trimmed}'");
    };
    let Ok(h) = h_str.parse::<u32>() else {
        bail!("Alto de cámara inválido en '{trimmed}'");
    };
    if w < 160 || h < 120 || w > 7680 || h > 4320 || w % 2 != 0 || h % 2 != 0 {
        bail!(
            "Resolución '{trimmed}' fuera de rango: usa dimensiones pares entre 160x120 y 7680x4320 (ej. 1280x720)"
        );
    }
    Ok(())
}

pub fn validate_v4l2_path(path: &Path) -> Result<()> {
    let raw = path
        .to_str()
        .context("La ruta del dispositivo de video contiene caracteres no UTF-8")?;
    if std::env::var("DROIDAU_ALLOW_FILE_VIDEO_DEV")
        .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        && !raw.trim().is_empty()
    {
        return Ok(());
    }
    let Some(suffix) = raw.strip_prefix("/dev/video") else {
        bail!(
            "Ruta de cámara virtual inválida '{raw}': debe tener formato /dev/video<N> (ej. /dev/video10)"
        );
    };
    if suffix.is_empty() || !suffix.chars().all(|c| c.is_ascii_digit()) {
        bail!(
            "Ruta de cámara virtual inválida '{raw}': el sufijo después de /dev/video debe ser numérico (ej. /dev/video10)"
        );
    }
    Ok(())
}

pub fn validate_host_or_ip(raw_host: &str) -> Result<()> {
    let host = raw_host.trim();
    if host.is_empty() {
        bail!("Modo Wi-Fi requiere una dirección IP o hostname (ej. --host 192.168.1.191)");
    }
    if host.contains("://") || host.contains('/') {
        bail!(
            "Formato de host inválido '{host}': indica solo la IP o hostname sin esquema ni ruta (ej. 192.168.1.191)"
        );
    }
    if host.parse::<IpAddr>().is_ok() {
        return Ok(());
    }
    if host.chars().all(|c| c.is_ascii_digit() || c == '.') {
        bail!("Dirección IPv4 inválida '{host}' (ej. válido: 192.168.1.191)");
    }
    if host.contains(':') {
        bail!(
            "Dirección IPv6 o host inválido '{host}': no incluyas el puerto en --host (usa --video-port y --audio-port)"
        );
    }
    if host.len() > 253 {
        bail!("El hostname '{host}' excede los 253 caracteres permitidos");
    }
    for label in host.split('.') {
        if label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        {
            bail!("Hostname o dirección IP inválida '{host}'");
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimePaths {
    pub runtime_dir: PathBuf,
    pub pid_file: PathBuf,
    pub log_file: PathBuf,
    pub state_file: PathBuf,
}

impl RuntimePaths {
    pub fn resolve() -> Self {
        let uid = nix::unistd::Uid::current().as_raw();
        let xdg = std::env::var_os("XDG_RUNTIME_DIR");
        Self::resolve_from_env(xdg.as_deref(), uid)
    }

    pub fn resolve_from_env(xdg_runtime_dir: Option<&OsStr>, uid: u32) -> Self {
        let base_dir = xdg_runtime_dir
            .filter(|val| !val.is_empty())
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .map(|path| path.join("droidau"))
            .unwrap_or_else(|| PathBuf::from(format!("/tmp/droidau-{uid}")));

        Self::from_dir(base_dir)
    }

    pub fn from_dir(runtime_dir: PathBuf) -> Self {
        let pid_file = runtime_dir.join("droidau.pid");
        let log_file = runtime_dir.join("droidau.log");
        let state_file = runtime_dir.join("droidau.state.toml");
        Self {
            runtime_dir,
            pid_file,
            log_file,
            state_file,
        }
    }

    pub fn ensure_dir(&self) -> Result<()> {
        fs::create_dir_all(&self.runtime_dir).with_context(|| {
            format!(
                "No se pudo crear el directorio de runtime '{}'",
                self.runtime_dir.display()
            )
        })?;
        let perms = fs::Permissions::from_mode(0o700);
        let _ = fs::set_permissions(&self.runtime_dir, perms);
        Ok(())
    }
}

pub fn user_config_path() -> Option<PathBuf> {
    let xdg = std::env::var_os("XDG_CONFIG_HOME");
    let home = std::env::var_os("HOME");
    user_config_path_from_env(xdg.as_deref(), home.as_deref())
}

pub fn user_config_path_from_env(
    xdg_config_home: Option<&OsStr>,
    home: Option<&OsStr>,
) -> Option<PathBuf> {
    if let Some(xdg_dir) = xdg_config_home.filter(|v| !v.is_empty()).map(PathBuf::from)
        && xdg_dir.is_absolute()
    {
        return Some(xdg_dir.join("droidau").join("config.toml"));
    }
    home.filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .map(|h| h.join(".config").join("droidau").join("config.toml"))
}

pub fn load_config_file(path: &Path) -> Result<StreamConfig> {
    let raw = fs::read_to_string(path).with_context(|| {
        format!(
            "No se pudo leer el archivo de configuración '{}'",
            path.display()
        )
    })?;
    let cfg: StreamConfig = toml::from_str(&raw).with_context(|| {
        format!(
            "Formato TOML inválido en el archivo de configuración '{}'",
            path.display()
        )
    })?;
    Ok(cfg)
}

pub fn load_or_default_config() -> StreamConfig {
    if let Some(path) = user_config_path()
        && path.exists()
        && let Ok(cfg) = load_config_file(&path)
    {
        return cfg;
    }
    StreamConfig::default()
}

pub fn save_config_file(path: &Path, cfg: &StreamConfig) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).with_context(|| {
            format!(
                "No se pudo crear el directorio de configuración '{}'",
                parent.display()
            )
        })?;
    }
    let serialized =
        toml::to_string_pretty(cfg).context("No se pudo serializar la configuración a TOML")?;
    fs::write(path, serialized).with_context(|| {
        format!(
            "No se pudo guardar el archivo de configuración '{}'",
            path.display()
        )
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    #[test]
    fn runtime_paths_prefer_valid_xdg_runtime_dir_and_fallback_to_tmp_uid() {
        let xdg = OsString::from("/run/user/1000");
        let paths = RuntimePaths::resolve_from_env(Some(&xdg), 1000);
        assert_eq!(paths.runtime_dir, PathBuf::from("/run/user/1000/droidau"));
        assert_eq!(
            paths.pid_file,
            PathBuf::from("/run/user/1000/droidau/droidau.pid")
        );
        assert_eq!(
            paths.log_file,
            PathBuf::from("/run/user/1000/droidau/droidau.log")
        );

        let fallback = RuntimePaths::resolve_from_env(None, 1000);
        assert_eq!(fallback.runtime_dir, PathBuf::from("/tmp/droidau-1000"));
        assert_eq!(
            fallback.pid_file,
            PathBuf::from("/tmp/droidau-1000/droidau.pid")
        );
        assert_eq!(
            fallback.log_file,
            PathBuf::from("/tmp/droidau-1000/droidau.log")
        );

        let relative = OsString::from("relative/dir");
        let rel_fallback = RuntimePaths::resolve_from_env(Some(&relative), 1001);
        assert_eq!(rel_fallback.runtime_dir, PathBuf::from("/tmp/droidau-1001"));
    }

    #[test]
    fn stream_config_validates_wifi_host_ports_camera_size_and_v4l2_device_path() {
        let mut cfg = StreamConfig {
            mode: TransportMode::Wifi,
            host: "192.168.1.42".to_string(),
            ..StreamConfig::default()
        };
        assert!(cfg.validate_format().is_ok());
        assert_eq!(cfg.target_host(), "192.168.1.42");
        assert_eq!(cfg.ffmpeg_connect_host(), "127.0.0.1");

        cfg.external_tcp = true;
        assert_eq!(cfg.ffmpeg_connect_host(), "192.168.1.42");
        cfg.external_tcp = false;

        cfg.mode = TransportMode::Usb;
        assert_eq!(cfg.target_host(), "127.0.0.1");

        cfg.mode = TransportMode::Wifi;
        cfg.host = "999.168.1.1".to_string();
        assert!(cfg.validate_format().is_err());

        cfg.host = "".to_string();
        assert!(cfg.validate_format().is_err());

        cfg.host = "http://192.168.1.42:4747".to_string();
        assert!(cfg.validate_format().is_err());

        cfg.host = "pixel8.local".to_string();
        assert!(cfg.validate_format().is_ok());

        cfg.host = "192.168.1.42".to_string();
        cfg.camera_size = "1281x720".to_string();
        assert!(cfg.validate_format().is_err());
        cfg.camera_size = "1280x720".to_string();

        cfg.video_port = 0;
        assert!(cfg.validate_format().is_err());

        cfg.video_port = 4747;
        cfg.audio_port = 4747;
        assert!(cfg.validate_format().is_err());

        cfg.audio_port = 4748;
        cfg.video_dev = PathBuf::from("/tmp/not_v4l2");
        assert!(cfg.validate_format().is_err());
    }

    #[test]
    fn config_roundtrips_toml_cleanly() -> Result<()> {
        let tmp = std::env::temp_dir().join(format!("droidau-cfg-test-{}", std::process::id()));
        fs::create_dir_all(&tmp)?;
        let file = tmp.join("config.toml");

        let cfg = StreamConfig {
            mode: TransportMode::Wifi,
            host: "10.0.0.25".to_string(),
            video_port: 5000,
            audio_port: 5001,
            video_dev: PathBuf::from("/dev/video12"),
            camera_facing: CameraFacing::Front,
            camera_size: "1920x1080".to_string(),
            ..StreamConfig::default()
        };
        save_config_file(&file, &cfg)?;
        let loaded = load_config_file(&file)?;
        fs::remove_dir_all(&tmp)?;
        assert_eq!(loaded, cfg);
        Ok(())
    }
}
