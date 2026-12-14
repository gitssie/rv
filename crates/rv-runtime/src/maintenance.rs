//! Customer-initiated maintenance only. Never expose a LAN listener or forward
//! arbitrary destinations from an imported configuration.
mod tools;
use crate::process;
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{
    collections::HashSet,
    io::{Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use tools::Tools;
use zeroize::Zeroizing;

const LOCAL: &str = "127.0.0.1:2222";
const LIMIT: usize = 65536;
pub fn import(path: &Path) -> Result<Zeroizing<String>, String> {
    let mut text = Zeroizing::new(String::new());
    let file = std::fs::File::open(path).map_err(|_| "无法打开配置文件")?;
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return Err("请选择普通文件".into());
    }
    file.take(LIMIT as u64 + 1)
        .read_to_string(&mut text)
        .map_err(|_| "请使用 UTF-8 文本配置")?;
    validate(&text)?;
    Ok(text)
}
pub fn validate(text: &str) -> Result<(), String> {
    if text.len() > LIMIT {
        return Err("隧道配置不能超过 64 KB".into());
    }
    let mut sections = HashSet::new();
    let mut fields = HashSet::new();
    let mut section = "";
    for (i, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        let bad = || format!("请检查隧道配置第 {} 行", i + 1);
        if line.starts_with('[') {
            if !matches!(line, "[Interface]" | "[Peer]" | "[TCPServerTunnel]")
                || !sections.insert(line)
            {
                return Err(bad());
            }
            section = line;
            continue;
        }
        let (k, v) = line.split_once('=').ok_or_else(bad)?;
        let (k, v) = (k.trim(), v.trim());
        if v.is_empty()
            || !fields.insert((section, k))
            || !v
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"=-_./+:[], ".contains(&b))
        {
            return Err(bad());
        }
        match (section, k) {
            ("[Interface]", "PrivateKey") | ("[Peer]", "PublicKey" | "PresharedKey") => {
                if !STANDARD.decode(v).is_ok_and(|bytes| bytes.len() == 32) {
                    return Err(bad());
                }
            }
            ("[Interface]", "Address" | "MTU" | "DNS")
            | ("[Peer]", "AllowedIPs" | "Endpoint" | "PersistentKeepalive") => {}
            ("[TCPServerTunnel]", "ListenPort") if v.parse::<u16>().is_ok_and(|p| p > 0) => {}
            ("[TCPServerTunnel]", "Target") if v == LOCAL => {}
            _ => return Err(bad()),
        }
    }
    for pair in [
        ("[Interface]", "Address"),
        ("[Interface]", "PrivateKey"),
        ("[Peer]", "PublicKey"),
        ("[Peer]", "Endpoint"),
        ("[TCPServerTunnel]", "ListenPort"),
        ("[TCPServerTunnel]", "Target"),
    ] {
        if !fields.contains(&pair) {
            return Err("隧道配置不完整".into());
        }
    }
    Ok(())
}
#[derive(Clone)]
pub struct Device {
    id: String,
    pub label: String,
}
fn valid_id(id: &str) -> bool {
    matches!(id.len(), 25 | 40)
        && id.bytes().enumerate().all(|(i, c)| {
            if id.len() == 25 && i == 8 {
                c == b'-'
            } else {
                c.is_ascii_hexdigit()
            }
        })
}
pub enum Action {
    Check,
    Install,
    Start(Device, Zeroizing<String>),
}
pub enum Event {
    Stage(&'static str, f32),
    Ready,
    Devices(Vec<Device>),
    Started,
    Finished(Result<(), String>),
}
struct Context {
    root: PathBuf,
    cancel: Arc<AtomicBool>,
    tx: mpsc::Sender<Event>,
}
impl Context {
    fn send(&self, event: Event) {
        let _ = self.tx.send(event);
    }
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }
    fn run(&self, action: Action) -> Result<(), String> {
        let install = matches!(action, Action::Install);
        if matches!(action, Action::Check) && !self.root.join(tools::wire_sha()?).is_file() {
            return Err("首次使用前，请先安装运行环境。".into());
        }
        let tools = Tools::prepare(self, install)?;
        self.send(Event::Ready);
        if let Action::Start(device, text) = action {
            self.serve(&tools, &device, &text, LOCAL.parse().unwrap())
        } else {
            self.send(Event::Devices(tools.devices(self)?));
            Ok(())
        }
    }
    fn serve(
        &self,
        tools: &Tools,
        device: &Device,
        text: &str,
        addr: SocketAddr,
    ) -> Result<(), String> {
        validate(text)?;
        let present = || tools.ids(self).map(|ids| ids.contains(&device.id));
        if !present()? {
            return Err("所选手机已断开，请重新检测".into());
        }
        let mut file =
            tempfile::NamedTempFile::new_in(tools.dir.path()).map_err(|_| "无法创建临时配置")?;
        file.write_all(text.trim_start_matches('\u{feff}').as_bytes())
            .map_err(|_| "无法写入临时配置")?;
        let config = file.into_temp_path();
        let mut wire = Command::new(&tools.wire);
        wire.arg("-c").arg(&config);
        process::run(
            Command::new(&tools.wire).args(["-n", "-c"]).arg(&config),
            &self.cancel,
            Duration::from_secs(8),
            |_| {},
        )
        .map_err(|_| "配置校验失败，请检查隧道配置")?;
        drop(TcpListener::bind(addr).map_err(|_| "连接被占用，请关闭其他隧道程序")?);
        let launch = |cmd: &mut Command| {
            process::spawn(
                cmd.stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null()),
            )
        };
        let mut usb = launch(Command::new(&tools.proxy).args([
            "-l",
            "-u",
            &device.id,
            "-s",
            "127.0.0.1",
            &format!("{}:22", addr.port()),
        ]))?;
        let start = Instant::now();
        loop {
            if self.cancelled() {
                return Ok(());
            }
            if !usb.running() || start.elapsed() > Duration::from_secs(6) {
                return Err("无法连接手机，请检查 USB 连接和手机端服务".into());
            }
            if ssh_ready(addr) {
                break;
            }
            thread::sleep(Duration::from_millis(150));
        }
        if self.cancelled() || !usb.running() || !present()? {
            return Err("手机连接已中断".into());
        }
        let mut tunnel = launch(&mut wire)?;
        let mut config = Some(config);
        let mut checked = Instant::now();
        while !self.cancelled() {
            if !usb.running() || !tunnel.running() {
                return Err("隧道进程已退出，请检查配置和 USB 连接".into());
            }
            if checked.elapsed() >= Duration::from_secs(1) {
                if !present()? {
                    return Err("手机已断开，隧道已关闭".into());
                }
                checked = Instant::now();
                if let Some(temp) = config.take() {
                    temp.close().map_err(|_| "无法清理临时配置，隧道已关闭")?;
                    self.send(Event::Started);
                }
            }
            thread::sleep(Duration::from_millis(80));
        }
        Ok(())
    }
}
fn ssh_ready(addr: SocketAddr) -> bool {
    let timeout = Duration::from_millis(500);
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, timeout) else {
        return false;
    };
    let mut banner = [0; 4];
    stream.set_read_timeout(Some(timeout)).is_ok()
        && stream.read_exact(&mut banner).is_ok()
        && &banner == b"SSH-"
}
pub struct Operation {
    pub events: mpsc::Receiver<Event>,
    cancel: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Operation {
    pub fn start(root: &Path, action: Action) -> Self {
        let (tx, events) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let ctx = Context {
            root: root.join("runtime/maintenance"),
            cancel: cancel.clone(),
            tx,
        };
        let worker = thread::spawn(move || {
            let result = ctx.run(action);
            ctx.send(Event::Finished(if ctx.cancelled() {
                Ok(())
            } else {
                result
            }));
        });
        Self {
            events,
            cancel,
            worker: Some(worker),
        }
    }
    pub fn stop(&self) {
        self.cancel.store(true, Ordering::Release)
    }
}
impl Drop for Operation {
    fn drop(&mut self) {
        self.stop();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(all(test, unix))]
mod lifecycle_tests;
#[cfg(test)]
mod tests {
    use super::*;
    pub(super) fn fixture() -> String {
        let key = STANDARD.encode([7; 32]);
        format!(
            "[Interface]\nPrivateKey = {key}\nAddress = 192.0.2.2/32\n[Peer]\nPublicKey = {key}\nEndpoint = example.invalid:51820\nAllowedIPs = 192.0.2.1/32\n[TCPServerTunnel]\nListenPort = 2222\nTarget = {LOCAL}\n"
        )
    }
    #[test]
    fn only_forwards_to_local_usb() {
        let text = fixture();
        assert!(validate(&text).is_ok());
        for extra in [
            "[Socks5]",
            "[TCPServerTunnel]",
            "Target = 127.0.0.1:22",
            "WGConfig = file",
            "[HTTP]",
        ] {
            assert!(validate(&format!("{text}{extra}")).is_err());
        }
        assert!(validate(&text.replace(LOCAL, "10.0.0.1:22")).is_err());
        assert!(validate(&" ".repeat(LIMIT + 1)).is_err());
    }
    #[test]
    fn usb_identifiers_only() {
        assert!(valid_id(&"a".repeat(40)));
        assert!(valid_id(&format!("{}-{}", "0".repeat(8), "1".repeat(16))));
        assert!(!valid_id("--network"));
    }
    #[test]
    #[ignore = "requires local USB tools and downloads a pinned archive"]
    fn install_and_enumerate() {
        let tmp = tempfile::tempdir().unwrap();
        for action in [Action::Install, Action::Check] {
            let op = Operation::start(tmp.path(), action);
            loop {
                match op.events.recv().unwrap() {
                    Event::Devices(list) => println!("USB count {}", list.len()),
                    Event::Finished(r) => {
                        r.unwrap();
                        break;
                    }
                    _ => {}
                }
            }
        }
    }

    #[test]
    fn loopback_check_requires_ssh_banner() {
        for (banner, expected) in [(b"SSH-2.0-test", true), (b"HTTP/1.1 200", false)] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let server =
                thread::spawn(move || listener.accept().unwrap().0.write_all(banner).unwrap());
            assert_eq!(ssh_ready(addr), expected);
            server.join().unwrap();
        }
    }
    #[test]
    fn check_never_installs_or_connects() {
        let dir = tempfile::tempdir().unwrap();
        let op = Operation::start(dir.path(), Action::Check);
        assert!(matches!(op.events.recv().unwrap(), Event::Finished(Err(_))));
        assert!(!dir.path().join("runtime").exists());
    }
}
