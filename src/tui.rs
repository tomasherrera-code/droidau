use std::io::{self, Stdout};
use std::path::PathBuf;
use std::sync::Once;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use crossterm::cursor::{Hide, Show};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::prelude::*;
use ratatui::widgets::{Block, BorderType, Borders, Paragraph};

use crate::backend::{
    AdbState, ToolPaths, V4l2Status, allow_regular_file_video_dev, append_log_line,
    is_tcp_adb_serial, probe_adb_state, probe_phone_wifi_ip, probe_v4l2_device, read_log_tail,
};
use crate::config::{
    CameraFacing, RuntimePaths, StreamConfig, TransportMode, load_or_default_config,
    save_config_file, user_config_path,
};
use crate::daemon::{
    DaemonStatus, format_uptime, inspect_daemon_status, spawn_daemon_background, stop_daemon,
};

static PANIC_HOOK_INIT: Once = Once::new();

const BG_CANVAS: Color = Color::Rgb(14, 17, 23);
const BG_SURFACE: Color = Color::Rgb(20, 25, 34);
const BG_BAR: Color = Color::Rgb(24, 30, 42);
const FG_PRIMARY: Color = Color::Rgb(226, 232, 240);
const FG_SECONDARY: Color = Color::Rgb(148, 163, 184);
const FG_MUTED: Color = Color::Rgb(100, 116, 139);
const ACCENT: Color = Color::Rgb(88, 166, 255);
const BORDER_IDLE: Color = Color::Rgb(51, 61, 79);
const STATUS_OK: Color = Color::Rgb(74, 222, 128);
const STATUS_WARN: Color = Color::Rgb(250, 204, 21);
const STATUS_ERR: Color = Color::Rgb(248, 113, 113);

fn restore_terminal_best_effort() {
    let _ = disable_raw_mode();
    let _ = execute!(io::stdout(), LeaveAlternateScreen, Show);
}

pub fn install_panic_hook() {
    PANIC_HOOK_INIT.call_once(|| {
        let original_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |panic_info| {
            restore_terminal_best_effort();
            original_hook(panic_info);
        }));
    });
}

struct TerminalGuard {
    terminal: Terminal<CrosstermBackend<Stdout>>,
}

