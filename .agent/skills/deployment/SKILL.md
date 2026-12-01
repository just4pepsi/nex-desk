---
name: deployment
description: 指导如何编译、打包与部署 NexDesk（nex-server 服务端、nex-host 被控端、nex-client 控制端）。
---

# NexDesk 部署规范与流程

NexDesk 最终包含 3 个独立的可执行产物，按角色分别部署：

## 1. Release 编译
在工作区根目录执行：
```powershell
cargo build --release --workspace
```
编译产物位于 `target/release/`：
* `nex-server.exe`（或交叉编译为 Linux 二进制 `nex-server`）
* `nex-host.exe`
* `nex-client.exe`

---

## 2. 服务端部署（`nex-server`）
部署在拥有**公网固定 IP** 的云服务器（推荐 Linux 或 Windows Server）：
1. **开放防火墙端口**：
   * `21115`（TCP/WebSocket）：信令注册与设备在线状态维护。
   * `21117`（UDP/TCP）：STUN 探测与对称 NAT 下的 Relay 中继转发。
2. **进程守护**：
   * Linux 建议使用 `systemd` 托管 `nex-server`（配置 `Restart=always`）。
   * Windows Server 可使用 `sc.exe` 或 NSSM 注册为系统服务。
3. **TLS 证书**：生产环境为信令与 QUIC 通道配置有效证书或自签固定公钥指纹（Pinning）。

---

## 3. 被控端部署（`nex-host`）
部署在需要被远程控制的 Windows 电脑上：
1. **开发/个人临时使用**：直接运行 `nex-host.exe`，首次启动时允许 Windows 防火墙放行其 UDP 端口（用于 P2P 打洞）。
2. **生产级无人值守（支持锁屏/UAC 穿透）**：
   * 以管理员身份将 `nex-host.exe` 注册为 **Windows Service**（`NT AUTHORITY\SYSTEM` 权限），实现开机自启与锁屏界面采集。
   * 若启用了虚拟手柄功能，被控端需预先安装 **ViGEmBus** 驱动。

---

## 4. 控制端部署（`nex-client`）
部署在本地操作电脑上：
1. **绿色免安装**：`nex-client.exe` 基于纯 Rust 原生界面（`egui` + `wgpu`），**无 WebView / 浏览器运行时依赖**，可直接单文件分发。
2. **编解码动态库**：若后续 `nex-codec` 采用动态链接的 FFmpeg，打包时需将对应的 FFmpeg `.dll` 与 `nex-client.exe` / `nex-host.exe` 放在同一目录下；若采用 Windows 原生 MediaFoundation 或静态编译，则无需额外 DLL。
