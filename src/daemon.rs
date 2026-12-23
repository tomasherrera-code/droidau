use std::env;
use std::fs::{self, OpenOptions};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use nix::sys::signal::{SaFlags, SigAction, SigHandler, SigSet, Signal, kill, sigaction};
use nix::unistd::Pid;
use serde::{Deserialize, Serialize};

use crate::backend::{
    ToolPaths, allow_regular_file_video_dev, append_log_line, build_audio_ffmpeg_args,
    build_video_ffmpeg_args, cleanup_adb_forwards_for_serial, cleanup_remote_android_agents,
    detect_scrcpy_server_version, ensure_remote_server_jar, ensure_wifi_adb_serial,
    generate_scid_pair, is_serial_responsive, poke_local_tcp_port, probe_adb_state,
    probe_v4l2_device, push_scrcpy_server, read_log_tail, setup_adb_abstract_forwards,
    setup_adb_forwards, setup_virtual_audio, spawn_android_camera_server, spawn_android_mic_server,
    spawn_logged_ffmpeg, teardown_virtual_audio, validate_v4l2_ready,
    wait_for_android_abstract_socket,
};
use crate::config::{CameraFacing, RuntimePaths, StreamConfig, TransportMode};

static SHUTDOWN_REQUESTED: AtomicBool = AtomicBool::new(false);

extern "C" fn handle_shutdown_signal(_sig: i32) {
    SHUTDOWN_REQUESTED.store(true, Ordering::SeqCst);
}