impl TerminalGuard {
    fn enter() -> Result<Self> {
        install_panic_hook();
        enable_raw_mode()
            .context("No se pudo activar raw mode en la terminal (¿hay un TTY activo?)")?;
        let mut stdout = io::stdout();
        if let Err(err) = execute!(stdout, EnterAlternateScreen, Hide) {
            let _ = disable_raw_mode();
            return Err(err).context("No se pudo abrir la pantalla alternativa de la terminal");
        }
        let backend = CrosstermBackend::new(stdout);
        match Terminal::new(backend) {
            Ok(terminal) => Ok(Self { terminal }),
            Err(err) => {
                restore_terminal_best_effort();
                Err(err).context("No se pudo inicializar el motor Ratatui")
            }
        }
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore_terminal_best_effort();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveSection {
    Config,
    Status,
    Logs,
}

impl ActiveSection {
    pub fn next(self) -> Self {
        match self {
            Self::Config => Self::Status,
            Self::Status => Self::Logs,
            Self::Logs => Self::Config,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::Config => Self::Logs,
            Self::Status => Self::Config,
            Self::Logs => Self::Status,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigField {
    Mode,
    CameraFacing,
    Host,
    VideoPort,
    AudioPort,
    VideoDev,
    VirtualAudio,
}

impl ConfigField {
    const ALL: [Self; 7] = [
        Self::Mode,
        Self::CameraFacing,
        Self::Host,
        Self::VideoPort,
        Self::AudioPort,
        Self::VideoDev,
        Self::VirtualAudio,
    ];

    fn next(self) -> Self {
        let idx = Self::ALL.iter().position(|f| *f == self).unwrap_or(0);
        Self::ALL[(idx + 1) % Self::ALL.len()]
    }

    fn prev(self) -> Self {
        let idx = Self::ALL.iter().position(|f| *f == self).unwrap_or(0);
        Self::ALL[(idx + Self::ALL.len() - 1) % Self::ALL.len()]
    }
}

pub struct TuiApp {
    pub paths: RuntimePaths,
    pub tools: ToolPaths,
    pub config: StreamConfig,
    pub section: ActiveSection,
    pub selected_field: ConfigField,
    pub edit_buffer: Option<String>,
    pub daemon_status: DaemonStatus,
    pub adb_state: AdbState,
    pub v4l2_status: V4l2Status,
    pub logs: Vec<String>,
    pub log_scroll: usize,
    pub banner: Option<(bool, String)>,
    pub session_attached: bool,
    pub should_quit: bool,
    pub wifi_ip_probed: bool,
}

impl TuiApp {
    pub fn new(paths: RuntimePaths, tools: ToolPaths, config: StreamConfig) -> Self {
        Self {
            paths,
            tools,
            config,
            section: ActiveSection::Config,
            selected_field: ConfigField::Mode,
            edit_buffer: None,
            daemon_status: DaemonStatus::Stopped,
            adb_state: AdbState::NoDevices,
            v4l2_status: V4l2Status::Missing,
            logs: Vec::new(),
            log_scroll: 0,
            banner: None,
            session_attached: false,
            should_quit: false,
            wifi_ip_probed: false,
        }
    }

    pub fn refresh_snapshot(&mut self) {
        self.tools = ToolPaths::discover();
        self.daemon_status = inspect_daemon_status(&self.paths);
        self.adb_state = probe_adb_state(&self.tools);

        if !self.wifi_ip_probed
            && let (Some(adb_bin), AdbState::Authorized { serials }) =
                (self.tools.adb.as_deref(), &self.adb_state)
            && let Some(usb_serial) = serials.iter().find(|s| !is_tcp_adb_serial(s))
        {
            self.wifi_ip_probed = true;
            if let Some(detected_ip) = probe_phone_wifi_ip(adb_bin, usb_serial)
                && self.config.host != detected_ip
            {
                self.config.host = detected_ip;
                self.persist_config_best_effort();
            }
        }

        let active_vdev = match &self.daemon_status {
            DaemonStatus::Running { state, .. } => &state.video_dev,
            _ => &self.config.video_dev,
        };
        self.v4l2_status = probe_v4l2_device(active_vdev, allow_regular_file_video_dev());
        self.logs = read_log_tail(&self.paths.log_file, 120);
    }

    fn persist_config_best_effort(&self) {
        if let Some(cfg_path) = user_config_path() {
            let _ = save_config_file(&cfg_path, &self.config);
        }
    }

    fn begin_field_action(&mut self) {
        match self.selected_field {
            ConfigField::Mode => {
                self.config.mode = self.config.mode.toggle();
                self.persist_config_best_effort();
                self.banner = Some((
                    true,
                    format!("Modo cambiado a {}", self.config.mode.label()),
                ));
            }
            ConfigField::CameraFacing => {
                self.config.camera_facing = self.config.camera_facing.toggle();
                self.persist_config_best_effort();
                self.banner = Some((
                    true,
                    format!("Cámara seleccionada: {}", self.config.camera_facing.label()),
                ));
            }
            ConfigField::VirtualAudio => {
                self.config.audio_enabled = !self.config.audio_enabled;
                if self.config.audio_enabled {
                    self.config.virtual_audio = true;
                }
                self.persist_config_best_effort();
                let desc = if self.config.audio_enabled {
                    format!(
                        "Micrófono virtual '{}_mic' activado (sin eco local)",
                        self.config.audio_sink_name
                    )
                } else {
                    "Micrófono desactivado (solo cámara)".to_string()
                };
                self.banner = Some((true, desc));
            }
            ConfigField::Host => {
                self.edit_buffer = Some(self.config.host.clone());
            }
            ConfigField::VideoPort => {
                self.edit_buffer = Some(self.config.video_port.to_string());
            }
            ConfigField::AudioPort => {
                self.edit_buffer = Some(self.config.audio_port.to_string());
            }
            ConfigField::VideoDev => {
                self.edit_buffer = Some(self.config.video_dev.to_string_lossy().into_owned());
            }
        }
    }

    fn commit_field_edit(&mut self) {
        let Some(raw) = self.edit_buffer.take() else {
            return;
        };
        let trimmed = raw.trim().to_string();
        let mut candidate = self.config.clone();

        match self.selected_field {
            ConfigField::Host => {
                candidate.host = trimmed;
            }
            ConfigField::VideoPort => match trimmed.parse::<u16>() {
                Ok(port) => candidate.video_port = port,
                Err(_) => {
                    self.banner = Some((
                        false,
                        format!("Puerto de video inválido '{trimmed}': usa un número 1..65535"),
                    ));
                    return;
                }
            },
            ConfigField::AudioPort => match trimmed.parse::<u16>() {
                Ok(port) => candidate.audio_port = port,
                Err(_) => {
                    self.banner = Some((
                        false,
                        format!("Puerto de audio inválido '{trimmed}': usa un número 1..65535"),
                    ));
                    return;
                }
            },
            ConfigField::VideoDev => {
                candidate.video_dev = PathBuf::from(trimmed);
            }
            ConfigField::Mode | ConfigField::CameraFacing | ConfigField::VirtualAudio => {}
        }

        match candidate.validate_format() {
            Ok(()) => {
                self.config = candidate;
                self.v4l2_status =
                    probe_v4l2_device(&self.config.video_dev, allow_regular_file_video_dev());
                self.persist_config_best_effort();
                self.banner = Some((true, "Configuración actualizada".to_string()));
            }
            Err(err) => {
                self.banner = Some((false, first_line(&err.to_string())));
            }
        }
    }

    fn toggle_start_stop(&mut self) {
        match &self.daemon_status {
            DaemonStatus::Running { .. } | DaemonStatus::OrphanPid { .. } => {
                match stop_daemon(&self.paths, &self.tools) {
                    Ok(msg) => {
                        self.session_attached = false;
                        self.banner = Some((true, first_line(&msg)));
                    }
                    Err(err) => {
                        self.banner = Some((false, first_line(&err.to_string())));
                    }
                }
                self.refresh_snapshot();
            }
            DaemonStatus::Stopped => {
                match spawn_daemon_background(&self.config, &self.paths, &self.tools) {
                    Ok(pid) => {
                        self.session_attached = true;
                        self.banner = Some((
                            true,
                            format!(
                                "Stream iniciado (PID {pid}) — presiona 'd' para dejarlo en segundo plano al salir"
                            ),
                        ));
                    }
                    Err(err) => {
                        self.banner = Some((false, first_line(&err.to_string())));
                    }
                }
                self.refresh_snapshot();
            }
        }
    }

    fn detach_to_daemon(&mut self) {
        match &self.daemon_status {
            DaemonStatus::Running { pid, .. } => {
                let active_pid = *pid;
                self.session_attached = false;
                append_log_line(
                    &self.paths.log_file,
                    "INFO",
                    &format!(
                        "TUI desacoplada: el daemon continúa en segundo plano (PID {active_pid})"
                    ),
                );
                self.should_quit = true;
            }
            DaemonStatus::Stopped | DaemonStatus::OrphanPid { .. } => {
                match spawn_daemon_background(&self.config, &self.paths, &self.tools) {
                    Ok(pid) => {
                        self.session_attached = false;
                        append_log_line(
                            &self.paths.log_file,
                            "INFO",
                            &format!(
                                "Stream iniciado directamente en segundo plano desde TUI (PID {pid})"
                            ),
                        );
                        self.should_quit = true;
                    }
                    Err(err) => {
                        self.banner = Some((false, first_line(&err.to_string())));
                        self.refresh_snapshot();
                    }
                }
            }
        }
    }

    fn request_quit(&mut self) {
        if self.session_attached && matches!(self.daemon_status, DaemonStatus::Running { .. }) {
            let _ = stop_daemon(&self.paths, &self.tools);
            self.session_attached = false;
        }
        self.should_quit = true;
    }

    pub fn handle_key(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }

        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.request_quit();
            return;
        }

        if self.edit_buffer.is_some() {
            match key.code {
                KeyCode::Esc => {
                    self.edit_buffer = None;
                    self.banner = Some((true, "Edición cancelada".to_string()));
                }
                KeyCode::Enter => {
                    self.commit_field_edit();
                }
                KeyCode::Tab => {
                    self.commit_field_edit();
                    self.selected_field = self.selected_field.next();
                }
                KeyCode::Backspace => {
                    if let Some(buf) = self.edit_buffer.as_mut() {
                        buf.pop();
                    }
                }
                KeyCode::Char(ch) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    if let Some(buf) = self.edit_buffer.as_mut() {
                        buf.push(ch);
                    }
                }
                _ => {}
            }
            return;
        }

        match key.code {
            KeyCode::Tab => {
                self.section = self.section.next();
            }
            KeyCode::BackTab => {
                self.section = self.section.prev();
            }
            KeyCode::Char('q') => {
                self.request_quit();
            }
            KeyCode::Char('m') => {
                self.config.mode = self.config.mode.toggle();
                self.persist_config_best_effort();
                self.banner = Some((
                    true,
                    format!("Modo alternado a {}", self.config.mode.label()),
                ));
            }
            KeyCode::Char('c') => {
                self.config.camera_facing = self.config.camera_facing.toggle();
                self.persist_config_best_effort();
                self.banner = Some((
                    true,
                    format!("Cámara alternada a {}", self.config.camera_facing.label()),
                ));
            }
            KeyCode::Char('s') => {
                self.toggle_start_stop();
            }
            KeyCode::Char('d') => {
                self.detach_to_daemon();
            }
            KeyCode::Char('r') => {
                self.wifi_ip_probed = false;
                self.refresh_snapshot();
                self.banner = Some((true, "Estado actualizado".to_string()));
            }
            KeyCode::Up | KeyCode::Char('k') => match self.section {
                ActiveSection::Config => {
                    self.selected_field = self.selected_field.prev();
                }
                ActiveSection::Logs => {
                    self.log_scroll = self.log_scroll.saturating_add(1);
                }
                ActiveSection::Status => {}
            },
            KeyCode::Down | KeyCode::Char('j') => match self.section {
                ActiveSection::Config => {
                    self.selected_field = self.selected_field.next();
                }
                ActiveSection::Logs => {
                    self.log_scroll = self.log_scroll.saturating_sub(1);
                }
                ActiveSection::Status => {}
            },
            KeyCode::Enter | KeyCode::Char('e') if self.section == ActiveSection::Config => {
                self.begin_field_action();
            }
            _ => {}
        }
    }
}

fn first_line(text: &str) -> String {
    text.lines().next().unwrap_or(text).trim().to_string()
}

fn truncate_str(input: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = input.chars().count();
    if count <= max_chars {
        return input.to_string();
    }
    let kept: String = input.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{kept}…")
}

pub fn render_ui(frame: &mut Frame, app: &TuiApp) {
    let area = frame.area();
    frame.render_widget(Block::default().style(Style::default().bg(BG_CANVAS)), area);

    let has_banner = app.banner.is_some() && area.height >= 20;
    let root_constraints = if has_banner {
        vec![
            Constraint::Length(1),
            Constraint::Min(10),
            Constraint::Length(1),
            Constraint::Length(1),
        ]
    } else {
        vec![
            Constraint::Length(1),
            Constraint::Min(10),
            Constraint::Length(1),
        ]
    };

    let root = Layout::default()
        .direction(Direction::Vertical)
        .constraints(root_constraints)
        .split(area);

    render_header(frame, root[0], app);
    render_body(frame, root[1], app);

    if has_banner {
        render_banner(frame, root[2], app);
        render_shortcut_bar(frame, root[3], app);
    } else {
        render_shortcut_bar(frame, root[2], app);
    }
}

fn render_header(frame: &mut Frame, area: Rect, app: &TuiApp) {
    let endpoint_label = format!(
        "{} · {}:{} ",
        app.config.mode.label(),
        app.config.target_host(),
        app.config.video_port
    );

    let left_text = if area.width >= 78 {
        format!(
            " droidau v{} │ Puente Cámara + Micrófono Android",
            env!("CARGO_PKG_VERSION")
        )
    } else {
        format!(" droidau v{}", env!("CARGO_PKG_VERSION"))
    };

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Min(16),
            Constraint::Length(endpoint_label.chars().count() as u16 + 1),
        ])
        .split(area);

