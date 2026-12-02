---
name: deployment
description: 指导如何编译、打包与部署 NexDesk（nex-server 服务端、nex-host 被控服务、Flutter + nex-ffi 跨平台客户端）。
---

# NexDesk 部署规范与流程

NexDesk 包含服务端、系统级被控服务与跨平台客户端：

## 1. Rust 核心与服务端编译
在工作区根目录执行：
```powershell
cargo build --release --workspace
```
编译产物位于 `target/release/`：
* `nex-server` / `nex-server.exe`（部署在公网 Linux/Windows 服务器）
* `nex-host.exe`（Windows 系统级被控服务）
* `nex-ffi.dll` / `libnex_ffi.so`（供 Flutter 客户端调用的 Rust 核心库）

---

## 2. 服务端部署（`nex-server`）
部署在拥有**公网固定 IP** 的云服务器（推荐 Linux）：
1. **开放防火墙端口**：
   * `21115`（TCP）：信令注册与设备在线状态维护。
   * `21117`（TCP/UDP）：STUN 探测与对称 NAT 下的 Relay 中继转发。
2. **直接运行或进程守护**：
   * Linux 可直接运行 `./target/release/nex-server`，生产环境建议使用 `systemd` 托管（配置 `Restart=always`）。

---

## 3. 跨平台客户端打包（`app/` + `nex-ffi`）
在 `app/` 目录下使用 Flutter 构建各平台安装包：
* **生成 FFI 绑定**（需先 `cargo install flutter_rust_bridge_codegen`）：
  ```powershell
  cd app
  flutter_rust_bridge_codegen generate
  ```
* **Windows**：`flutter build windows --release`
* **Android**：`flutter build apk --release`（需配合 `cargo-ndk` 编译 `aarch64-linux-android` 的 `libnex_ffi.so`）
* **macOS / iOS**：需在 Mac 环境下执行 `flutter build macos` / `flutter build ios`。
