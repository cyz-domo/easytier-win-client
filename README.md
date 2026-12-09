# EasyTier for Windows

<div align="center">
  <img src="app-icon.png" width="110" alt="EasyTier Logo" />
  <p><strong>简单、轻量、去中心化的全网状 Mesh 虚拟局域网客户端（Windows 版）</strong></p>
  <p>把散落在家里、办公室、云服务器上的 Windows PC 与设备拉进同一个虚拟局域网，互访就像插在同一台交换机上。</p>
  <p>
    <img src="https://github.com/cyz-domo/easytier-win-client/actions/workflows/check.yml/badge.svg?branch=main" alt="Check" />
    <img src="https://img.shields.io/github/v/release/cyz-domo/easytier-win-client" alt="Release" />
    <img src="https://img.shields.io/badge/platform-Windows%2010%2F11-0078D6" alt="Platform" />
    <img src="https://img.shields.io/badge/license-MIT-blue" alt="License" />
  </p>
  <p>
    <a href="#-核心特性">核心特性</a> ·
    <a href="#-系统要求与安装">安装使用</a> ·
    <a href="#-快速上手">快速上手</a> ·
    <a href="#-架构设计">架构设计</a> ·
    <a href="#-构建与开发">构建与开发</a> ·
    <a href="#-macos-客户端特性对标">特性对标</a> ·
    <a href="#-常见问题">常见问题</a> ·
    <a href="#-文档导航">文档导航</a>
  </p>
</div>

---

## 🌟 核心特性

- **原生桌面界面**：基于 `egui` / `eframe` 直接绘制，无 WebView2、无内嵌浏览器，启动快、常驻内存低；支持中英文双语切换与浅色/深色/跟随系统主题。
- **可视化多网络管理**：支持独立创建、配置、切换和管理多个虚拟网络，配置与状态独立隔离。
- **系统服务模式 (Windows Service)**：集成 `EasyTierService` 后台常驻，电脑开机自启、无人值守运行，即使关闭客户端主窗口，网络依然稳定在线。
- **七页状态看板**：
  - **状态**：当前网络的虚拟 IP、连接阶段与关键指标。
  - **流量**：实时速率与累计流量统计（跨界面重启自动延续）。
  - **成员 (Peers)**：在线节点、P2P 直连/中继路径、延迟毫秒数、隧道协议（TCP/UDP/QUIC/FakeTCP），支持自定义显示列。
  - **路由 (Routes)**：整网路由代价与跃点。
  - **配置**：表单与 TOML 双向互通，支持从剪贴板导入与复制。
  - **日志**：实时日志查看，支持选中复制。
  - **设置**：内核在线升级与版本切换、客户端自更新、本地代理检测（支持 Clash/v2rayN 等）、开机自启等。