    let left = Paragraph::new(Line::from(vec![
        Span::styled(" droidau ", Style::default().fg(ACCENT).bold()),
        Span::styled(
            left_text.trim_start_matches(" droidau "),
            Style::default().fg(FG_SECONDARY),
        ),
    ]))
    .style(Style::default().bg(BG_BAR));

    let right = Paragraph::new(Line::from(Span::styled(
        endpoint_label,
        Style::default().fg(FG_SECONDARY),
    )))
    .alignment(Alignment::Right)
    .style(Style::default().bg(BG_BAR));

    frame.render_widget(left, cols[0]);
    frame.render_widget(right, cols[1]);
}

fn render_body(frame: &mut Frame, area: Rect, app: &TuiApp) {
    if area.width >= 92 {
        let rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(9), Constraint::Min(6)])
            .split(area);
        let top_cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(48), Constraint::Percentage(52)])
            .split(rows[0]);

        render_config_pane(frame, top_cols[0], app);
        render_status_pane(frame, top_cols[1], app);
        render_logs_pane(frame, rows[1], app);
    } else {
        let rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(9),
                Constraint::Length(8),
                Constraint::Min(4),
            ])
            .split(area);

        render_config_pane(frame, rows[0], app);
        render_status_pane(frame, rows[1], app);
        render_logs_pane(frame, rows[2], app);
    }
}

