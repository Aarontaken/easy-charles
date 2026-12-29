use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn pick_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind 0");
    listener.local_addr().unwrap().port()
}

fn wait_for_ready(child: &mut Child, ready: &Path) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Ok(buf) = std::fs::read(ready) {
            if serde_json::from_slice::<serde_json::Value>(&buf).is_ok() {
                return;
            }
        }
        if let Ok(Some(status)) = child.try_wait() {
            panic!("ec exited before writing its ready file: {status}");
        }
        assert!(
            Instant::now() < deadline,
            "ready file did not appear in 15s: {}",
            ready.display()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn start_on_port(
    cwd: &Path,
    ready: &Path,
    listen: &str,
    extra_args: &[&str],
    home: Option<&Path>,
) -> ChildGuard {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ec"));
    command
        .args(["start", "--no-open", "--listen", listen, "--ready-file"])
        .arg(ready)
        .args(extra_args)
        .current_dir(cwd)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .env_remove("EASY_CHARLES_DATA_DIR");
    if let Some(home) = home {
        command.env("HOME", home).env_remove("XDG_DATA_HOME");
    }
    let mut child = command.spawn().expect("spawn ec");
    wait_for_ready(&mut child, ready);
    ChildGuard(child)
}

#[test]
fn explicit_data_dir_receives_the_generated_ca() {
    let work = tempfile::tempdir().expect("tempdir");
    let data_dir = work.path().join("capture-data");
    let ready = work.path().join("ready.json");
    let listen = format!("127.0.0.1:{}", pick_port());
    let _child = start_on_port(
        work.path(),
        &ready,
        &listen,
        &["--data-dir", data_dir.to_str().unwrap()],
        None,
    );

    assert!(data_dir.join("easy-charles-ca.pem").is_file());
    assert!(data_dir.join("easy-charles-ca-key.pem").is_file());
    assert!(
        !work.path().join(".easy-charles").exists(),
        "an explicit data dir must not create the legacy cwd directory"
    );
}

#[cfg(unix)]
#[test]
fn default_data_dir_is_shared_across_working_directories() {
    let work = tempfile::tempdir().expect("tempdir");
    let home = work.path().join("home");
    let cwd_one = work.path().join("first");
    let cwd_two = work.path().join("second");
    for dir in [&home, &cwd_one, &cwd_two] {
        std::fs::create_dir_all(dir).unwrap();
    }

    #[cfg(target_os = "macos")]
    let expected = home.join("Library/Application Support/easy-charles");
    #[cfg(not(target_os = "macos"))]
    let expected = home.join(".local/share/easy-charles");
    let ca_path = expected.join("easy-charles-ca.pem");

    {
        let ready = work.path().join("ready-one.json");
        let listen = format!("127.0.0.1:{}", pick_port());
        let _child = start_on_port(&cwd_one, &ready, &listen, &[], Some(&home));
        assert!(ca_path.is_file(), "CA missing at {}", ca_path.display());
    }
    let first_ca = std::fs::read(&ca_path).unwrap();

    {
        let ready = work.path().join("ready-two.json");
        let listen = format!("127.0.0.1:{}", pick_port());
        let _child = start_on_port(&cwd_two, &ready, &listen, &[], Some(&home));
    }
    assert_eq!(
        std::fs::read(&ca_path).unwrap(),
        first_ca,
        "changing the launch directory must not replace the CA"
    );
    assert!(!cwd_one.join(".easy-charles").exists());
    assert!(!cwd_two.join(".easy-charles").exists());
}
