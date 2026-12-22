use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

fn write_mock_script(dir: &Path, name: &str, body: &str) {
    let path = dir.join(name);
    fs::write(&path, body).expect("write mock script");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod +x");
}

fn droidau_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_droidau"))
}

#[test]
fn cli_daemon_lifecycle_start_status_logs_stop_and_orphan_detection() {
    let base = std::env::temp_dir().join(format!("droidau-e2e-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let xdg_runtime = base.join("xdg_run");
    let mock_bin = base.join("mock_bin");
    fs::create_dir_all(&xdg_runtime).expect("create xdg_runtime");
    fs::create_dir_all(&mock_bin).expect("create mock_bin");

    let mock_video_dev = base.join("fake_video10");
    fs::write(&mock_video_dev, "").expect("create fake_video10");
    let adb_calls = base.join("adb_calls.log");

    write_mock_script(
        &mock_bin,
        "adb",
        &format!(
            "#!/bin/sh\necho \"$@\" >> '{}'\nif [ \"$1\" = \"devices\" ]; then\n  printf 'List of devices attached\\nPIXEL8USB\\tdevice\\n'\nfi\nexit 0\n",
            adb_calls.display()
        ),
    );
    write_mock_script(
        &mock_bin,
        "pactl",
        "#!/bin/sh\nif [ \"$1\" = \"list\" ]; then echo \"0\talsa_out\"; elif [ \"$1\" = \"load-module\" ]; then echo \"88\"; fi\nexit 0\n",
    );
    write_mock_script(
        &mock_bin,
        "ffmpeg",
        "#!/bin/sh\necho \"mock-ffmpeg-started $*\" >&2\ntrap 'exit 0' TERM INT\nwhile :; do sleep 0.1; done\n",
    );

    let path_env = format!(
        "{}:{}",
        mock_bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );

    // 1. Rejected input (invalid Wi-Fi IP) exits non-zero and leaves no PID file
    let bad = Command::new(droidau_bin())
        .args([
            "start",
            "--mode",
            "wifi",
            "--host",
            "999.999.1.1",
            "--daemon",
        ])
        .env("XDG_RUNTIME_DIR", &xdg_runtime)
        .env("PATH", &path_env)
        .output()
        .expect("run invalid wifi start");
    assert!(!bad.status.success());
    let bad_stderr = String::from_utf8_lossy(&bad.stderr);
    assert!(bad_stderr.contains("IPv4 inválida"));
    assert!(!xdg_runtime.join("droidau").join("droidau.pid").exists());

    // 2. Valid USB daemon start creates PID + log in $XDG_RUNTIME_DIR/droidau/
    let start = Command::new(droidau_bin())
        .args([
            "start",
            "--mode",
            "usb",
            "--video-port",
            "4747",
            "--audio-port",
            "4748",
            "--video-dev",
            mock_video_dev.to_str().expect("utf8"),
            "--daemon",
        ])
        .env("XDG_RUNTIME_DIR", &xdg_runtime)
        .env("PATH", &path_env)
        .env("DROIDAU_ALLOW_FILE_VIDEO_DEV", "1")
        .output()
        .expect("run daemon start");
    assert!(
        start.status.success(),
        "start stderr: {}",
        String::from_utf8_lossy(&start.stderr)
    );
    let start_stdout = String::from_utf8_lossy(&start.stdout);
    assert!(start_stdout.contains("droidau iniciado en segundo plano"));

    let pid_path = xdg_runtime.join("droidau").join("droidau.pid");
    assert!(pid_path.exists());
    let daemon_pid: u32 = fs::read_to_string(&pid_path)
        .expect("read pid")
        .trim()
        .parse()
        .expect("parse pid");
    assert!(Path::new(&format!("/proc/{daemon_pid}")).exists());

    // 3. `droidau status` confirms Corriendo & /proc/<pid> active
    let status = Command::new(droidau_bin())
        .arg("status")
        .env("XDG_RUNTIME_DIR", &xdg_runtime)
        .env("PATH", &path_env)
        .env("DROIDAU_ALLOW_FILE_VIDEO_DEV", "1")
        .output()
        .expect("run status");
    assert!(status.status.success());
    let status_out = String::from_utf8_lossy(&status.stdout);
    assert!(status_out.contains("Estado daemon : Corriendo"));
    assert!(status_out.contains(&format!("/proc/{daemon_pid} verificado activo")));

    // 4. `droidau logs` reads captured ffmpeg stderr from $XDG_RUNTIME_DIR/droidau/droidau.log
    let logs = Command::new(droidau_bin())
        .arg("logs")
        .env("XDG_RUNTIME_DIR", &xdg_runtime)
        .env("PATH", &path_env)
        .output()
        .expect("run logs");
    assert!(logs.status.success());
    let logs_out = String::from_utf8_lossy(&logs.stdout);
    assert!(logs_out.contains("Supervisor droidau activo"));

    // 5. `droidau stop` cleanly stops daemon & children, removes adb forward and PID file
    let stop = Command::new(droidau_bin())
        .arg("stop")
        .env("XDG_RUNTIME_DIR", &xdg_runtime)
        .env("PATH", &path_env)
        .output()
        .expect("run stop");
    assert!(stop.status.success());
    assert!(String::from_utf8_lossy(&stop.stdout).contains("detenido limpiamente"));
    assert!(!pid_path.exists());

    let adb_recorded = fs::read_to_string(&adb_calls).expect("read adb calls");
    assert!(adb_recorded.contains("-s PIXEL8USB forward tcp:4747 tcp:4747"));
    assert!(adb_recorded.contains("forward --remove tcp:4747"));
    assert!(adb_recorded.contains("forward --remove tcp:4748"));

    // 6. Orphan PID file in $XDG_RUNTIME_DIR/droidau/droidau.pid is detected by `droidau status`
    fs::write(&pid_path, "88888888\n").expect("write orphan pid");
    let orphan_status = Command::new(droidau_bin())
        .arg("status")
        .env("XDG_RUNTIME_DIR", &xdg_runtime)
        .env("PATH", &path_env)
        .output()
        .expect("run orphan status");
    assert!(orphan_status.status.success());
    let orphan_out = String::from_utf8_lossy(&orphan_status.stdout);
    assert!(orphan_out.contains("PID huérfano"));
    assert!(orphan_out.contains("/proc/88888888 NO existe"));

    let _ = fs::remove_dir_all(&base);
}