fn pane_block(title: &str, focused: bool) -> Block<'_> {
    let border_color = if focused { ACCENT } else { BORDER_IDLE };
    let title_style = if focused {
        Style::default().fg(ACCENT).bold()
    } else {
        Style::default().fg(FG_SECONDARY)
    };
    Block::default()
        .title(Span::styled(format!(" {title} "), title_style))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border_color))
        .style(Style::default().bg(BG_SURFACE))
}

fn render_config_pane(frame: &mut Frame, area: Rect, app: &TuiApp) {
    let focused = app.section == ActiveSection::Config;
    let block = pane_block("Configuración", focused);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let max_val_width = (inner.width as usize).saturating_sub(18).max(8);

    let usb_chip = if app.config.mode == TransportMode::Usb {
        Span::styled("● USB (ADB)", Style::default().fg(ACCENT).bold())
    } else {
        Span::styled("○ USB (ADB)", Style::default().fg(FG_MUTED))
    };
    let wifi_chip = if app.config.mode == TransportMode::Wifi {
        Span::styled("● Wi-Fi", Style::default().fg(ACCENT).bold())
    } else {
        Span::styled("○ Wi-Fi", Style::default().fg(FG_MUTED))
    };

    let back_chip = if app.config.camera_facing == CameraFacing::Back {
        Span::styled("● Trasera", Style::default().fg(ACCENT).bold())
    } else {
        Span::styled("○ Trasera", Style::default().fg(FG_MUTED))
    };
    let front_chip = if app.config.camera_facing == CameraFacing::Front {
        Span::styled("● Frontal", Style::default().fg(ACCENT).bold())
    } else {
        Span::styled("○ Frontal", Style::default().fg(FG_MUTED))
    };

    let mut lines = Vec::with_capacity(7);
    for field in ConfigField::ALL {
        let is_selected = focused && app.selected_field == field;
        let marker = if is_selected { "▸ " } else { "  " };
        let marker_style = if is_selected {
            Style::default().fg(ACCENT).bold()
        } else {
            Style::default().fg(FG_MUTED)
        };
        let label = match field {
            ConfigField::Mode => "Modo          ",
            ConfigField::CameraFacing => "Lente móvil   ",
            ConfigField::Host => "Host / IP     ",
            ConfigField::VideoPort => "Puerto video  ",
            ConfigField::AudioPort => "Puerto audio  ",
            ConfigField::VideoDev => "Cámara v4l2   ",
            ConfigField::VirtualAudio => "Micrófono     ",
        };
        let label_style = if is_selected {
            Style::default().fg(FG_PRIMARY).bold()
        } else {
            Style::default().fg(FG_SECONDARY)
        };

        if field == ConfigField::Mode {
            lines.push(Line::from(vec![
                Span::styled(marker, marker_style),
                Span::styled(label, label_style),
                usb_chip.clone(),
                Span::styled("  ", Style::default()),
                wifi_chip.clone(),
            ]));
            continue;
        }
        if field == ConfigField::CameraFacing {
            lines.push(Line::from(vec![
                Span::styled(marker, marker_style),
                Span::styled(label, label_style),
                back_chip.clone(),
                Span::styled("  ", Style::default()),
                front_chip.clone(),
            ]));
            continue;
        }

        let is_editing = is_selected && app.edit_buffer.is_some();
        let raw_val = if let Some(buf) = &app.edit_buffer
            && is_selected
        {
            format!("{buf}█")
        } else {
            match field {
                ConfigField::Host => {
                    if app.config.mode == TransportMode::Usb {
                        format!("{} (túnel USB 127.0.0.1)", app.config.host)
                    } else {
                        app.config.host.clone()
                    }
                }
                ConfigField::VideoPort => app.config.video_port.to_string(),
                ConfigField::AudioPort => app.config.audio_port.to_string(),
                ConfigField::VideoDev => app.config.video_dev.to_string_lossy().into_owned(),
                ConfigField::VirtualAudio => {
                    if !app.config.audio_enabled {
                        "○ Silenciado (solo cámara)".to_string()
                    } else if app.config.virtual_audio {
                        format!("● {}_mic (sin eco)", app.config.audio_sink_name)
                    } else {
                        "● default".to_string()
                    }
                }
                ConfigField::Mode | ConfigField::CameraFacing => String::new(),
            }
        };

        let val_style = if is_editing {
            Style::default().fg(STATUS_WARN).bold()
        } else if field == ConfigField::Host && app.config.mode == TransportMode::Usb {
            Style::default().fg(FG_MUTED)
        } else if is_selected {
            Style::default().fg(ACCENT).bold()
        } else {
            Style::default().fg(FG_PRIMARY)
        };

        lines.push(Line::from(vec![
            Span::styled(marker, marker_style),
            Span::styled(label, label_style),
            Span::styled(truncate_str(&raw_val, max_val_width), val_style),
        ]));
    }

    frame.render_widget(Paragraph::new(lines), inner);
}

