---
name: deployment
description: 指导如何编译、打包与部署 NexDesk（nex-server 服务端、nex-host 被控服务、Flutter + nex-ffi 跨平台客户端）。
---

# NexDesk 各平台开发与部署指南

NexDesk 采用 **Rust 核心引擎（`nex-ffi`）+ Flutter 跨平台界面（`app/`）+ Rust 服务端（`nex-server`）** 架构，客户端为**控制端与被控端一体**。

---

## 一、公共前置：修改 Rust 接口后生成 FFI 绑定

每当修改 `crates/nex-ffi/src/api.rs` 中的公开函数或结构体时，需在 `app/` 目录下重新生成 Dart ↔ Rust 绑定代码：

```powershell
cd app
flutter_rust_bridge_codegen generate
```

> 若提示缺少 `flutter_rust_bridge_codegen`，先执行 `cargo install flutter_rust_bridge_codegen`。

---

## 二、服务端开发与部署（`nex-server`）

服务端负责设备信令注册（`21115`）与 NAT 穿透/中继转发（`21117`），客户端通过 `crates/nex-ffi/config/server.toml` 内置连接服务端地址。

1. **本地开发调试**：
   ```powershell
   cargo run -p nex-server
   ```
2. **Linux 生产部署**：
   - 在服务器或交叉编译出 `nex-server`：
     ```bash
     cargo build --release -p nex-server
     ```
   - 放行云服务器安全组与系统防火墙端口：
     - **TCP `21115`**：信令注册与设备在线状态维护
     - **TCP/UDP `21117`**：Relay 中继转发
   - 启动运行（建议使用 `systemd` 托管并配置 `Restart=always`）：
     ```bash
     ./target/release/nex-server
     ```

---

## 三、Windows 客户端开发与部署

### 1. 环境要求
- Visual Studio 2022（勾选 **使用 C++ 的桌面开发**，包含 MSVC、CMake、Windows SDK）
- Rust 工具链 + Flutter SDK

### 2. 本地开发调试
```powershell
# 1. 编译 Windows 动态库并放到 Debug 运行目录
cargo build -p nex-ffi --release
copy target\release\nex_ffi.dll app\build\windows\x64\runner\Debug\

# 2. 启动 Flutter 桌面端（支持 r 热重载 / R 热重启）
cd app
flutter run -d windows
```

### 3. 正式打包发布
```powershell
cd app
flutter build windows --release
```
- 产物目录：`app\build\windows\x64\runner\Release\`
- **注意**：确保 `nex_ffi.dll` 与 `nex_desk_app.exe` 位于同一目录下，分发时打包整个 `Release\` 文件夹。

---

## 四、Android 客户端开发与部署

### 1. 环境要求
- Android Studio（在 **SDK Manager → SDK Tools** 中安装 **NDK (Side by side)**）
- 配置环境变量 `ANDROID_NDK_HOME`（指向 `...\Android\Sdk\ndk\<版本号>`）
- 安装交叉编译工具与目标：
  ```powershell
  cargo install cargo-ndk
  rustup target add aarch64-linux-android
  ```

### 2. 编译 Rust 动态库（`.so`）
在项目根目录执行：
```powershell
cargo ndk -t arm64-v8a -o app/android/app/src/main/jniLibs build --release -p nex-ffi
```

### 3. 真机调试与打包 APK
```powershell
cd app
# 连接手机（开启 USB 调试）直接运行
flutter run

# 或打 Release APK 安装包
flutter build apk --release
```
- APK 产物路径：`app\build\outputs\flutter-apk\app-release.apk`

---

## 五、macOS / iOS（需在 Mac 环境下）
- 编译对应架构的 `nex-ffi` 动态库后，在 `app/` 下执行 `flutter build macos --release` 或 `flutter build ios --release`。
