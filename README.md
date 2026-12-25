# 江西理工大学校园网连接工具（Rust 重写分支）

适用于江西理工大学校园网，提供 Windows（Rust 原生版）和 Android 两个版本。

Windows 版默认绕过系统代理直连校园网；若开启 TUN / VPN 全局代理仍可能影响连接。

## 下载

- 蓝奏云下载：<https://wwamb.lanzoul.com/b01i61kqyd>（密码：`c80v`）

## Windows（Rust 版）

基于 Rust 与 `eframe` / `egui` 重写的原生桌面端，支持有线和 `JXUST-WLAN` 无线接入、自动认证、注销、开机启动及多账号切换。每个账号记住自己的运营商（校园网、电信、移动、联通），账号和密码沿用 `%LOCALAPPDATA%\CampusWLANTool\profiles.dat` 路径及 Windows DPAPI 加密格式，直接兼容旧版已保存的配置。

- **原生高 DPI 界面**：矢量渲染 + Windows 微软雅黑字体，支持任意缩放比例无模糊。
- **绕过系统代理**：内置基于原生 TCP Socket 的直连 HTTP/1.1 客户端，不读取环境变量或系统代理，并支持绑定物理网卡源 IPv4 与 `IP_UNICAST_IF`。
- **网页 JSON 原始结果**：认证与注销均直接输出校园网接口 JSON 返回的 `msg` / `message`，支持 UTF-8 / GB18030 自动解码。

在已安装 Rust 工具链的 Windows 上运行：

```powershell
cargo test
cargo build --release
```

本机也可通过脚本复用本地便携工具链直接编译测试并输出 `dist/CampusWLAN.exe`：

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\build.ps1
```

## Android

用 Android Studio 打开 `android-app`。项目需要 Android SDK 36，生成的应用支持 Android 9 及以上版本。安装方法和功能说明见 [安卓版文档](android-app/README.md)。

## 许可

本项目采用 [PolyForm Noncommercial License 1.0.0](LICENSE)。除许可明确允许的情形外，商用须另行取得权利人授权。