fn render_status_pane(frame: &mut Frame, area: Rect, app: &TuiApp) {
    let focused = app.section == ActiveSection::Status;
    let block = pane_block("Estado en vivo", focused);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let max_val_width = (inner.width as usize).saturating_sub(17).max(10);

    let (daemon_str, daemon_color, pid_str, uptime_str, ffm_v_str, ffm_v_col, ffm_a_str, ffm_a_col) =
        match &app.daemon_status {
            DaemonStatus::Running {
                pid,
                state,
                video_alive,
                audio_alive,
                uptime_secs,
            } => {
                let (v_txt, v_col) = match (state.video_ffmpeg_pid, *video_alive) {
                    (Some(vp), true) => (format!("● Activo (PID {vp})"), STATUS_OK),
                    _ => ("○ Reconectando".to_string(), STATUS_WARN),
                };
                let (a_txt, a_col) = match (state.audio_port, state.audio_ffmpeg_pid, *audio_alive)
                {
                    (None, _, _) => ("○ Desactivado".to_string(), FG_MUTED),
                    (Some(_), Some(ap), true) => (format!("● Activo (PID {ap})"), STATUS_OK),
                    (Some(_), _, _) => ("○ Reconectando".to_string(), STATUS_WARN),
                };
                (
                    "● Corriendo",
                    STATUS_OK,
                    pid.to_string(),
                    format_uptime(*uptime_secs),
                    v_txt,
                    v_col,
                    a_txt,
                    a_col,
                )
            }
            DaemonStatus::OrphanPid { stale_pid, .. } => (
                "× Detenido (huérfano)",
                STATUS_ERR,
                format!("{stale_pid} (muerto)"),
                "00:00:00".to_string(),
                "○ Inactivo".to_string(),
                FG_MUTED,
                "○ Inactivo".to_string(),
                FG_MUTED,
            ),
            DaemonStatus::Stopped => (
                "○ Detenido",
                FG_MUTED,
                "—".to_string(),
                "00:00:00".to_string(),
                "○ Inactivo".to_string(),
                FG_MUTED,
                "○ Inactivo".to_string(),
                FG_MUTED,
            ),
        };

    let (adb_glyph, adb_color) = if app.adb_state.is_authorized() {
        ("●", STATUS_OK)
    } else if matches!(app.adb_state, AdbState::NoDevices) {
        ("○", FG_MUTED)
    } else {
        ("×", STATUS_WARN)
    };
    let adb_text = format!("{adb_glyph} {}", app.adb_state.summary());

    let active_vdev = match &app.daemon_status {
        DaemonStatus::Running { state, .. } => &state.video_dev,
        _ => &app.config.video_dev,
    };
    let (v4l2_glyph, v4l2_color) = if app.v4l2_status.is_ready() {
        ("●", STATUS_OK)
    } else {
        ("×", STATUS_ERR)
    };
    let v4l2_text = format!("{v4l2_glyph} {}", app.v4l2_status.label(active_vdev));

    let rows: [(&str, String, Color, bool); 6] = [
        ("  Daemon       ", daemon_str.to_string(), daemon_color, true),
        (
            "  PID / Activo ",
            format!("{pid_str} · {uptime_str}"),
            FG_PRIMARY,
            false,
        ),
        ("  ADB          ", adb_text, adb_color, false),
        ("  v4l2loopback ", v4l2_text, v4l2_color, false),
        ("  ffmpeg video ", ffm_v_str, ffm_v_col, false),
        ("  ffmpeg audio ", ffm_a_str, ffm_a_col, false),
    ];

    let lines: Vec<Line> = rows
        .into_iter()
        .map(|(label, val, col, is_bold)| {
            let mut val_style = Style::default().fg(col);
            if is_bold {
                val_style = val_style.bold();
            }
            Line::from(vec![
                Span::styled(label, Style::default().fg(FG_SECONDARY)),
                Span::styled(truncate_str(&val, max_val_width), val_style),
            ])
        })
        .collect();

    frame.render_widget(Paragraph::new(lines), inner);
}

