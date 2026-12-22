use std::path::PathBuf;

use anyhow::{Result, bail};
use clap::{Args, Parser, Subcommand};

use crate::config::{
    CameraFacing, DEFAULT_AUDIO_FORMAT, DEFAULT_AUDIO_PORT, DEFAULT_CAMERA_FPS,
    DEFAULT_CAMERA_SIZE, DEFAULT_HOST, DEFAULT_VIDEO_DEV, DEFAULT_VIDEO_FORMAT,
    DEFAULT_VIDEO_PORT, StreamConfig, TransportMode,
};

#[derive(Debug, Parser, Clone)]
#[command(
    name = "droidau",
    version,
    about = "Puente en Linux con TUI para cámara (v4l2loopback) y micrófono (PipeWire/PulseAudio) desde Android vía USB (ADB) o Wi-Fi sin instalar APK"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Commands>,
}

#[derive(Debug, Subcommand, Clone, PartialEq, Eq)]
pub enum Commands {
    /// Abrir la interfaz interactiva TUI (acción por defecto)
    Tui,
    /// Iniciar retransmisión de cámara y audio desde Android
    Start(StartArgs),
    /// Detener el daemon activo, terminar ffmpeg/agente Android y limpiar adb forward / PID
    Stop,
    /// Mostrar el estado del daemon verificando /proc/<pid>
    Status,
    /// Mostrar las últimas líneas del archivo de log
    Logs(LogsArgs),
    #[command(hide = true)]
    DaemonLaunch(StartArgs),
    #[command(hide = true)]
    DaemonWorker(StartArgs),
}

#[derive(Debug, Args, Clone, PartialEq, Eq)]
pub struct StartArgs {
    /// Modo de transporte: usb (cable ADB) o wifi (ADB inalámbrico o TCP directo)
    #[arg(long, short = 'm', value_enum, default_value_t = TransportMode::Usb)]
    pub mode: TransportMode,

    /// Dirección IP o hostname del teléfono Android (requerido en modo wifi)
    #[arg(long)]
    pub host: Option<String>,

    /// Puerto TCP local para el túnel de video
    #[arg(long, default_value_t = DEFAULT_VIDEO_PORT)]
    pub video_port: u16,

    /// Puerto TCP local para el túnel de audio
    #[arg(long, default_value_t = DEFAULT_AUDIO_PORT)]
    pub audio_port: u16,

    /// Ruta del dispositivo v4l2loopback
    #[arg(long, default_value = DEFAULT_VIDEO_DEV)]
    pub video_dev: PathBuf,

    /// Cámara del teléfono a utilizar: back (trasera) o front (frontal)
    #[arg(long, value_enum, default_value_t = CameraFacing::Back)]
    pub camera_facing: CameraFacing,

    /// Resolución de captura de cámara Android (ej. 1280x720, 1920x1080)
    #[arg(long, default_value = DEFAULT_CAMERA_SIZE)]
    pub camera_size: String,

    /// Cuadros por segundo de la cámara Android
    #[arg(long, default_value_t = DEFAULT_CAMERA_FPS)]
    pub camera_fps: u16,

    /// Ejecutar en segundo plano como daemon supervisado
    #[arg(long, short = 'd')]
    pub daemon: bool,

    /// Desactivar el stream de audio (solo cámara)
    #[arg(long)]
    pub no_audio: bool,

    /// No crear fuente virtual dedicada droidau_audio (usar salida PulseAudio por defecto)
    #[arg(long)]
    pub no_virtual_audio: bool,

    /// Conectar a un emisor TCP externo en el teléfono en vez de lanzar el agente Camera2/Mic integrado
    #[arg(long)]
    pub external_tcp: bool,

    /// Formato de entrada de video para ffmpeg (h264, mjpeg, mpegts, auto)
    #[arg(long, default_value = DEFAULT_VIDEO_FORMAT)]
    pub video_format: String,

    /// Formato de entrada de audio para ffmpeg (s16le, opus, ogg, auto)
    #[arg(long, default_value = DEFAULT_AUDIO_FORMAT)]
    pub audio_format: String,
}

#[derive(Debug, Args, Clone, PartialEq, Eq)]
pub struct LogsArgs {
    /// Cantidad de líneas finales del log a mostrar
    #[arg(long, short = 'n', default_value_t = 40)]
    pub lines: usize,
}

