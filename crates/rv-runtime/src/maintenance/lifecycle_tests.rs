use super::*;
use std::{fs, os::unix::fs::PermissionsExt};

fn mock(dir: &Path, name: &str, script: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(
        &path,
        format!("#!/bin/sh\ncd \"$(dirname \"$0\")\" || exit 1\n{script}\n"),
    )
    .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    path
}

#[test]
fn disconnect_closes_both_processes_and_removes_config() {
    let dir = tempfile::tempdir().unwrap();
    let device = Device {
        id: "a".repeat(40),
        label: "test".into(),
    };
    let path = dir.path().to_owned();
    fs::write(path.join("connected"), &device.id).unwrap();
    let list = mock(&path, "list", "cat connected");
    let proxy = mock(
        &path,
        "usb",
        r#"
        test "$1" = "-l" && test "$2" = "-u" && test "$3" = "$(cat connected)" || exit 2
        test "$4" = "-s" && test "$5" = "127.0.0.1" || exit 3
        echo $$ > usb.pid
        exec /usr/bin/python3 -c '
import socket, sys, time
s = socket.socket()
s.bind(("127.0.0.1", int(sys.argv[1])))
s.listen()
client, _ = s.accept()
client.sendall(b"SSH-2.0-mock")
time.sleep(15)' "${6%:22}"
    "#,
    );
    let wire = mock(
        &path,
        "tunnel",
        r#"
        if test "$1" = "-n"; then test -s "$3"; exit $?; fi
        test "$1" = "-c" && test -s "$2" || exit 1
        echo "$2" > config.path
        echo $$ > tunnel.pid
        exec sleep 15
    "#,
    );
    let tools = Tools {
        dir,
        wire,
        proxy,
        list,
    };
    let addr = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let (tx, rx) = mpsc::channel();
    let ctx = Context {
        root: path.clone(),
        cancel: Arc::new(AtomicBool::new(false)),
        tx,
    };
    thread::scope(|scope| {
        let worker = scope.spawn(|| ctx.serve(&tools, &device, &tests::fixture(), addr));
        let event = rx.recv_timeout(Duration::from_secs(20));
        fs::write(path.join("connected"), "").unwrap();
        let error = worker.join().unwrap().unwrap_err();
        assert!(error.contains("断开"), "{error}");
        assert!(matches!(event, Ok(Event::Started)));
    });
    let config = fs::read_to_string(path.join("config.path")).unwrap();
    assert!(!Path::new(config.trim()).exists());
    for name in ["usb.pid", "tunnel.pid"] {
        let pid = fs::read_to_string(path.join(name))
            .unwrap()
            .trim()
            .parse::<i32>()
            .unwrap();
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
    }
}