fn render_logs_pane(frame: &mut Frame, area: Rect, app: &TuiApp) {
    let focused = app.section == ActiveSection::Logs;
    let title = if area.width >= 68 {
        format!("Logs en vivo ({})", app.paths.log_file.display())
    } else {
        "Logs en vivo".to_string()
    };
    let block = pane_block(&title, focused);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let visible_rows = inner.height as usize;
    if visible_rows == 0 {
        return;
    }

    if app.logs.is_empty() {
        let empty = Paragraph::new(Line::from(Span::styled(
            "  Sin entradas en droidau.log todavía — presiona 's' para iniciar el stream.",
            Style::default().fg(FG_MUTED),
        )));
        frame.render_widget(empty, inner);
        return;
    }

    let max_offset = app.logs.len().saturating_sub(visible_rows);
    let offset = app.log_scroll.min(max_offset);
    let end = app.logs.len().saturating_sub(offset);
    let start = end.saturating_sub(visible_rows);
    let max_line_width = (inner.width as usize).saturating_sub(2);

    let lines: Vec<Line> = app.logs[start..end]
        .iter()
        .map(|line| {
            let color = if line.contains("[WARN]") {
                STATUS_WARN
            } else if line.contains("[ERROR]") || line.contains("Error") || line.contains("Fallo") {
                STATUS_ERR
            } else {
                FG_PRIMARY
            };
            Line::from(Span::styled(
                format!(" {}", truncate_str(line, max_line_width)),
                Style::default().fg(color),
            ))
        })
        .collect();

    frame.render_widget(Paragraph::new(lines), inner);
}