impl Cli {
    pub fn effective_command(&self) -> Commands {
        self.command.clone().unwrap_or(Commands::Tui)
    }
}

impl StartArgs {
    pub fn into_stream_config(self, base: Option<StreamConfig>) -> Result<StreamConfig> {
        let host = match self.host {
            Some(h) => h,
            None => match (self.mode, base) {
                (TransportMode::Wifi, Some(existing)) if !existing.host.trim().is_empty() => {
                    existing.host
                }
                (TransportMode::Wifi, _) => {
                    bail!(
                        "Modo Wi-Fi requiere especificar --host <IP> (ej. droidau start --mode wifi --host 192.168.1.191)"
                    );
                }
                (TransportMode::Usb, Some(existing)) => existing.host,
                (TransportMode::Usb, None) => DEFAULT_HOST.to_string(),
            },
        };

        let cfg = StreamConfig {
            mode: self.mode,
            host,
            video_port: self.video_port,
            audio_port: self.audio_port,
            video_dev: self.video_dev,
            virtual_audio: !self.no_virtual_audio,
            audio_enabled: !self.no_audio,
            video_format: self.video_format,
            audio_format: self.audio_format,
            camera_facing: self.camera_facing,
            camera_size: self.camera_size,
            camera_fps: self.camera_fps,
            external_tcp: self.external_tcp,
            ..StreamConfig::default()
        };
        cfg.validate_format()?;
        Ok(cfg)
    }

    pub fn from_stream_config(cfg: &StreamConfig, daemon: bool) -> Self {
        Self {
            mode: cfg.mode,
            host: Some(cfg.host.clone()),
            video_port: cfg.video_port,
            audio_port: cfg.audio_port,
            video_dev: cfg.video_dev.clone(),
            camera_facing: cfg.camera_facing,
            camera_size: cfg.camera_size.clone(),
            camera_fps: cfg.camera_fps,
            daemon,
            no_audio: !cfg.audio_enabled,
            no_virtual_audio: !cfg.virtual_audio,
            external_tcp: cfg.external_tcp,
            video_format: cfg.video_format.clone(),
            audio_format: cfg.audio_format.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_arguments_defaults_to_tui_subcommand() -> Result<()> {
        let cli = Cli::try_parse_from(["droidau"])?;
        assert_eq!(cli.effective_command(), Commands::Tui);

        let explicit = Cli::try_parse_from(["droidau", "tui"])?;
        assert_eq!(explicit.effective_command(), Commands::Tui);
        Ok(())
    }

    #[test]
    fn start_subcommand_parses_wifi_and_camera_flags_and_validates_missing_host() -> Result<()> {
        let cli = Cli::try_parse_from([
            "droidau",
            "start",
            "--mode",
            "wifi",
            "--host",
            "192.168.1.191",
            "--video-port",
            "4747",
            "--audio-port",
            "4748",
            "--video-dev",
            "/dev/video10",
            "--camera-facing",
            "front",
            "--camera-size",
            "1920x1080",
            "--daemon",
        ])?;

        match cli.effective_command() {
            Commands::Start(args) => {
                assert!(args.daemon);
                let cfg = args.into_stream_config(None)?;
                assert_eq!(cfg.mode, TransportMode::Wifi);
                assert_eq!(cfg.host, "192.168.1.191");
                assert_eq!(cfg.camera_facing, CameraFacing::Front);
                assert_eq!(cfg.camera_size, "1920x1080");
            }
            other => anyhow::bail!("Expected Start, got {other:?}"),
        }

        let missing_host = Cli::try_parse_from(["droidau", "start", "--mode", "wifi"])?;
        if let Commands::Start(args) = missing_host.effective_command() {
            assert!(args.into_stream_config(None).is_err());
        }
        Ok(())
    }

    #[test]
    fn stop_status_and_logs_subcommands_parse() -> Result<()> {
        assert_eq!(
            Cli::try_parse_from(["droidau", "stop"])?.effective_command(),
            Commands::Stop
        );
        assert_eq!(
            Cli::try_parse_from(["droidau", "status"])?.effective_command(),
            Commands::Status
        );
        assert_eq!(
            Cli::try_parse_from(["droidau", "logs"])?.effective_command(),
            Commands::Logs(LogsArgs { lines: 40 })
        );
        Ok(())
    }
}
