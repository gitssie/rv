# USB 隧道

入口在「设置 → USB 隧道」。首次进入只检查已有环境，点击「安装运行环境」后才下载。导入或粘贴配置、保存和安装均不会开放远程访问。请只使用可信技术支持人员提供的配置。

连接手机后刷新 USB 设备。只检测到一台时自动选中，多台时需要手动选择。打开「启用隧道」后，配置中的远端可通过 SSH 访问所选手机。手机需要已具备 SSH 服务，认证由手机处理，RV 不接收 SSH 密码。隧道开启期间可以切换其他设置页。关掉开关、拔掉手机或正常退出 RV 都会关闭隧道，重启 RV 不会自动开启。

## 运行环境

- Mac 从 Homebrew 和系统目录查找现有 USB 工具。缺少时先安装 libimobiledevice。Apple Silicon 与 Intel 分别使用 [wireproxy v1.1.3](https://github.com/windtf/wireproxy/releases/tag/v1.1.3) 的 darwin_arm64 和 darwin_amd64 包。
- Windows x64 使用同版本的 windows_amd64 包和 [libimobiledevice Windows 套件](https://github.com/jrjr/libimobiledevice-windows/releases/tag/v20261025-74585f8)。系统需有可用的 Apple USB 驱动、curl 和 tar。
- 安装包缓存在 RV 数据目录下的 `runtime/maintenance`。每次使用前核验固定 SHA256，解压至独立临时目录。注册和维护共用 `rv-runtime` 的限时命令及进程回收逻辑。

## 配置与状态

仅接受 UTF-8 文本，最大 64 KiB。支持单个 Interface、Peer 和 TCPServerTunnel，转发目标固定为本机回环地址的 2222 端口，手机端口固定为 22。其他隧道、代理和外部配置引用会被拒绝。保存会替换旧配置，使用 RV 现有 SQLite 加密凭据存储。可通过「清除配置」删除。用于启动的临时文件在本机启动检查后清除。

开启前重新核对所选 USB 标识，验证配置并检查端口占用。收到本地转发的 SSH 服务标识后才启动隧道。开关表示本机隧道进程状态，远端握手、SSH 登录和手机版本升级需要分别确认。