fn render_banner(frame: &mut Frame, area: Rect, app: &TuiApp) {
    let Some((ok, msg)) = &app.banner else {
        return;
    };
    let (glyph, color) = if *ok {
        ("●", STATUS_OK)
    } else {
        ("×", STATUS_ERR)
    };
    let max_w = (area.width as usize).saturating_sub(4);
    let line = Line::from(vec![
        Span::styled(format!(" {glyph} "), Style::default().fg(color).bold()),
        Span::styled(truncate_str(msg, max_w), Style::default().fg(color)),
    ]);
    frame.render_widget(Paragraph::new(line).style(Style::default().bg(BG_CANVAS)), area);
}

fn render_shortcut_bar(frame: &mut Frame, area: Rect, app: &TuiApp) {
    let items: &[(&str, &str)] = if app.edit_buffer.is_some() {
        &[
            ("Enter", "Guardar"),
            ("Esc", "Cancelar"),
            ("Backspace", "Borrar"),
        ]
    } else if area.width >= 110 {
        &[
            ("Tab", "Sección"),
            ("j/k·Enter", "Editar"),
            ("s", "Iniciar/Detener"),
            ("d", "Daemon 2º plano"),
            ("m", "USB/Wi-Fi"),
            ("c", "Lente"),
            ("r", "Refrescar"),
            ("q", "Salir"),
        ]
    } else {
        &[
            ("Tab", "Sec"),
            ("Enter", "Edit"),
            ("s", "Run"),
            ("d", "Bg"),
            ("m", "Modo"),
            ("c", "Cam"),
            ("r", "Ref"),
            ("q", "Salir"),
        ]
    };

    let mut spans = vec![Span::raw(" ")];
    for (idx, (key, desc)) in items.iter().enumerate() {
        if idx > 0 {
            spans.push(Span::styled(" │ ", Style::default().fg(BORDER_IDLE)));
        }
        spans.push(Span::styled(*key, Style::default().fg(ACCENT).bold()));
        spans.push(Span::styled(
            format!(" {desc}"),
            Style::default().fg(FG_SECONDARY),
        ));
    }

    let bar = Paragraph::new(Line::from(spans)).style(Style::default().bg(BG_BAR));
    frame.render_widget(bar, area);
}

