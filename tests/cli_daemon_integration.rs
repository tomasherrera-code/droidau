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
fn cli_daemon_lifecycle_usb_and_wifi_scrcpy_bridge_and_orphan_detection() {
    let base = std::env::temp_dir().join(format!("droidau-e2e-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let xdg_runtime = base.join("xdg_run");
    let mock_bin = base.join("mock_bin");
    fs::create_dir_all(&xdg_runtime).expect("create xdg_runtime");
    fs::create_dir_all(&mock_bin).expect("create mock_bin");

    let mock_video_dev = base.join("fake_video10");
    fs::write(&mock_video_dev, "").expect("create fake_video10");
    let mock_scrcpy_jar = base.join("mock-scrcpy-server");
    fs::write(&mock_scrcpy_jar, "mockjar").expect("create mock jar");
    let adb_calls = base.join("adb_calls.log");
    let audio_calls = base.join("audio_calls.log");
    let wifi_flag = base.join("wifi_connected.flag");

    write_mock_script(
        &mock_bin,
        "adb",
        &format!(
            "#!/bin/sh\necho \"$@\" >> '{}'\nif [ \"$1\" = \"devices\" ]; then\n  printf 'List of devices attached\\n27dc5f56\\tdevice\\n'\n  if [ -f '{}' ]; then\n    printf '192.168.1.191:5555\\tdevice\\n'\n  fi\n  exit 0\nfi\nif [ \"$1\" = \"connect\" ]; then\n  touch '{}'\n  echo 'connected to 192.168.1.191:5555'\n  exit 0\nfi\nif [ \"$3\" = \"get-state\" ]; then\n  echo 'device'\n  exit 0\nfi\nif [ \"$3\" = \"shell\" ]; then\n  case \"$4\" in\n    *\\[\\ -s*)\n      exit 0\n      ;;\n    *for\\ pid\\ in*)\n      exit 0\n      ;;\n    *grep\\ -q*)\n      exit 0\n      ;;\n    *0.0*)\n      echo 'Server version (5.1) does not match'\n      exit 1\n      ;;\n    *app_process*)\n      trap 'exit 0' TERM INT\n      while :; do sleep 0.1; done\n      ;;\n  esac\nfi\nexit 0\n",
            adb_calls.display(),
            wifi_flag.display(),
            wifi_flag.display()
        ),
    );
    write_mock_script(
        &mock_bin,
        "pactl",
        &format!(
            "#!/bin/sh\necho \"pactl $@\" >> '{}'\nif [ \"$1\" = \"list\" ]; then echo \"0\talsa_out\"; elif [ \"$1\" = \"get-default-sink\" ]; then echo \"alsa_out\"; elif [ \"$1\" = \"get-default-source\" ]; then echo \"alsa_in\"; elif [ \"$1\" = \"load-module\" ]; then echo \"88\"; fi\nexit 0\n",
            audio_calls.display()
        ),
    );
    write_mock_script(
        &mock_bin,
        "pw-link",
        &format!(
            "#!/bin/sh\necho \"pw-link $@\" >> '{}'\nexit 0\n",
            audio_calls.display()
        ),
    );
    write_mock_script(
        &mock_bin,
        "ffmpeg",
        &format!(
            "#!/bin/sh\necho \"ffmpeg $@\" >> '{}'\necho \"mock-ffmpeg-started $*\" >&2\ntrap 'exit 0' TERM INT\nwhile :; do sleep 0.1; done\n",
            audio_calls.display()
        ),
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
        .env("DROIDAU_SCRCPY_SERVER", &mock_scrcpy_jar)
        .output()
        .expect("run invalid wifi start");
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("IPv4 inválida"));
    assert!(!xdg_runtime.join("droidau").join("droidau.pid").exists());

    // 2. Valid USB daemon start deploys scrcpy-server, forwards abstract sockets, and runs ffmpeg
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
        .env("DROIDAU_SCRCPY_SERVER", &mock_scrcpy_jar)
        .output()
        .expect("run usb daemon start");
    assert!(
        start.status.success(),
        "usb start stderr: {}",
        String::from_utf8_lossy(&start.stderr)
    );

    let pid_path = xdg_runtime.join("droidau").join("droidau.pid");
    assert!(pid_path.exists());
    let daemon_pid: u32 = fs::read_to_string(&pid_path)
        .expect("read pid")
        .trim()
        .parse()
        .expect("parse pid");

    let status = Command::new(droidau_bin())
        .arg("status")
        .env("XDG_RUNTIME_DIR", &xdg_runtime)
        .env("PATH", &path_env)
        .env("DROIDAU_ALLOW_FILE_VIDEO_DEV", "1")
        .env("DROIDAU_SCRCPY_SERVER", &mock_scrcpy_jar)
        .output()
        .expect("run status");
    assert!(status.status.success());
    let status_out = String::from_utf8_lossy(&status.stdout);
    assert!(status_out.contains("Estado daemon : Corriendo"));
    assert!(status_out.contains(&format!("/proc/{daemon_pid} verificado activo")));

    let stop = Command::new(droidau_bin())
        .arg("stop")
        .env("XDG_RUNTIME_DIR", &xdg_runtime)
        .env("PATH", &path_env)
        .output()
        .expect("run stop");
    assert!(stop.status.success());
    assert!(!pid_path.exists());

    // 3. Valid Wi-Fi daemon start auto-bootstraps `adb tcpip 5555` + `adb connect 192.168.1.191:5555`
    let wifi_start = Command::new(droidau_bin())
        .args([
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
            mock_video_dev.to_str().expect("utf8"),
            "--camera-facing",
            "front",
            "--daemon",
        ])
        .env("XDG_RUNTIME_DIR", &xdg_runtime)
        .env("PATH", &path_env)
        .env("DROIDAU_ALLOW_FILE_VIDEO_DEV", "1")
        .env("DROIDAU_SCRCPY_SERVER", &mock_scrcpy_jar)
        .output()
        .expect("run wifi daemon start");
    assert!(
        wifi_start.status.success(),
        "wifi start stderr: {}",
        String::from_utf8_lossy(&wifi_start.stderr)
    );
    assert!(pid_path.exists());

    let wifi_stop = Command::new(droidau_bin())
        .arg("stop")
        .env("XDG_RUNTIME_DIR", &xdg_runtime)
        .env("PATH", &path_env)
        .output()
        .expect("run wifi stop");
    assert!(wifi_stop.status.success());
    assert!(!pid_path.exists());

    let adb_recorded = fs::read_to_string(&adb_calls).expect("read adb calls");
    assert!(adb_recorded.contains("-s 27dc5f56 push"));
    assert!(adb_recorded.contains("-s 27dc5f56 tcpip 5555"));
    assert!(adb_recorded.contains("connect 192.168.1.191:5555"));
    assert!(adb_recorded.contains("-s 192.168.1.191:5555 push"));
    assert!(adb_recorded.contains("audio_source=mic-voice-communication"));
    assert!(adb_recorded.contains("localabstract:scrcpy_"));
    assert!(adb_recorded.contains("forward --remove tcp:4747"));

    let audio_recorded = fs::read_to_string(&audio_calls).expect("read audio calls");
    assert!(audio_recorded.contains("media.class=Audio/Source/Virtual"));
    assert!(audio_recorded.contains("pw-link droidau_audio:monitor_FL droidau_audio_mic:input_FL"));
    assert!(audio_recorded.contains("-device droidau_audio"));
    assert!(audio_recorded.contains("pactl set-default-source alsa_in"));

    // 4. Orphan PID detection
    fs::write(&pid_path, "88888888\n").expect("write orphan pid");
    let orphan_status = Command::new(droidau_bin())
        .arg("status")
        .env("XDG_RUNTIME_DIR", &xdg_runtime)
        .env("PATH", &path_env)
        .output()
        .expect("run orphan status");
    assert!(orphan_status.status.success());
    assert!(String::from_utf8_lossy(&orphan_status.stdout).contains("PID huérfano"));

    let _ = fs::remove_dir_all(&base);
}
