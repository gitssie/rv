适用于 Windows 10 / 11 x64（Intel 或 AMD）。本预览版未签名。

- [**下载安装版 EXE**](https://github.com/gitssie/rv/releases/download/windows-v0.2.0-preview.20270101.3/rv-0.2.0-preview.20270101.3-windows-x86_64-setup.exe)，可选择安装目录。
- [**下载便携版 ZIP**](https://github.com/gitssie/rv/releases/download/windows-v0.2.0-preview.20270101.3/rv-0.2.0-preview.20270101.3-windows-x86_64.zip)，完整解压到可写目录后运行 `rv.exe`。

## 本次更新

- 修复在浏览器页面点击设备栏「＋」误开浏览器创建窗口的问题。两个「＋」分别新增设备和浏览器，Ctrl+N 仍按当前页面新建。
- 设备菜单中的编辑和复制始终作用于所点的设备。表单里的保存、取消按钮也能在输入框占用快捷键时正常响应。
- 启动联网遇到短暂断连或丢包时会自动重试，整个联网检查最多等待 30 秒。

## 升级

退出 RV，先备份原程序目录下的 `data` 文件夹。安装版请选择原目录覆盖安装。升级和卸载均保留 `data`。便携版更新时请保留原有 `data` 文件夹。

如使用注册功能，请在更新后重新准备并校验环境。本版随附 Python 3.13 编译的运行资源。

GitHub 自动生成的两个 Source code 压缩包只含发布说明和校验值。

## SHA-256

- `rv-0.2.0-preview.20270101.3-windows-x86_64-setup.exe`

  `f51cc54f38eeced0b33a4a122cc8b08bab633458c850c9beacb70bc064b78919`
- `rv-0.2.0-preview.20270101.3-windows-x86_64.zip`

  `45e53b7bf4a07bdd917455e05d8e977fab352018bb199adef1bf310fb167a1de`