pub fn run_tui(paths: RuntimePaths, tools: ToolPaths) -> Result<()> {
    let cfg = load_or_default_config();
    let mut app = TuiApp::new(paths, tools, cfg);
    app.refresh_snapshot();

    let mut guard = TerminalGuard::enter()?;
    let tick_rate = Duration::from_millis(500);
    let mut last_tick = Instant::now();

    while !app.should_quit {
        guard.terminal.draw(|frame| render_ui(frame, &app))?;

        let timeout = tick_rate.saturating_sub(last_tick.elapsed());
        if event::poll(timeout).context("Fallo al leer eventos de teclado en la TUI")?
            && let Event::Key(key) = event::read().context("Fallo al decodificar tecla en la TUI")?
        {
            app.handle_key(key);
        }

        if last_tick.elapsed() >= tick_rate {
            app.refresh_snapshot();
            last_tick = Instant::now();
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::DaemonState;
    use ratatui::backend::TestBackend;

    fn buffer_text(terminal: &Terminal<TestBackend>) -> String {
        let buf = terminal.backend().buffer();
        let mut out = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    fn sample_running_app() -> TuiApp {
        let paths = RuntimePaths::from_dir(PathBuf::from("/run/user/1000/droidau"));
        let tools = ToolPaths::discover_in(None);
        let mut app = TuiApp::new(paths, tools, StreamConfig::default());
        app.adb_state = AdbState::Authorized {
            serials: vec!["27dc5f56".to_string()],
        };
        app.v4l2_status = V4l2Status::ReadyCharDevice;
        app.daemon_status = DaemonStatus::Running {
            pid: 4242,
            state: Box::new(DaemonState {
                pid: 4242,
                started_at_epoch: 1000,
                mode: TransportMode::Usb,
                target_host: "127.0.0.1".to_string(),
                video_port: 4747,
                audio_port: Some(4748),
                video_dev: PathBuf::from("/dev/video10"),
                camera_facing: CameraFacing::Back,
                camera_size: "1280x720".to_string(),
                video_ffmpeg_pid: Some(4243),
                audio_ffmpeg_pid: Some(4244),
                adb_serial: Some("27dc5f56".to_string()),
                audio_sink_name: Some("droidau_audio".to_string()),
                audio_mic_source: Some("droidau_audio_mic".to_string()),
                previous_default_source: None,
                loaded_pactl_modules: vec![12, 13],
            }),
            video_alive: true,
            audio_alive: true,
            uptime_secs: 125,
        };
        app.logs = vec![
            "[2026-12-22 12:59:00Z] [INFO] Supervisor droidau activo (PID 4242)".to_string(),
            "[2026-12-22 12:59:01Z] [INFO] Agente scrcpy-server v5.1 desplegado en 27dc5f56".to_string(),
        ];
        app
    }

    #[test]
    fn tui_renders_rounded_borders_status_fields_logs_and_shortcuts_at_wide_and_narrow() -> Result<()> {
        let app = sample_running_app();

        for (w, h) in [(140, 36), (80, 24)] {
            let backend = TestBackend::new(w, h);
            let mut terminal = Terminal::new(backend)?;
            terminal.draw(|f| render_ui(f, &app))?;
            let text = buffer_text(&terminal);
            assert!(text.contains("╭"), "missing rounded top-left border at {w}x{h}");
            assert!(text.contains("╯"), "missing rounded bottom-right border at {w}x{h}");
            assert!(text.contains("Corriendo"), "missing Corriendo state at {w}x{h}");
            assert!(text.contains("4242"), "missing daemon PID at {w}x{h}");
            assert!(text.contains("/dev/video10"), "missing v4l2 path at {w}x{h}");
            assert!(text.contains("00:02:05"), "missing formatted uptime at {w}x{h}");
            assert!(text.contains("Supervisor droidau activo"), "missing log line at {w}x{h}");
            assert!(text.contains("Tab"), "missing shortcut bar at {w}x{h}");
            assert!(text.contains("Salir"), "missing quit shortcut at {w}x{h}");
        }
        Ok(())
    }

    #[test]
    fn tui_keybindings_tab_mode_camera_edit_and_background_detach_work() {
        let paths = RuntimePaths::from_dir(PathBuf::from("/tmp/droidau-tui-unit"));
        let tools = ToolPaths::discover_in(None);
        let mut app = TuiApp::new(paths, tools, StreamConfig::default());

        assert_eq!(app.section, ActiveSection::Config);
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert_eq!(app.section, ActiveSection::Status);
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert_eq!(app.section, ActiveSection::Logs);
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert_eq!(app.section, ActiveSection::Config);

        // 'm' toggles USB <-> Wi-Fi, 'c' toggles Back <-> Front camera
        assert_eq!(app.config.mode, TransportMode::Usb);
        app.handle_key(KeyEvent::new(KeyCode::Char('m'), KeyModifiers::NONE));
        assert_eq!(app.config.mode, TransportMode::Wifi);

        assert_eq!(app.config.camera_facing, CameraFacing::Back);
        app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE));
        assert_eq!(app.config.camera_facing, CameraFacing::Front);

        // Move down twice (Mode -> CameraFacing -> Host) and edit IP inline
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(app.selected_field, ConfigField::CameraFacing);
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(app.selected_field, ConfigField::Host);
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.edit_buffer.is_some());

        app.edit_buffer = Some(String::new());
        for ch in "192.168.1.191".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.edit_buffer.is_none());
        assert_eq!(app.config.host, "192.168.1.191");

        // Invalid IP is rejected with actionable error banner and preserves valid host
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        app.edit_buffer = Some("999.999.1.1".to_string());
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.config.host, "192.168.1.191");
        assert!(app.banner.as_ref().is_some_and(|(ok, _)| !*ok));

        // Simulate running attached session -> 'd' detaches without stopping and exits TUI
        app.session_attached = true;
        app.daemon_status = DaemonStatus::Running {
            pid: 7777,
            state: Box::new(DaemonState {
                pid: 7777,
                started_at_epoch: 1,
                mode: TransportMode::Wifi,
                target_host: "192.168.1.191".to_string(),
                video_port: 4747,
                audio_port: Some(4748),
                video_dev: PathBuf::from("/dev/video10"),
                camera_facing: CameraFacing::Front,
                camera_size: "1280x720".to_string(),
                video_ffmpeg_pid: Some(7778),
                audio_ffmpeg_pid: None,
                adb_serial: Some("192.168.1.191:5555".to_string()),
                audio_sink_name: None,
                audio_mic_source: None,
                previous_default_source: None,
                loaded_pactl_modules: vec![],
            }),
            video_alive: true,
            audio_alive: false,
            uptime_secs: 10,
        };
        app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
        assert!(
            !app.session_attached,
            "d must detach TUI ownership so stream keeps running"
        );
        assert!(app.should_quit, "d must exit TUI cleanly after detaching");
    }
}