pub fn install_signal_handlers() -> Result<()> {
    SHUTDOWN_REQUESTED.store(false, Ordering::SeqCst);
    let action = SigAction::new(
        SigHandler::Handler(handle_shutdown_signal),
        SaFlags::SA_RESTART,
        SigSet::empty(),
    );
    // SAFETY: `handle_shutdown_signal` only performs an async-signal-safe atomic store.
    unsafe {
        sigaction(Signal::SIGTERM, &action).context("No se pudo registrar manejador SIGTERM")?;
        sigaction(Signal::SIGINT, &action).context("No se pudo registrar manejador SIGINT")?;
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonState {
    pub pid: u32,
    pub started_at_epoch: u64,
    pub mode: TransportMode,
    pub target_host: String,
    pub video_port: u16,
    pub audio_port: Option<u16>,
    pub video_dev: PathBuf,
    #[serde(default)]
    pub camera_facing: CameraFacing,
    #[serde(default)]
    pub camera_size: String,
    pub video_ffmpeg_pid: Option<u32>,
    pub audio_ffmpeg_pid: Option<u32>,
    pub adb_serial: Option<String>,
    pub audio_sink_name: Option<String>,
    #[serde(default)]
    pub audio_mic_source: Option<String>,
    #[serde(default)]
    pub previous_default_source: Option<String>,
    pub loaded_pactl_modules: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DaemonStatus {
    Running {
        pid: u32,
        state: Box<DaemonState>,
        video_alive: bool,
        audio_alive: bool,
        uptime_secs: u64,
    },
    OrphanPid {
        stale_pid: u32,
        orphan_children: Vec<u32>,
    },
    Stopped,
}

pub fn is_pid_alive_in_proc(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let stat_path = format!("/proc/{pid}/stat");
    let Ok(stat) = fs::read_to_string(stat_path) else {
        return false;
    };
    let Some(close_paren) = stat.rfind(')') else {
        return false;
    };
    let rest = stat[close_paren + 1..].trim_start();
    let Some(state_char) = rest.chars().next() else {
        return false;
    };
    !matches!(state_char, 'Z' | 'X' | 'x')
}

pub fn format_uptime(secs: u64) -> String {
    let hours = secs / 3_600;
    let mins = (secs % 3_600) / 60;
    let rem_secs = secs % 60;
    format!("{hours:02}:{mins:02}:{rem_secs:02}")
}

fn current_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn load_state_file(state_file: &Path) -> Option<DaemonState> {
    let raw = fs::read_to_string(state_file).ok()?;
    toml::from_str(&raw).ok()
}

fn write_state_file(state_file: &Path, state: &DaemonState) -> Result<()> {
    let raw = toml::to_string_pretty(state).context("Error al serializar estado del daemon")?;
    let tmp = state_file.with_extension("toml.tmp");
    fs::write(&tmp, raw)
        .with_context(|| format!("No se pudo escribir estado temporal '{}'", tmp.display()))?;
    fs::rename(&tmp, state_file)
        .with_context(|| format!("No se pudo actualizar estado '{}'", state_file.display()))?;
    Ok(())
}

pub fn inspect_daemon_status(paths: &RuntimePaths) -> DaemonStatus {
    if !paths.pid_file.exists() {
        return DaemonStatus::Stopped;
    }

    let raw_pid = match fs::read_to_string(&paths.pid_file) {
        Ok(s) => s,
        Err(_) => return DaemonStatus::Stopped,
    };

    let stale_or_pid = raw_pid.trim().parse::<u32>().unwrap_or(0);
    let saved_state = load_state_file(&paths.state_file);

    if stale_or_pid > 0 && is_pid_alive_in_proc(stale_or_pid) {
        let now = current_epoch_secs();
        let state = saved_state.unwrap_or_else(|| DaemonState {
            pid: stale_or_pid,
            started_at_epoch: now,
            mode: TransportMode::Usb,
            target_host: "127.0.0.1".to_string(),
            video_port: 4747,
            audio_port: Some(4748),
            video_dev: PathBuf::from("/dev/video10"),
            camera_facing: CameraFacing::Back,
            camera_size: "1280x720".to_string(),
            video_ffmpeg_pid: None,
            audio_ffmpeg_pid: None,
            adb_serial: None,
            audio_sink_name: None,
            audio_mic_source: None,
            previous_default_source: None,
            loaded_pactl_modules: Vec::new(),
        });
        let video_alive = state.video_ffmpeg_pid.is_some_and(is_pid_alive_in_proc);
        let audio_alive = state.audio_ffmpeg_pid.is_some_and(is_pid_alive_in_proc);
        let uptime_secs = now.saturating_sub(state.started_at_epoch);

        DaemonStatus::Running {
            pid: stale_or_pid,
            state: Box::new(state),
            video_alive,
            audio_alive,
            uptime_secs,
        }
    } else {
        let mut orphan_children = Vec::new();
        if let Some(st) = saved_state {
            if let Some(vpid) = st.video_ffmpeg_pid
                && is_pid_alive_in_proc(vpid)
            {
                orphan_children.push(vpid);
            }
            if let Some(apid) = st.audio_ffmpeg_pid
                && is_pid_alive_in_proc(apid)
            {
                orphan_children.push(apid);
            }
        }
        DaemonStatus::OrphanPid {
            stale_pid: stale_or_pid,
            orphan_children,
        }
    }
}

pub fn preflight_validate(
    cfg: &StreamConfig,
    tools: &ToolPaths,
    allow_file_video_dev: bool,
    log_file: Option<&Path>,
) -> Result<Option<String>> {
    cfg.validate_format_with_file_override(allow_file_video_dev)?;
    let _ffmpeg = tools.require_ffmpeg()?;
    validate_v4l2_ready(&cfg.video_dev, allow_file_video_dev)?;

    if cfg.audio_enabled && cfg.virtual_audio {
        let _pactl = tools.require_pactl()?;
    }

    if !cfg.external_tcp {
        let _server = tools.require_scrcpy_server()?;
    }

    let serial = match (cfg.mode, cfg.external_tcp) {
        (TransportMode::Usb, _) => {
            let _adb = tools.require_adb()?;
            let adb_state = probe_adb_state(tools);
            Some(adb_state.usb_serial()?.to_string())
        }
        (TransportMode::Wifi, false) => {
            let adb_bin = tools.require_adb()?;
            Some(ensure_wifi_adb_serial(adb_bin, &cfg.host, log_file)?)
        }
        (TransportMode::Wifi, true) => None,
    };

    Ok(serial)
}

fn worker_cli_args(subcmd: &str, cfg: &StreamConfig) -> Vec<String> {
    let mut args = vec![
        subcmd.to_string(),
        "--mode".to_string(),
        cfg.mode.to_string(),
        "--host".to_string(),
        cfg.host.clone(),
        "--video-port".to_string(),
        cfg.video_port.to_string(),
        "--audio-port".to_string(),
        cfg.audio_port.to_string(),
        "--video-dev".to_string(),
        cfg.video_dev.to_string_lossy().into_owned(),
        "--camera-facing".to_string(),
        cfg.camera_facing.to_string(),
        "--camera-size".to_string(),
        cfg.camera_size.clone(),
        "--camera-fps".to_string(),
        cfg.camera_fps.to_string(),
        "--video-format".to_string(),
        cfg.video_format.clone(),
        "--audio-format".to_string(),
        cfg.audio_format.clone(),
    ];
    if !cfg.audio_enabled {
        args.push("--no-audio".to_string());
    }
    if !cfg.virtual_audio {
        args.push("--no-virtual-audio".to_string());
    }
    if cfg.external_tcp {
        args.push("--external-tcp".to_string());
    }
    args
}

pub fn spawn_daemon_background(
    cfg: &StreamConfig,
    paths: &RuntimePaths,
    tools: &ToolPaths,
) -> Result<u32> {
    match inspect_daemon_status(paths) {
        DaemonStatus::Running { pid, .. } => {
            bail!(
                "droidau ya está corriendo en segundo plano (PID {pid}). Ejecuta 'droidau stop' antes de iniciar otra instancia."
            );
        }
        DaemonStatus::OrphanPid { .. } => {
            let _ = stop_daemon(paths, tools);
        }
        DaemonStatus::Stopped => {}
    }

    paths.ensure_dir()?;
    preflight_validate(
        cfg,
        tools,
        allow_regular_file_video_dev(),
        Some(&paths.log_file),
    )?;

    let exe = env::current_exe().context("No se pudo resolver la ruta del ejecutable actual")?;
    let launch_args = worker_cli_args("daemon-launch", cfg);

    let status = Command::new(&exe)
        .args(&launch_args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .with_context(|| format!("No se pudo lanzar el proceso daemon '{}'", exe.display()))?;

    if !status.success() {
        bail!("El lanzador del daemon falló con estado {status}");
    }

    // Allow up to 18s for scrcpy-server push + dual ART JVM startup + socket readiness on Android
    for _ in 0..360 {
        if let DaemonStatus::Running { pid, .. } = inspect_daemon_status(paths) {
            return Ok(pid);
        }
        thread::sleep(Duration::from_millis(50));
    }

    let tail = read_log_tail(&paths.log_file, 10).join("\n  ");
    bail!(
        "El daemon no llegó a estado activo. Últimas líneas del log ({}):\n  {}",
        paths.log_file.display(),
        if tail.is_empty() {
            "sin detalles adicionales"
        } else {
            &tail
        }
    )
}

pub fn run_daemon_launcher(cfg: &StreamConfig, paths: &RuntimePaths) -> Result<()> {
    paths.ensure_dir()?;
    let exe = env::current_exe().context("No se pudo resolver el binario droidau")?;
    let worker_args = worker_cli_args("daemon-worker", cfg);

    let log_out = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&paths.log_file)
        .with_context(|| format!("No se pudo abrir log '{}'", paths.log_file.display()))?;
    let log_err = log_out
        .try_clone()
        .context("No se pudo duplicar descriptor de log")?;

    let mut cmd = Command::new(&exe);
    cmd.args(&worker_args)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log_out))
        .stderr(Stdio::from(log_err));

    // SAFETY: `nix::unistd::setsid()` is async-signal-safe in `pre_exec` before `exec`.
    unsafe {
        cmd.pre_exec(|| {
            nix::unistd::setsid()
                .map(|_| ())
                .map_err(|err| std::io::Error::from_raw_os_error(err as i32))
        });
    }

    let _child = cmd
        .spawn()
        .context("No se pudo iniciar el trabajador daemon en nueva sesión")?;
    Ok(())
}

fn terminate_child(child: &mut Child, log_file: &Path, label: &str) {
    if let Ok(Some(_)) = child.try_wait() {
        return;
    }
    let pid = child.id();
    let _ = kill(Pid::from_raw(pid as i32), Signal::SIGTERM);
    for _ in 0..30 {
        if let Ok(Some(_)) = child.try_wait() {
            append_log_line(
                log_file,
                "INFO",
                &format!("Subproceso {label} (PID {pid}) terminado"),
            );
            return;
        }
        thread::sleep(Duration::from_millis(50));
    }
    let _ = kill(Pid::from_raw(pid as i32), Signal::SIGKILL);
    let _ = child.wait();
    append_log_line(
        log_file,
        "WARN",
        &format!("Subproceso {label} (PID {pid}) forzado con SIGKILL"),
    );
}

struct SupervisorGuard {
    paths: RuntimePaths,
    tools: ToolPaths,
    cfg: StreamConfig,
    owner_pid: u32,
    adb_serial: Option<String>,
    adb_forwarded: bool,
    loaded_pactl_modules: Vec<u32>,
    previous_default_source: Option<String>,
    video_server_child: Option<Child>,
    audio_server_child: Option<Child>,
    video_child: Option<Child>,
    audio_child: Option<Child>,
}

impl SupervisorGuard {
    fn teardown_android_agents(&mut self) {
        if self.adb_forwarded {
            poke_local_tcp_port(self.cfg.video_port);
            if self.cfg.audio_enabled {
                poke_local_tcp_port(self.cfg.audio_port);
            }
        }
        if let Some(mut vsrv) = self.video_server_child.take() {
            terminate_child(&mut vsrv, &self.paths.log_file, "android-camera-agent");
        }
        if let Some(mut asrv) = self.audio_server_child.take() {
            terminate_child(&mut asrv, &self.paths.log_file, "android-mic-agent");
        }
        if !self.cfg.external_tcp
            && let (Some(adb_bin), Some(serial)) =
                (self.tools.adb.as_deref(), self.adb_serial.as_deref())
        {
            cleanup_remote_android_agents(adb_bin, serial);
        }
    }
}

impl Drop for SupervisorGuard {
    fn drop(&mut self) {
        if let Some(mut vchild) = self.video_child.take() {
            terminate_child(&mut vchild, &self.paths.log_file, "ffmpeg-video");
        }
        if let Some(mut achild) = self.audio_child.take() {
            terminate_child(&mut achild, &self.paths.log_file, "ffmpeg-audio");
        }
        self.teardown_android_agents();

        if self.adb_forwarded
            && let Some(adb_bin) = self.tools.adb.as_deref()
        {
            let audio_port = self.cfg.audio_enabled.then_some(self.cfg.audio_port);
            cleanup_adb_forwards_for_serial(
                adb_bin,
                self.adb_serial.as_deref(),
                self.cfg.video_port,
                audio_port,
            );
            append_log_line(&self.paths.log_file, "INFO", "Reglas adb forward eliminadas");
        }
        if !self.loaded_pactl_modules.is_empty()
            && let Some(pactl_bin) = self.tools.pactl.as_deref()
        {
            teardown_virtual_audio(
                pactl_bin,
                &self.loaded_pactl_modules,
                self.previous_default_source.as_deref(),
            );
            append_log_line(&self.paths.log_file, "INFO", "Micrófono y bus de audio virtual liberados");
        }

        let owns_pid_file = fs::read_to_string(&self.paths.pid_file)
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .is_some_and(|recorded| recorded == self.owner_pid);

        if owns_pid_file {
            let _ = fs::remove_file(&self.paths.pid_file);
            let _ = fs::remove_file(&self.paths.state_file);
        }
        append_log_line(
            &self.paths.log_file,
            "INFO",
            &format!(
                "Supervisor droidau (PID {}) finalizado limpiamente",
                self.owner_pid
            ),
        );
    }
}

fn cleanup_failed_iteration(guard: &mut SupervisorGuard) {
    if let Some(mut vchild) = guard.video_child.take() {
        terminate_child(&mut vchild, &guard.paths.log_file, "ffmpeg-video");
    }
    if let Some(mut achild) = guard.audio_child.take() {
        terminate_child(&mut achild, &guard.paths.log_file, "ffmpeg-audio");
    }
    if !guard.cfg.external_tcp {
        guard.teardown_android_agents();
        if let Some(adb_bin) = guard.tools.adb.as_deref() {
            cleanup_adb_forwards_for_serial(
                adb_bin,
                guard.adb_serial.as_deref(),
                guard.cfg.video_port,
                guard.cfg.audio_enabled.then_some(guard.cfg.audio_port),
            );
        }
        guard.adb_forwarded = false;
    }
}

fn launch_pipeline_iteration(
    guard: &mut SupervisorGuard,
    server_version: Option<&str>,
    v_args: &[String],
    a_args: &[String],
    socket_timeout: Duration,
) -> Result<()> {
    let result = (|| -> Result<()> {
        let ffmpeg_bin = guard.tools.require_ffmpeg()?.to_path_buf();

        if !guard.cfg.external_tcp {
            let adb_bin = guard.tools.require_adb()?.to_path_buf();
            let server_jar = guard.tools.require_scrcpy_server()?.to_path_buf();
            let mut serial = match guard.adb_serial.clone() {
                Some(s) => s,
                None if guard.cfg.mode == TransportMode::Wifi => {
                    ensure_wifi_adb_serial(&adb_bin, &guard.cfg.host, Some(&guard.paths.log_file))?
                }
                None => probe_adb_state(&guard.tools).usb_serial()?.to_string(),
            };

            if !is_serial_responsive(&adb_bin, &serial) {
                serial = match guard.cfg.mode {
                    TransportMode::Wifi => ensure_wifi_adb_serial(
                        &adb_bin,
                        &guard.cfg.host,
                        Some(&guard.paths.log_file),
                    )?,
                    TransportMode::Usb => probe_adb_state(&guard.tools).usb_serial()?.to_string(),
                };
            }
            guard.adb_serial = Some(serial.clone());
            ensure_remote_server_jar(&adb_bin, &serial, &server_jar)?;
            cleanup_remote_android_agents(&adb_bin, &serial);

            let ver = server_version.unwrap_or("5.1");
            let (v_scid, a_scid) = generate_scid_pair();
            let audio_pair = guard
                .cfg
                .audio_enabled
                .then_some((guard.cfg.audio_port, a_scid.as_str()));

            setup_adb_abstract_forwards(
                &adb_bin,
                &serial,
                guard.cfg.video_port,
                &v_scid,
                audio_pair,
            )?;
            guard.adb_forwarded = true;

            guard.video_server_child = Some(spawn_android_camera_server(
                &adb_bin,
                &serial,
                ver,
                &v_scid,
                &guard.cfg,
                &guard.paths.log_file,
            )?);
            if guard.cfg.audio_enabled {
                guard.audio_server_child = Some(spawn_android_mic_server(
                    &adb_bin,
                    &serial,
                    ver,
                    &a_scid,
                    &guard.paths.log_file,
                )?);
            }

            wait_for_android_abstract_socket(&adb_bin, &serial, &v_scid, socket_timeout)?;
            if guard.cfg.audio_enabled {
                wait_for_android_abstract_socket(&adb_bin, &serial, &a_scid, socket_timeout)?;
            }
        } else if guard.cfg.mode == TransportMode::Usb && !guard.adb_forwarded {
            let adb_bin = guard.tools.require_adb()?;
            let serial = guard
                .adb_serial
                .as_deref()
                .context("No se obtuvo número de serie ADB")?;
            let audio_port = guard.cfg.audio_enabled.then_some(guard.cfg.audio_port);
            setup_adb_forwards(adb_bin, serial, guard.cfg.video_port, audio_port)?;
            guard.adb_forwarded = true;
        }

        guard.video_child = Some(spawn_logged_ffmpeg(&ffmpeg_bin, v_args, &guard.paths.log_file)?);
        if guard.cfg.audio_enabled {
            guard.audio_child =
                Some(spawn_logged_ffmpeg(&ffmpeg_bin, a_args, &guard.paths.log_file)?);
        }
        Ok(())
    })();

    if result.is_err() {
        cleanup_failed_iteration(guard);
    }
    result
}

pub fn run_supervisor_foreground(
    cfg: &StreamConfig,
    paths: &RuntimePaths,
    tools: &ToolPaths,
) -> Result<()> {
    install_signal_handlers()?;
    run_supervisor_with_flag(
        cfg,
        paths,
        tools,
        allow_regular_file_video_dev(),
        &SHUTDOWN_REQUESTED,
        Duration::from_secs(15),
    )
}

fn run_supervisor_with_flag(
    cfg: &StreamConfig,
    paths: &RuntimePaths,
    tools: &ToolPaths,
    allow_file_video_dev: bool,
    shutdown: &AtomicBool,
    socket_timeout: Duration,
) -> Result<()> {
    match inspect_daemon_status(paths) {
        DaemonStatus::Running { pid, .. } if pid != std::process::id() => {
            bail!("Ya existe una instancia activa de droidau con PID {pid}");
        }
        DaemonStatus::OrphanPid { .. } => {
            let _ = stop_daemon(paths, tools);
        }
        _ => {}
    }

    paths.ensure_dir()?;
    let adb_serial = preflight_validate(cfg, tools, allow_file_video_dev, Some(&paths.log_file))?;
    let owner_pid = std::process::id();

    let mut guard = SupervisorGuard {
        paths: paths.clone(),
        tools: tools.clone(),
        cfg: cfg.clone(),
        owner_pid,
        adb_serial: adb_serial.clone(),
        adb_forwarded: false,
        loaded_pactl_modules: Vec::new(),
        previous_default_source: None,
        video_server_child: None,
        audio_server_child: None,
        video_child: None,
        audio_child: None,
    };

    let server_version = if !cfg.external_tcp {
        let adb_bin = tools.require_adb()?;
        let server_jar = tools.require_scrcpy_server()?;
        let serial = adb_serial
            .as_deref()
            .context("No se obtuvo dispositivo ADB activo")?;
        push_scrcpy_server(adb_bin, serial, server_jar)?;
        let ver = detect_scrcpy_server_version(tools, adb_bin, serial);
        append_log_line(
            &paths.log_file,
            "INFO",
            &format!(
                "Agente scrcpy-server v{ver} desplegado en {serial} (cámara {}, {}@{}fps)",
                cfg.camera_facing.label(),
                cfg.camera_size,
                cfg.camera_fps
            ),
        );
        Some(ver)
    } else {
        None
    };

    let mut active_sink = None;
    let mut active_mic_source = None;
    if cfg.audio_enabled {
        if cfg.virtual_audio {
            let pactl_bin = tools.require_pactl()?;
            let setup =
                setup_virtual_audio(pactl_bin, tools.pw_link.as_deref(), &cfg.audio_sink_name)?;
            guard.loaded_pactl_modules = setup.loaded_modules;
            guard.previous_default_source = setup.previous_default_source;
            active_sink = Some(setup.sink_name);
            active_mic_source = Some(setup.mic_source_name);
        } else {
            active_sink = Some("default".to_string());
        }
    }

    let v_args = build_video_ffmpeg_args(cfg);
    let a_args = build_audio_ffmpeg_args(cfg);

    launch_pipeline_iteration(
        &mut guard,
        server_version.as_deref(),
        &v_args,
        &a_args,
        socket_timeout,
    )?;

    let started_at_epoch = current_epoch_secs();
    fs::write(&paths.pid_file, format!("{owner_pid}\n"))
        .with_context(|| format!("No se pudo escribir PID en '{}'", paths.pid_file.display()))?;

    let mut state = DaemonState {
        pid: owner_pid,
        started_at_epoch,
        mode: cfg.mode,
        target_host: cfg.target_host().to_string(),
        video_port: cfg.video_port,
        audio_port: cfg.audio_enabled.then_some(cfg.audio_port),
        video_dev: cfg.video_dev.clone(),
        camera_facing: cfg.camera_facing,
        camera_size: cfg.camera_size.clone(),
        video_ffmpeg_pid: guard.video_child.as_ref().map(Child::id),
        audio_ffmpeg_pid: guard.audio_child.as_ref().map(Child::id),
        adb_serial: guard.adb_serial.clone(),
        audio_sink_name: active_sink,
        audio_mic_source: active_mic_source,
        previous_default_source: guard.previous_default_source.clone(),
        loaded_pactl_modules: guard.loaded_pactl_modules.clone(),
    };
    write_state_file(&paths.state_file, &state)?;
    append_log_line(
        &paths.log_file,
        "INFO",
        &format!(
            "Supervisor droidau activo (PID {owner_pid}) — modo {} ({}) -> {}",
            cfg.mode.label(),
            state.adb_serial.as_deref().unwrap_or(&state.target_host),
            cfg.video_dev.display()
        ),
    );

    let no_autoretry = env::var("DROIDAU_NO_AUTORETRY").is_ok_and(|v| v == "1");
    let backoff_steps = if socket_timeout < Duration::from_secs(1) {
        3
    } else {
        15
    };

    while !shutdown.load(Ordering::SeqCst) {
        let mut pipeline_dropped = false;

        if let Some(vchild) = guard.video_child.as_mut()
            && let Ok(Some(exit_status)) = vchild.try_wait()
        {
            append_log_line(
                &paths.log_file,
                "WARN",
                &format!("ffmpeg video finalizó ({exit_status}); preparando reconexión"),
            );
            guard.video_child = None;
            state.video_ffmpeg_pid = None;
            pipeline_dropped = true;
        }

        if let Some(achild) = guard.audio_child.as_mut()
            && let Ok(Some(exit_status)) = achild.try_wait()
        {
            append_log_line(
                &paths.log_file,
                "WARN",
                &format!("ffmpeg audio finalizó ({exit_status}); preparando reconexión"),
            );
            guard.audio_child = None;
            state.audio_ffmpeg_pid = None;
            pipeline_dropped = true;
        }

        let missing_expected_child =
            guard.video_child.is_none() || (cfg.audio_enabled && guard.audio_child.is_none());

        if pipeline_dropped || missing_expected_child {
            let _ = write_state_file(&paths.state_file, &state);
            if no_autoretry {
                break;
            }
            cleanup_failed_iteration(&mut guard);

            for _ in 0..backoff_steps {
                if shutdown.load(Ordering::SeqCst) {
                    break;
                }
                thread::sleep(Duration::from_millis(100));
            }
            if shutdown.load(Ordering::SeqCst) {
                break;
            }

            if let Err(err) = launch_pipeline_iteration(
                &mut guard,
                server_version.as_deref(),
                &v_args,
                &a_args,
                socket_timeout,
            ) {
                append_log_line(
                    &paths.log_file,
                    "WARN",
                    &format!("Reintento de reconexión falló: {err}; nuevo intento en breve"),
                );
            } else {
                state.adb_serial = guard.adb_serial.clone();
                state.video_ffmpeg_pid = guard.video_child.as_ref().map(Child::id);
                state.audio_ffmpeg_pid = guard.audio_child.as_ref().map(Child::id);
                let _ = write_state_file(&paths.state_file, &state);
            }
        }

        thread::sleep(Duration::from_millis(100));
    }

    Ok(())
}

fn kill_pid_cleanly(pid: u32) {
    if !is_pid_alive_in_proc(pid) {
        return;
    }
    let _ = kill(Pid::from_raw(pid as i32), Signal::SIGTERM);
    for _ in 0..40 {
        if !is_pid_alive_in_proc(pid) {
            return;
        }
        thread::sleep(Duration::from_millis(50));
    }
    let _ = kill(Pid::from_raw(pid as i32), Signal::SIGKILL);
}

fn fallback_cleanup_from_saved_state(paths: &RuntimePaths, tools: &ToolPaths) {
    if let Some(st) = load_state_file(&paths.state_file) {
        if let Some(vpid) = st.video_ffmpeg_pid {
            kill_pid_cleanly(vpid);
        }
        if let Some(apid) = st.audio_ffmpeg_pid {
            kill_pid_cleanly(apid);
        }
        if let Some(adb_bin) = tools.adb.as_deref() {
            cleanup_adb_forwards_for_serial(
                adb_bin,
                st.adb_serial.as_deref(),
                st.video_port,
                st.audio_port,
            );
        }
        if !st.loaded_pactl_modules.is_empty()
            && let Some(pactl_bin) = tools.pactl.as_deref()
        {
            teardown_virtual_audio(
                pactl_bin,
                &st.loaded_pactl_modules,
                st.previous_default_source.as_deref(),
            );
        }
    }
    let _ = fs::remove_file(&paths.pid_file);
    let _ = fs::remove_file(&paths.state_file);
}

pub fn stop_daemon(paths: &RuntimePaths, tools: &ToolPaths) -> Result<String> {
    match inspect_daemon_status(paths) {
        DaemonStatus::Stopped => {
            Ok("droidau ya está detenido (no hay archivo PID activo).".to_string())
        }
        DaemonStatus::OrphanPid {
            stale_pid,
            orphan_children,
        } => {
            for child_pid in &orphan_children {
                kill_pid_cleanly(*child_pid);
            }
            fallback_cleanup_from_saved_state(paths, tools);
            append_log_line(
                &paths.log_file,
                "WARN",
                &format!("Archivo PID huérfano ({stale_pid}) limpiado"),
            );
            Ok(format!(
                "PID huérfano detectado ({stale_pid} ya no existe en /proc/{stale_pid}): archivo PID y recursos residuales limpiados."
            ))
        }
        DaemonStatus::Running { pid, .. } => {
            let _ = kill(Pid::from_raw(pid as i32), Signal::SIGTERM);
            for _ in 0..60 {
                if !is_pid_alive_in_proc(pid) {
                    let _ = fs::remove_file(&paths.pid_file);
                    let _ = fs::remove_file(&paths.state_file);
                    return Ok(format!("droidau detenido limpiamente (PID {pid})."));
                }
                thread::sleep(Duration::from_millis(50));
            }
            let _ = kill(Pid::from_raw(pid as i32), Signal::SIGKILL);
            fallback_cleanup_from_saved_state(paths, tools);
            Ok(format!(
                "droidau detenido tras agotar tiempo de espera (PID {pid} terminado y recursos limpiados)."
            ))
        }
    }
}

pub fn format_cli_status_report(paths: &RuntimePaths, tools: &ToolPaths) -> String {
    let daemon_status = inspect_daemon_status(paths);
    let adb_state = probe_adb_state(tools);
    let mut lines = Vec::new();

    match daemon_status {
        DaemonStatus::Running {
            pid,
            state,
            video_alive,
            audio_alive,
            uptime_secs,
        } => {
            let v4l2 = probe_v4l2_device(&state.video_dev, allow_regular_file_video_dev());
            lines.push("Estado daemon : Corriendo".to_string());
            lines.push(format!("PID           : {pid} (/proc/{pid} verificado activo)"));
            lines.push(format!("Tiempo activo : {}", format_uptime(uptime_secs)));
            lines.push(format!(
                "Modo          : {} (ADB: {})",
                state.mode.label(),
                state.adb_serial.as_deref().unwrap_or(&state.target_host)
            ));
            lines.push(format!(
                "Cámara móvil  : {} ({})",
                state.camera_facing.label(),
                if state.camera_size.is_empty() {
                    "1280x720"
                } else {
                    &state.camera_size
                }
            ));
            lines.push(format!(
                "Túneles TCP   : 127.0.0.1:{} (video){}",
                state.video_port,
                state
                    .audio_port
                    .map(|p| format!(", 127.0.0.1:{p} (audio)"))
                    .unwrap_or_else(|| ", audio desactivado".to_string())
            ));
            lines.push(format!(
                "v4l2loopback  : {}",
                v4l2.label(&state.video_dev)
            ));
            lines.push(format!(
                "ffmpeg video  : {}",
                match (state.video_ffmpeg_pid, video_alive) {
                    (Some(vp), true) => format!("Activo (PID {vp})"),
                    (Some(vp), false) => format!("Reconectando (último PID {vp})"),
                    (None, _) => "Reconectando / en espera".to_string(),
                }
            ));
            lines.push(format!(
                "ffmpeg audio  : {}",
                match (state.audio_port, state.audio_ffmpeg_pid, audio_alive) {
                    (None, _, _) => "Desactivado".to_string(),
                    (Some(_), Some(ap), true) => format!(
                        "Activo (PID {ap} -> mic: {})",
                        state
                            .audio_mic_source
                            .as_deref()
                            .or(state.audio_sink_name.as_deref())
                            .unwrap_or("default")
                    ),
                    (Some(_), _, _) => "Reconectando / en espera".to_string(),
                }
            ));
        }
        DaemonStatus::OrphanPid {
            stale_pid,
            orphan_children,
        } => {
            lines.push("Estado daemon : Detenido (PID huérfano detectado)".to_string());
            lines.push(format!(
                "PID huérfano  : {stale_pid} (/proc/{stale_pid} NO existe)"
            ));
            if !orphan_children.is_empty() {
                lines.push(format!(
                    "Hijos activos : {:?} (ejecuta 'droidau stop' para limpiarlos)",
                    orphan_children
                ));
            } else {
                lines.push(
                    "Acción        : ejecuta 'droidau stop' para limpiar el archivo PID huérfano"
                        .to_string(),
                );
            }
        }
        DaemonStatus::Stopped => {
            let default_dev = PathBuf::from("/dev/video10");
            let v4l2 = probe_v4l2_device(&default_dev, allow_regular_file_video_dev());
            lines.push("Estado daemon : Detenido".to_string());
            lines.push(format!("v4l2loopback  : {}", v4l2.label(&default_dev)));
        }
    }

    lines.push(format!("Estado ADB    : {}", adb_state.summary()));
    lines.push(format!(
        "scrcpy-server : {}",
        tools
            .scrcpy_server
            .as_deref()
            .map(|p| format!("Disponible ({})", p.display()))
            .unwrap_or_else(|| "No encontrado (instala paquete 'scrcpy')".to_string())
    ));
    lines.push(format!("Runtime dir   : {}", paths.runtime_dir.display()));
    lines.push(format!("Log           : {}", paths.log_file.display()));
    lines.join("\n")
}

#[cfg(test)]
pub fn run_supervisor_foreground_for_test(
    cfg: &StreamConfig,
    paths: &RuntimePaths,
    tools: &ToolPaths,
    shutdown: &AtomicBool,
) -> Result<()> {
    run_supervisor_with_flag(cfg, paths, tools, true, shutdown, Duration::from_secs(5))
}

#[cfg(test)]
pub fn run_supervisor_with_socket_timeout_for_test(
    cfg: &StreamConfig,
    paths: &RuntimePaths,
    tools: &ToolPaths,
    shutdown: &AtomicBool,
    socket_timeout: Duration,
) -> Result<()> {
    run_supervisor_with_flag(cfg, paths, tools, true, shutdown, socket_timeout)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn write_executable(dir: &Path, name: &str, body: &str) -> Result<PathBuf> {
        use std::io::Write;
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
    fn proc_liveness_detects_current_process_and_orphan_pid_files() -> Result<()> {
        let self_pid = std::process::id();
        assert!(is_pid_alive_in_proc(self_pid));
        assert!(!is_pid_alive_in_proc(u32::MAX / 2));

        let tmp = env::temp_dir().join(format!("droidau-orphan-test-{self_pid}"));
        let _ = fs::remove_dir_all(&tmp);
        let paths = RuntimePaths::from_dir(tmp.clone());
        paths.ensure_dir()?;

        assert_eq!(inspect_daemon_status(&paths), DaemonStatus::Stopped);

        fs::write(&paths.pid_file, "99999999\n")?;
        match inspect_daemon_status(&paths) {
            DaemonStatus::OrphanPid { stale_pid, .. } => assert_eq!(stale_pid, 99999999),
            other => anyhow::bail!("Expected OrphanPid, got {other:?}"),
        }

        let report = format_cli_status_report(&paths, &ToolPaths::discover_in(None));
        assert!(report.contains("PID huérfano"));
        assert!(report.contains("99999999"));

        let msg = stop_daemon(&paths, &ToolPaths::discover_in(None))?;
        assert!(msg.to_lowercase().contains("huérfano"));
        assert!(!paths.pid_file.exists());
        fs::remove_dir_all(&tmp)?;
        Ok(())
    }

    #[test]
    fn supervisor_orchestrates_scrcpy_server_handles_sigterm_and_reaps_all_children() -> Result<()> {
        let tmp = env::temp_dir().join(format!("droidau-sup-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp)?;

        let paths = RuntimePaths::from_dir(tmp.join("runtime"));
        paths.ensure_dir()?;

        let bin_dir = tmp.join("bin");
        fs::create_dir_all(&bin_dir)?;
        let mock_video_dev = tmp.join("mock_video10");
        fs::write(&mock_video_dev, "")?;
        let mock_server_jar = tmp.join("mock-scrcpy-server.jar");
        fs::write(&mock_server_jar, "mockjar")?;
        let adb_log = tmp.join("adb.log");

        let adb = write_executable(
            &bin_dir,
            "adb",
            &format!(
                "#!/bin/sh\necho \"$@\" >> '{}'\nif [ \"$1\" = \"devices\" ]; then\n  printf 'List of devices attached\\nMOCKSERIAL\\tdevice\\n'\n  exit 0\nfi\nif [ \"$3\" = \"get-state\" ]; then\n  echo 'device'\n  exit 0\nfi\nif [ \"$3\" = \"shell\" ]; then\n  case \"$4\" in\n    *\\[\\ -s*)\n      exit 0\n      ;;\n    *for\\ pid\\ in*)\n      exit 0\n      ;;\n    *grep\\ -q*)\n      exit 0\n      ;;\n    *0.0*)\n      echo 'Server version (5.1) does not match'\n      exit 1\n      ;;\n    *app_process*)\n      trap 'exit 0' TERM INT\n      while :; do sleep 0.1; done\n      ;;\n  esac\nfi\nexit 0\n",
                adb_log.display()
            ),
        )?;
        let pactl = write_executable(
            &bin_dir,
            "pactl",
            "#!/bin/sh\nif [ \"$1\" = \"list\" ]; then echo \"0\talsa\"; elif [ \"$1\" = \"load-module\" ]; then echo \"77\"; fi\nexit 0\n",
        )?;
        let ffmpeg = write_executable(
            &bin_dir,
            "ffmpeg",
            "#!/bin/sh\ntrap 'exit 0' TERM INT\nwhile :; do sleep 0.1; done\n",
        )?;

        let tools = ToolPaths {
            adb: Some(adb),
            ffmpeg: Some(ffmpeg),
            pactl: Some(pactl),
            pw_link: None,
            scrcpy_bin: None,
            scrcpy_server: Some(mock_server_jar),
        };
        let cfg = StreamConfig {
            mode: TransportMode::Usb,
            video_dev: mock_video_dev,
            ..StreamConfig::default()
        };

        let shutdown = std::sync::Arc::new(AtomicBool::new(false));
        let shutdown_bg = shutdown.clone();
        let paths_bg = paths.clone();
        let tools_bg = tools.clone();
        let handle = thread::spawn(move || {
            run_supervisor_foreground_for_test(&cfg, &paths_bg, &tools_bg, &shutdown_bg)
        });

        let mut running_state = None;
        for _ in 0..60 {
            if let DaemonStatus::Running {
                state,
                video_alive,
                audio_alive,
                ..
            } = inspect_daemon_status(&paths)
                && video_alive
                && audio_alive
            {
                running_state = Some(*state);
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }

        let state =
            running_state.expect("supervisor should reach Running state with live ffmpeg children");
        let v_pid = state.video_ffmpeg_pid.expect("video ffmpeg pid recorded");
        let a_pid = state.audio_ffmpeg_pid.expect("audio ffmpeg pid recorded");
        assert!(is_pid_alive_in_proc(v_pid));
        assert!(is_pid_alive_in_proc(a_pid));

        shutdown.store(true, Ordering::SeqCst);
        handle
            .join()
            .map_err(|_| anyhow::anyhow!("supervisor thread panicked"))??;

        assert!(!paths.pid_file.exists());
        assert!(!is_pid_alive_in_proc(v_pid));
        assert!(!is_pid_alive_in_proc(a_pid));

        let adb_calls = fs::read_to_string(&adb_log)?;
        assert!(adb_calls.contains("push"));
        assert!(adb_calls.contains("localabstract:scrcpy_"));
        assert!(adb_calls.contains("forward --remove tcp:4747"));
        assert!(adb_calls.contains("forward --remove tcp:4748"));

        fs::remove_dir_all(&tmp)?;
        Ok(())
    }

    #[test]
    fn supervisor_keeps_retrying_after_failed_reconnect_iteration() -> Result<()> {
        let tmp = env::temp_dir().join(format!("droidau-retry-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp)?;

        let paths = RuntimePaths::from_dir(tmp.join("runtime"));
        paths.ensure_dir()?;

        let bin_dir = tmp.join("bin");
        fs::create_dir_all(&bin_dir)?;
        let mock_video_dev = tmp.join("mock_video10");
        fs::write(&mock_video_dev, "")?;
        let mock_server_jar = tmp.join("mock-scrcpy-server.jar");
        fs::write(&mock_server_jar, "mockjar")?;
        let arm_fail = tmp.join("arm_fail.flag");
        let active_fail = tmp.join("active_fail.flag");
        let ffmpeg_first_drop = tmp.join("ffmpeg_drop_once.flag");
        fs::write(&ffmpeg_first_drop, "1")?;

        let adb = write_executable(
            &bin_dir,
            "adb",
            &format!(
                "#!/bin/sh\nif [ \"$1\" = \"devices\" ]; then\n  printf 'List of devices attached\\nMOCKSERIAL\\tdevice\\n'\n  exit 0\nfi\nif [ \"$3\" = \"get-state\" ]; then\n  echo 'device'\n  exit 0\nfi\nif [ \"$3\" = \"forward\" ] && [ \"$4\" != \"--remove\" ]; then\n  if [ -f '{}' ]; then\n    rm -f '{}'\n    touch '{}'\n  else\n    rm -f '{}'\n  fi\n  exit 0\nfi\nif [ \"$3\" = \"shell\" ]; then\n  case \"$4\" in\n    *\\[\\ -s*)\n      exit 0\n      ;;\n    *for\\ pid\\ in*)\n      exit 0\n      ;;\n    *grep\\ -q*)\n      if [ -f '{}' ]; then\n        exit 1\n      fi\n      exit 0\n      ;;\n    *0.0*)\n      echo 'Server version (5.1) does not match'\n      exit 1\n      ;;\n    *app_process*)\n      trap 'exit 0' TERM INT\n      while :; do sleep 0.1; done\n      ;;\n  esac\nfi\nexit 0\n",
                arm_fail.display(),
                arm_fail.display(),
                active_fail.display(),
                active_fail.display(),
                active_fail.display()
            ),
        )?;
        let pactl = write_executable(
            &bin_dir,
            "pactl",
            "#!/bin/sh\nif [ \"$1\" = \"list\" ]; then echo \"0\talsa\"; elif [ \"$1\" = \"load-module\" ]; then echo \"77\"; fi\nexit 0\n",
        )?;
        let ffmpeg = write_executable(
            &bin_dir,
            "ffmpeg",
            &format!(
                "#!/bin/sh\nif [ -f '{}' ]; then\n  rm -f '{}'\n  touch '{}'\n  sleep 0.15\n  exit 1\nfi\ntrap 'exit 0' TERM INT\nwhile :; do sleep 0.1; done\n",
                ffmpeg_first_drop.display(),
                ffmpeg_first_drop.display(),
                arm_fail.display()
            ),
        )?;

        let tools = ToolPaths {
            adb: Some(adb),
            ffmpeg: Some(ffmpeg),
            pactl: Some(pactl),
            pw_link: None,
            scrcpy_bin: None,
            scrcpy_server: Some(mock_server_jar),
        };
        let cfg = StreamConfig {
            mode: TransportMode::Usb,
            video_dev: mock_video_dev,
            audio_enabled: false,
            ..StreamConfig::default()
        };

        let shutdown = std::sync::Arc::new(AtomicBool::new(false));
        let shutdown_bg = shutdown.clone();
        let paths_bg = paths.clone();
        let tools_bg = tools.clone();
        let handle = thread::spawn(move || {
            run_supervisor_with_socket_timeout_for_test(
                &cfg,
                &paths_bg,
                &tools_bg,
                &shutdown_bg,
                Duration::from_millis(200),
            )
        });

        // Wait past initial drop (0.15s) + failed reconnect #1 (0.2s) + backoff + reconnect #2 recovery
        thread::sleep(Duration::from_millis(500));
        let mut recovered = false;
        for _ in 0..80 {
            if let DaemonStatus::Running { video_alive, .. } = inspect_daemon_status(&paths)
                && video_alive
                && !ffmpeg_first_drop.exists()
                && !arm_fail.exists()
                && !active_fail.exists()
            {
                recovered = true;
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }

        shutdown.store(true, Ordering::SeqCst);
        handle
            .join()
            .map_err(|_| anyhow::anyhow!("supervisor thread panicked"))??;
        fs::remove_dir_all(&tmp)?;

        assert!(
            recovered,
            "supervisor must retry and recover after a failed reconnect iteration instead of freezing in None"
        );
        Ok(())
    }
}
