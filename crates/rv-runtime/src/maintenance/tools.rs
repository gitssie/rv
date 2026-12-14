use super::*;
use ring::digest::{SHA256, digest};
use std::fs;

struct Package {
    url: &'static str,
    sha: &'static str,
}
const USB: Package = Package {
    url: "https://github.com/jrjr/libimobiledevice-windows/releases/download/v20261025-74585f8/libimobile-suite-latest_w64.zip",
    sha: "4f49acb99c427261ed6cb0e3c9f9df2ca1d1859e19cd350018ddd3dc379b895f",
};
fn wire() -> Result<Package, String> {
    let (os, sha) = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => (
            "darwin_arm64",
            "28d34342c48c309b628d9c06ab4efc05b82fba49821f360605c02139c02547a5",
        ),
        ("macos", "x86_64") => (
            "darwin_amd64",
            "5d89742a0f381d9508d3ad828a0d300dceee24fa49015427eaff42a23f7a50bd",
        ),
        ("windows", "x86_64") => (
            "windows_amd64",
            "bce041ea9fe0f8a3351301dcbe29cdf6a523bb25cf9c62f17ebb5699a8051d0f",
        ),
        _ => return Err("当前系统暂不支持自动安装运行环境".into()),
    };
    let url = match os {
        "darwin_arm64" => {
            "https://github.com/windtf/wireproxy/releases/download/v1.1.3/wireproxy_darwin_arm64.tar.gz"
        }
        "darwin_amd64" => {
            "https://github.com/windtf/wireproxy/releases/download/v1.1.3/wireproxy_darwin_amd64.tar.gz"
        }
        _ => {
            "https://github.com/windtf/wireproxy/releases/download/v1.1.3/wireproxy_windows_amd64.tar.gz"
        }
    };
    Ok(Package { url, sha })
}
fn io<T>(r: std::io::Result<T>) -> Result<T, String> {
    r.map_err(|_| "无法读写运行环境，请检查目录权限和磁盘空间".into())
}
fn system(name: &str) -> PathBuf {
    #[cfg(windows)]
    {
        PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into()))
            .join("System32")
            .join(format!("{name}.exe"))
    }
    #[cfg(not(windows))]
    {
        Path::new("/usr/bin").join(name)
    }
}
fn verified(path: &Path, sha: &str) -> bool {
    if !path.metadata().is_ok_and(|m| m.len() <= 16 * 1024 * 1024) {
        return false;
    }
    fs::read(path).is_ok_and(|bytes| {
        digest(&SHA256, &bytes)
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
            == sha
    })
}
impl Package {
    // Keep only verified archives between runs. Extract into a private, fresh directory
    // so a stale executable or DLL cannot be picked up from a previous installation.
    fn prepare(&self, ctx: &Context, dir: &Path, install: bool) -> Result<(), String> {
        let archive = ctx.root.join(self.sha);
        if !verified(&archive, self.sha) {
            if !install {
                return Err("请先安装运行环境".into());
            }
            let tmp = io(tempfile::NamedTempFile::new_in(&ctx.root))?.into_temp_path();
            let mut curl = Command::new(system("curl"));
            curl.args([
                "-q",
                "--fail",
                "--silent",
                "--location",
                "--proto",
                "=https",
                "--proto-redir",
                "=https",
                "--max-filesize",
                "16777216",
                "--connect-timeout",
                "15",
                "--output",
            ])
            .arg(&tmp)
            .arg(self.url);
            process::run(&mut curl, &ctx.cancel, Duration::from_secs(120), |_| {})
                .map_err(|_| "下载失败，请检查网络后重试")?;
            if !verified(&tmp, self.sha) {
                return Err("安装包校验失败，请重新安装".into());
            }
            tmp.persist(&archive).map_err(|_| "无法保存安装包")?;
        }
        io(fs::create_dir(dir))?;
        process::run(
            Command::new(system("tar"))
                .arg("-xf")
                .arg(archive)
                .arg("-C")
                .arg(dir),
            &ctx.cancel,
            Duration::from_secs(30),
            |_| {},
        )
        .map_err(|_| "解压失败，请检查系统解压工具")?;
        Ok(())
    }
}
pub(super) struct Tools {
    pub dir: tempfile::TempDir,
    pub wire: PathBuf,
    pub proxy: PathBuf,
    pub list: PathBuf,
}
fn installed(name: &str) -> Option<PathBuf> {
    ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"]
        .iter()
        .map(|base| Path::new(base).join(name))
        .find(|p| p.is_file())
}
impl Tools {
    pub fn prepare(ctx: &Context, install: bool) -> Result<Self, String> {
        io(fs::create_dir_all(&ctx.root))?;
        let dir = io(tempfile::tempdir_in(&ctx.root))?;
        let (proxy, list) = if cfg!(windows) {
            let usb = dir.path().join("usb");
            if install {
                ctx.send(Event::Stage("正在准备 USB 支持", 0.2))
            }
            USB.prepare(ctx, &usb, install)?;
            (usb.join("iproxy.exe"), usb.join("idevice_id.exe"))
        } else {
            let missing = "未找到 USB 工具，请先安装 libimobiledevice";
            (
                installed("iproxy").ok_or(missing)?,
                installed("idevice_id").ok_or(missing)?,
            )
        };
        let network = dir.path().join("network");
        if install {
            ctx.send(Event::Stage("正在准备运行环境", 0.6))
        }
        wire()?.prepare(ctx, &network, install)?;
        let wire = network.join(if cfg!(windows) {
            "wireproxy.exe"
        } else {
            "wireproxy"
        });
        if install {
            ctx.send(Event::Stage("正在校验环境", 0.9))
        }
        // macOS may take longer to assess a newly extracted executable on first launch.
        for bin in [&proxy, &list, &wire] {
            process::run(
                Command::new(bin).arg("-h"),
                &ctx.cancel,
                Duration::from_secs(30),
                |_| {},
            )
            .map_err(|_| "隧道工具无法运行，请检查系统兼容性")?;
        }
        Ok(Self {
            dir,
            wire,
            proxy,
            list,
        })
    }
    pub fn ids(&self, ctx: &Context) -> Result<Vec<String>, String> {
        let bytes = process::run(
            Command::new(&self.list).arg("-l"),
            &ctx.cancel,
            Duration::from_secs(4),
            |_| {},
        )
        .map_err(|_| "USB 检测失败，请检查驱动和设备连接")?;
        Ok(String::from_utf8_lossy(&bytes)
            .lines()
            .map(str::trim)
            .filter(|id| valid_id(id))
            .map(str::to_owned)
            .collect())
    }
    pub fn devices(&self, ctx: &Context) -> Result<Vec<Device>, String> {
        let mut devices = Vec::new();
        for id in self.ids(ctx)? {
            if ctx.cancelled() {
                break;
            }
            let name = process::run(
                Command::new(&self.list).arg(&id),
                &ctx.cancel,
                Duration::from_secs(3),
                |_| {},
            )
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .filter(|s| !s.trim().is_empty() && !s.contains(&id) && s.trim().lines().count() == 1)
            .map(|s| {
                s.trim()
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(48)
                    .collect::<String>()
            })
            .unwrap_or_else(|| "iPhone".into());
            let label = format!("{} · USB {}", name, devices.len() + 1);
            devices.push(Device { id, label });
        }
        Ok(devices)
    }
}
pub(super) fn wire_sha() -> Result<&'static str, String> {
    Ok(wire()?.sha)
}