- **应用内自更新与内核热升级**：客户端支持检查更新、SHA-256 校验与无感原地替换重启；支持在线拉取与切换 EasyTier 内核版本，替换期间自动停止并在完成后恢复运行中的网络。
- **TOML 原生互通**：表单界面与标准 TOML 配置文件无缝双向互通，一键导入、导出、复制到剪贴板，格式与官方命令行及 [easytier-macos](https://github.com/socoldkiller/easytier-macos) 完全兼容。
- **公共节点选择器**：内置 EasyTier 官方公共节点，并自动拉取公共节点列表（在线状态、延迟、可用率），一键选用。
- **安全隔离与服务自愈**：命名管道（`\\.\pipe\EasyTierService`）启用 SDDL 访问控制与进程 Token 校验；后台服务内置看门狗巡检，内核异常退出会自动拉起，服务重启时优先接管仍存活的内核；多会话共存时自动识别活跃客户端，避免单端退出误关共享网络。
- **系统托盘集成**：主窗口关闭即释放图形资源，轻量 `--tray` 托盘助手继续常驻，支持快捷启停当前网络、唤起界面或彻底退出。

---

## 💻 系统要求与安装

### 系统要求
- Windows 10 (1809+) 或 Windows 11
- 架构：`x86_64` (Intel/AMD) 或 `aarch64` (ARM64)
- 无需额外运行库：客户端为原生程序，**不再依赖 WebView2**；`easytier-service` 与 `easytier-core` 随安装包提供。

### 安装与版本选择

前往 **[Releases](https://github.com/cyz-domo/easytier-win-client/releases)** 下载正式版本，或在 [Native UI Package](https://github.com/cyz-domo/easytier-win-client/actions/workflows/native-ui-package.yml) 工作流的运行记录中获取构建产物：

| 版本文件 | 推荐场景 | 说明 |
| :--- | :--- | :--- |
| **`EasyTier-Native-<版本>-x64-setup.exe`** | 绝大多数用户（首选） | 标准安装包，注册并托管 `EasyTierService` 后台服务，支持开机自启。 |
| **`EasyTier-Native-<版本>-arm64-setup.exe`** | Windows on ARM 设备 | ARM64 架构安装包，功能与 x64 版一致。 |
| **`easytier-native-ui_<arch>_portable.zip`** | 已安装过本客户端的机器 | 绿色包，内含 UI、服务端与内核文件；**不注册服务**，UI 依赖机器上已注册的 `EasyTierService`，适合替换文件或便携维护。 |

> **从旧版升级**：上一代 Tauri / WebView2 客户端已归档在 `backup/main-tauri-0.1.5` 分支与历史 Releases。安装新包前请先用旧版卸载程序卸载，安装程序会停止并重建 `EasyTierService`，避免新旧客户端并存。

---

## 🚀 快速上手

1. 下载并运行安装包（需要管理员权限），完成安装后启动 **EasyTier 原生客户端**。
2. 首次启动会自动检测后台服务；若服务未运行，界面会尝试直接启动，权限不足时提示管理员授权。
3. 在「配置」页填写**网络名称**与**网络密码**（所有设备必须完全一致），或直接从剪贴板导入 TOML 配置。
4. 选择节点：可直接使用官方公共节点，或通过公共节点选择器挑选在线、低延迟的中继节点。
5. 保存并启动网络，在「状态」页确认已获取虚拟 IP；其他设备加入同一网络后，即可在「成员」页看到对方并互相访问。
6. 关闭窗口不会断网，也不会让界面常驻占用内存：窗口关闭即退出界面进程，网络由后台服务维持，托盘助手（同一程序的轻量 `--tray` 角色）继续提供入口；需要彻底退出时使用托盘的「退出」。

---

## 🏗️ 架构设计

```text
egui 界面 easytier-native-ui.exe (eframe / glow)
        │  关闭窗口即退出，释放字体、纹理与 GL 内存
        │
托盘助手 (同一 exe 的 --tray 角色，无 eframe，常驻)
        │
        │ Named Pipe (\\.\pipe\EasyTierService，ACL 受限)
        ▼
easytier-service.exe (Windows Service，SYSTEM 权限，开机自启)
        │
        │ 进程管理与日志采集
        ▼
easytier-core.exe
(Wintun.dll / WinDivert64.sys / Packet.dll)
```

- **界面层**：原生 Rust 桌面程序，直接与命名管道通信，无前端运行时与 Tauri IPC 层；托盘由同一可执行文件的轻量 `--tray` 角色提供，主界面关闭后仅保留数 MB 的托盘助手。
- **服务层**：`easytier-service` 以 Windows 服务身份常驻，统一管理一个或多个 `easytier-core` 实例，并向 UI 暴露状态、日志与配置同步接口。
- **内核层**：EasyTier 官方内核，负责实际组网、加密与流量转发。

更早期的架构审计与演进记录请参阅：[docs/architecture-audit-and-roadmap.md](docs/architecture-audit-and-roadmap.md)。

---

## 🛠️ 构建与开发

### 通过 GitHub Actions（推荐）

| 工作流 | 触发方式 | 产出 |
| :--- | :--- | :--- |
| [**Native UI + Service (Fast)**](https://github.com/cyz-domo/easytier-win-client/actions/workflows/native-ui.yml) | 手动 `Run workflow` | **快速构建/热更发版（推荐）**：并行编译 UI 与 `easytier-service`，跳过内核下载与 NSIS 压缩；可选架构（`x64`/`arm64`/`both`）、可选是否包含服务端、填 `release_tag` 自动生成 `latest-native.json` 并发布 Release 供应用内直接升级 |
| [**Native UI Package (Full Installer)**](https://github.com/cyz-domo/easytier-win-client/actions/workflows/native-ui-package.yml) | 手动 `Run workflow` | 完整发布包：UI + 服务端 + 内核 → NSIS 安装包与便携包（可选 `both`/`x64`/`arm64`）；填 `release_tag` 时自动发布 GitHub Release |
| [**Check**](https://github.com/cyz-domo/easytier-win-client/actions/workflows/check.yml) | `main` 推送 / PR | `src-tauri` 与服务端检查、`native-ui` 的 `cargo check`、旧前端编解码测试 |

日常迭代与线上热更新优先用 **Native UI + Service (Fast)**（跳过内核与 NSIS 打包且 UI/Service 并行编译，耗时显著缩短）；需要首次安装的 `.exe` 安装程序时再用 **Native UI Package (Full Installer)**。

### 本地构建

仅构建 `native-ui` 只需 Rust (MSVC，1.95+) 与 Visual Studio Build Tools；若需同时构建 `src-tauri`（`easytier-service`），还需 `protoc` 等 EasyTier 构建依赖：

```powershell
# 快速编译检查（不产出二进制）
cargo check --manifest-path native-ui/Cargo.toml --target x86_64-pc-windows-msvc --all-targets

# 仅构建原生 UI
cargo build --release --manifest-path native-ui/Cargo.toml --target x86_64-pc-windows-msvc

# 构建后台服务
cargo build --release --manifest-path src-tauri/Cargo.toml --bin easytier-service --target x86_64-pc-windows-msvc
```

旧版 Tauri 前端与完整本地打包脚本（`npm ci` / `scripts/build-release.ps1`）仍保留，仅供归档参考，详见 [docs/BUILD.md](docs/BUILD.md)。

### 仓库结构

```text
native-ui/          原生 egui 客户端（UI、托盘助手、自更新、NSIS 安装脚本）
src-tauri/          后台服务端（easytier-service），以及归档的旧 Tauri GUI（lib + bin）
core/ core-stage/   EasyTier 内核与运行时依赖（wintun / WinDivert / Packet）
scripts/            构建、监控与测试辅助脚本
docs/               设计、审计与构建文档
.github/workflows/  CI 检查与打包发布工作流
```

---

## 🍎 macOS 客户端特性对标

本项目在架构设计与体验交互上全面对标优秀同类实现 **[socoldkiller/easytier-macos](https://github.com/socoldkiller/easytier-macos)**：

| 能力模块 | macOS 客户端 (`easytier-macos`) | Windows 客户端 (`easytier-win-client`) | 规划进展 |
| :--- | :--- | :--- | :--- |
| **界面体系** | SwiftUI 原生窗口 | egui / eframe 原生窗口 | 已落地 |
| **后台模式** | launchd + Privileged Helper 守护进程 | Windows Service (`EasyTierService`) + SCM 调度 | 已落地 |
| **配置互通** | EasyTier 标准 TOML Document | 规范化双向 TOML 编解码器 + 剪贴板导入 | 已对齐 |
| **自愈恢复** | 笔记本睡眠唤醒网络自动恢复 | 服务看门狗 + 一键重启恢复 | 已落地 |
| **托盘速览** | 菜单栏常驻图标，点击弹出状态/IP面板 | 任务栏托盘图标，支持唤起/退出 | 已落地 |
| **流量监控** | 实时动态面积图 (Area Chart) | 累计与实时速率统计（支持跨重启延续） | 规划面积图 |
| **远程改名** | 双击设备列表直接 RPC 远端改名 | Remote RPC 配置编辑 | 规划中 |
| **公网发布** | HTTPS Ingress + Let's Encrypt 自动化证书 | 公共节点选择器 / 端口映射 | 部分落地 |

---

## ❓ 常见问题

**提示「后台服务未安装」怎么办？**
使用安装包重新安装（会自动注册 `EasyTierService`）。服务名为 `EasyTierService`，可在 `services.msc` 中查看状态。

**关闭客户端窗口后网络会断吗？**
不会。关闭主窗口仅退出界面进程以释放内存，后台服务 `EasyTierService` 与托盘助手会继续维持网络运行；若要彻底停止所有网络并退出后台服务，请右键托盘图标选择「退出」（若仍有其他活跃客户端连接，服务端会保持运行以避免误断）。

**启动网络成功，但「成员」页看不到其他设备？**
依次检查：网络名称与密码是否完全一致、所用公共节点是否在线、本机防火墙是否放行 EasyTier 流量。

**升级或彻底卸载要注意什么？**
升级请使用新安装包覆盖安装，它会先停止并重建服务；彻底卸载请在「应用和功能」中卸载，卸载程序会同时清理服务与内核残留。

**如何查看运行日志？**
界面「日志」页提供实时日志并支持选中复制，排查连接问题时可先看这里。

---

## 📚 文档导航

- **[架构思维导图、缺陷审计与演进方案](docs/architecture-audit-and-roadmap.md)**：Tauri 时期的系统全景思维导图、代码缺陷审计与长线规划，作为历史参考。
- **[Windows 客户端基础设计文档](docs/windows-client-design.md)**：初代客户端协议边界与运行时规划。
- **[本地构建与打包指南](docs/BUILD.md)**：VC-LTL、YY-Thunks 与 protoc 环境变量配置（旧版 Tauri 构建链）。

---

## 🙏 致谢

- [EasyTier](https://github.com/EasyTier/EasyTier)：去中心化组网内核。
- [easytier-macos](https://github.com/socoldkiller/easytier-macos)：交互与功能设计的对标参考。
- [Wintun](https://www.wintun.net/) 与 [WinDivert](https://github.com/basil00/WinDivert)：虚拟网卡与流量处理驱动。

---

## 📄 开源许可

本项目遵循 MIT 许可证开源。EasyTier 核心及相关第三方驱动依赖遵循各自的开源许可证。