# RV Windows 0.2.0 Preview · 2026-12-31 (x64)

[下载 Windows 版本](https://github.com/gitssie/rv/releases/tag/windows-v0.2.0-preview.20261231)

适用于 Windows 10 / 11 x64（Intel 或 AMD）。本预览版未签名。

- [**下载安装版 EXE**](https://github.com/gitssie/rv/releases/download/windows-v0.2.0-preview.20261231/rv-0.2.0-preview.20261231-windows-x86_64-setup.exe)，可自选安装目录。
- [**下载便携版 ZIP**](https://github.com/gitssie/rv/releases/download/windows-v0.2.0-preview.20261231/rv-0.2.0-preview.20261231-windows-x86_64.zip)，完整解压到可写目录后运行 `rv.exe`。
- GitHub 自动生成的两个 Source code 压缩包只包含本次发布说明和校验值。

## 本次更新

- 可以直接从手机备份列表创建浏览器，自动填入名称、手机和备份。浏览器列表更紧凑，首页记住上次的视图选择。
- 手机备份、虚拟 App 和关联浏览器共用业务状态和备注，修改后同步。
- 注册导入支持 `--` 和 `----` 两种分隔符，批量写入数据库，不再生成 `.processed.md` 文件。
- 更新注册运行组件，修复重置流程被中断后再次恢复的问题。
- 手机控制窗口登录 App Store 时，没填或清空验证码 URL 后，如需验证可手动输入验证码。

## 升级提示

升级前请先退出 RV，备份程序目录下的 `data` 文件夹。安装版覆盖安装和卸载都会保留该目录。便携版请在保留原有 `data` 的前提下更新程序文件。

使用注册功能的用户，更新后请在 RV 中重新准备并校验运行环境。本版附带的是为 Python 3.13 编译的运行资源。

## SHA-256

- `rv-0.2.0-preview.20261231-windows-x86_64-setup.exe`
  `4f6c36c296307ef719725857db3a6ae05be7a86570bad136286502e921cec0fc`
- `rv-0.2.0-preview.20261231-windows-x86_64.zip`
  `79ead08827836086490333383770abee850ffb3ce4ecea87c1c8ff813f21b105`
