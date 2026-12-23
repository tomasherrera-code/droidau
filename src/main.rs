#![deny(clippy::unwrap_used)]

pub mod backend;
pub mod cli;
pub mod config;
pub mod daemon;
pub mod tui;

use anyhow::Result;
use clap::Parser;

use crate::backend::{
    AdbState, ToolPaths, is_tcp_adb_serial, probe_adb_state, probe_phone_wifi_ip, read_log_tail,
};
use crate::cli::{Cli, Commands, StartArgs};
use crate::config::{
    DEFAULT_HOST, RuntimePaths, TransportMode, load_or_default_config, save_config_file,
    user_config_path,
};

fn resolve_wifi_host_fallback(mut args: StartArgs, tools: &ToolPaths) -> StartArgs {
    if args.mode == TransportMode::Wifi && args.host.is_none() {
        // 1. Prefer live wlan0 IP from a plugged-in USB phone or an already-active Wireless ADB session
        //    so DHCP lease changes (e.g. .191 -> .196) never break `droidau start --mode wifi`.
        if let (Some(adb_bin), AdbState::Authorized { serials }) =
            (tools.adb.as_deref(), probe_adb_state(tools))
        {
            if let Some(usb_serial) = serials.iter().find(|s| !is_tcp_adb_serial(s))
                && let Some(ip) = probe_phone_wifi_ip(adb_bin, usb_serial)
            {
                let mut saved = load_or_default_config();
                if saved.host != ip {
                    saved.host.clone_from(&ip);
                    if let Some(cfg_path) = user_config_path() {
                        let _ = save_config_file(&cfg_path, &saved);
                    }
                }
                args.host = Some(ip);
                return args;
            }
            if let Some(tcp_serial) = serials.iter().find(|s| is_tcp_adb_serial(s))
                && let Some((ip, _)) = tcp_serial.split_once(':')
                && !ip.trim().is_empty()
            {
                args.host = Some(ip.trim().to_string());
                return args;
            }
        }
        // 2. When USB cable is unplugged and no ADB TCP session is active yet, use last saved host
        let saved = load_or_default_config();
        let saved_host = saved.host.trim();
        if !saved_host.is_empty() && saved_host != DEFAULT_HOST {
            args.host = Some(saved_host.to_string());
            return args;
        }
    }
    args
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let paths = RuntimePaths::resolve();
    let tools = ToolPaths::discover();

    match cli.effective_command() {
        Commands::Tui => tui::run_tui(paths, tools),
        Commands::Start(args) => {
            let daemon_flag = args.daemon;
            let args = resolve_wifi_host_fallback(args, &tools);
            let cfg = args.into_stream_config(None)?;
            if daemon_flag {
                let pid = daemon::spawn_daemon_background(&cfg, &paths, &tools)?;
                println!("droidau iniciado en segundo plano (PID {pid})");
                println!(
                    "  Modo: {} | Endpoint: {}:{} | Cámara: {}",
                    cfg.mode.label(),
                    cfg.target_host(),
                    cfg.video_port,
                    cfg.video_dev.display()
                );
                println!("  Log: {}", paths.log_file.display());
                Ok(())
            } else {
                println!(
                    "Iniciando droidau en primer plano ({} -> {}:{}) — presiona Ctrl+C para detener...",
                    cfg.mode.label(),
                    cfg.target_host(),
                    cfg.video_port
                );
                daemon::run_supervisor_foreground(&cfg, &paths, &tools)
            }
        }
        Commands::Stop => {
            let summary = daemon::stop_daemon(&paths, &tools)?;
            println!("{summary}");
            Ok(())
        }
        Commands::Status => {
            println!("{}", daemon::format_cli_status_report(&paths, &tools));
            Ok(())
        }
        Commands::Logs(args) => {
            let lines = read_log_tail(&paths.log_file, args.lines);
            if lines.is_empty() {
                println!(
                    "No hay entradas en el log todavía ({})",
                    paths.log_file.display()
                );
            } else {
                for line in lines {
                    println!("{line}");
                }
            }
            Ok(())
        }
        Commands::DaemonLaunch(args) => {
            let base = load_or_default_config();
            let cfg = args.into_stream_config(Some(base))?;
            daemon::run_daemon_launcher(&cfg, &paths)
        }
        Commands::DaemonWorker(args) => {
            let base = load_or_default_config();
            let cfg = args.into_stream_config(Some(base))?;
            daemon::run_supervisor_foreground(&cfg, &paths, &tools)
        }
    }
}
