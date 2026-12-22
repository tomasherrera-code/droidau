#![deny(clippy::unwrap_used)]

pub mod backend;
pub mod cli;
pub mod config;
pub mod daemon;
pub mod tui;

use anyhow::Result;
use clap::Parser;

use crate::backend::{ToolPaths, read_log_tail};
use crate::cli::{Cli, Commands};
use crate::config::{RuntimePaths, load_or_default_config};

fn main() -> Result<()> {
    let cli = Cli::parse();
    let paths = RuntimePaths::resolve();
    let tools = ToolPaths::discover();

    match cli.effective_command() {
        Commands::Tui => tui::run_tui(paths, tools),
        Commands::Start(args) => {
            let daemon_flag = args.daemon;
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
