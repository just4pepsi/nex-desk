# NexDesk 架构设计方案（Windows ↔ Windows 低延迟远程桌面 / 远程游戏）

> 本方案聚焦 **首期 Windows ↔ Windows** 场景，深度参考开源项目 [RustDesk](https://github.com/rustdesk/rustdesk) 的核心工程实践，并针对**UU远程级低延迟游戏/桌面场景**与**纯 Rust 原生无 WebView 客户端**进行架构选型与优化。

---

## 1. 对标 RustDesk：核心设计借鉴与演进

RustDesk 在 GitHub 上的成功验证了 Rust 在远程桌面领域的工程可行性，但两者定位略有差异（RustDesk 偏通用远控，NexDesk 偏低延迟游戏与高帧率桌面）。下表总结了借鉴点与针对性演进：

| 模块 | RustDesk 实现方式 | NexDesk 借鉴与优化方向 |
| :--- | :--- | :--- |
| **工程结构** | 主 crate + `libs/scrap`（采集）+ `libs/hbb_common`（协议/加密/网络） | 采用标准 Cargo Workspace 拆分 `nex-core` / `nex-capture` / `nex-codec` / `nex-net` / `nex-input` 等独立 crate，编译更快、边界更清晰。 |
| **屏幕采集** | `libs/scrap`：Windows 首选 **DXGI Desktop Duplication**，GDI 兜底；`video_service.rs` 中做帧差异检测（`would_block_if_equal`） | 同样首选 **DXGI Desktop Duplication**（`windows` crate），辅以 **WGC (Windows.Graphics.Capture)** 兼容部分全屏/无边框窗口；支持空帧跳过以节省编码算力。 |
| **硬编与零拷贝** | `scrap` 通过 `hwcodec` / `vram` feature 接入硬件编码，减少显存回传 CPU | **默认强制 GPU 零拷贝管线**：DXGI `ID3D11Texture2D` 直接送入 NVENC/QSV/AMF 或 MediaFoundation 硬件编码器，规避 2K/4K 下的 CPU Readback 瓶颈。 |
| **网络与穿透** | `rendezvous_mediator.rs` 对接自建信令/中继（`hbbs` + `hbbr`），UDP/TCP 打洞 + NaCl 端到端加密 | 采用 **`quinn` (QUIC) + UDP Datagram**：控制流走 QUIC Stream（无队头阻塞），音视频走不可靠 QUIC Datagram + FEC/关键帧请求，TLS 1.3 原生加密。 |
| **系统权限与锁屏** | Windows Service（`NT AUTHORITY\SYSTEM`）+ `src/ipc.rs` 本地 IPC 与用户态 GUI 通信 | 沿用 **Service + Agent 进程分离架构**：SYSTEM 服务负责监控活动桌面 Session，拉起采集/注入进程，完整支持 **UAC 弹窗与锁屏界面**。 |
| **客户端 UI** | Flutter（通过 FFI 调用 Rust 核心） | **Flutter + `flutter_rust_bridge`（`app/` + `nex-ffi`）**：一套 Dart UI 代码覆盖 Windows / Android / macOS / iOS；视频帧通过 `Texture` / `SurfaceTexture` 零拷贝上屏。 |

---

## 2. 总体系统架构

```mermaid
flowchart TB
    subgraph Server["服务端 (nex-server)"]
        SIG["信令与认证服务<br/>(WebSocket / Ed25519 / JWT)"]
        STUN["STUN / 打洞协调<br/>(参考 RustDesk hbbs)"]
        RELAY["Relay 中继服务<br/>(参考 RustDesk hbbr)"]
    end

    subgraph Host["被控端 (nex-host)"]
        SVC["Windows Service (SYSTEM)<br/>会话管理 / 锁屏与 UAC 穿透"]
        CAP["nex-capture<br/>DXGI / WGC + WASAPI Loopback"]
        ENC["nex-codec<br/>NVENC / QSV / AMF + Opus"]
        INJ["nex-input<br/>SendInput / ViGEm 虚拟手柄"]
        SVC <-->|"Named Pipe IPC"| CAP
        CAP -->|"ID3D11Texture2D 零拷贝"| ENC
    end

    subgraph Client["控制端 (nex-client)"]
        UI["原生无 WebView UI<br/>egui(eframe) / iced"]
        DEC["nex-codec<br/>D3D11VA 硬解 + Opus 解码"]
        REN["wgpu 渲染管线<br/>NV12 -> RGB Shader"]
        INP["输入捕获<br/>绝对/相对鼠标(Pointer Lock) + 键盘"]
        DEC --> REN
        REN --> UI
    end

    Host <-->|"信令 / 打洞地址交换"| SIG
    Client <-->|"信令 / 打洞地址交换"| SIG
    Host <-->|"P2P: QUIC Streams + Datagrams"| Client
    Host -.->|"对称 NAT 兜底"| RELAY
    Client -.->|"对称 NAT 兜底"| RELAY
```

---

## 3. 核心子系统详细设计（Windows ↔ Windows）

### 3.1 采集与零拷贝编码管线（`nex-capture` + `nex-codec`）
1. **画面采集**：
   * 使用 `windows` crate 调用 `IDXGIOutputDuplication::AcquireNextFrame`。
   * 静止桌面优化（借鉴 RustDesk）：当 `DirtyRects` 与 `MoveRects` 为空或帧未变化时，跳过编码并维持低频保活，降低空闲功耗。
   * 兼容模式：针对部分开启独占全屏或 HDR 的游戏，提供 WGC (`GraphicsCaptureItem`) 作为可切换后端。
2. **音频采集**：
   * 通过 **WASAPI Loopback** 捕获系统输出音频（48kHz, Stereo），按 20ms 分片送入 **Opus** 编码，客户端通过 `cpal` 播放。
3. **编解码策略**：
   * 首期建议基于 **`ffmpeg-next`**（开启 `h264_nvenc` / `hevc_nvenc` / `h264_qsv` / `h264_amf` 与 `d3d11va` 解码），软件编码（`libx264` / `openh264`）作为无硬编环境兜底；后续可替换为原生 MediaFoundation / NVENC SDK 以彻底消除外部 DLL。
   * **VideoQoS 自适应码率**（借鉴 RustDesk `VideoQoS`）：根据对端反馈的丢包率、RTT 与解码耗时，动态调整目标码率、帧率（60/120fps）及请求 IDR 关键帧。

### 3.2 传输协议与 NAT 穿透（`nex-net` + `nex-server`）
1. **双通道设计（基于 `quinn`）**：
   * **可靠控制通道（QUIC Streams）**：键鼠输入、分辨率切换、剪贴板、文件传输、QoS 统计。不同功能走独立 Stream，彻底避免队头阻塞。
   * **低延迟媒体通道（QUIC Datagrams, RFC 9221）**：视频帧分片 + 音频包走不可靠 Datagram 发送，配合简单的 **FEC（前向纠错）** 与 **丢包请求 IDR 帧** 机制，保证画面不因重传卡顿。
2. **打洞与中继流程（参考 `rendezvous_mediator`）**：
   * 被控端与控制端长连 `nex-server` 信令节点，交换公网映射地址（STUN）与内网候选地址。
   * 双方在同一个本地 UDP Socket 上并发向对方候选地址发送打洞探测包；打洞成功后直接复用该 Socket 建立 QUIC 连接。
   * 若探测超时（如对称型 NAT），立即切换至 `nex-server` 的 Relay 端口进行加密数据转发。

### 3.3 跨平台客户端（`app/` + `nex-ffi`）
采用 **Flutter + `flutter_rust_bridge`** 架构，一套 UI 代码覆盖 Windows、Android、macOS、iOS：
* **UI 层（`app/`）**：Flutter Material 3 实现仿 UU 远程风格界面（本设备 9 位 ID、临时验证码、远控伙伴设备、触控/键鼠映射）。
* **FFI 桥接层（`nex-ffi`）**：将 `nex-core` / `nex-net` 编译为桌面端动态库（`.dll` / `.dylib`）与移动端动态库（Android `.so` / iOS `.a`），通过 `flutter_rust_bridge` 暴露异步接口与状态流。
* **低延迟视频渲染**：使用 Flutter `Texture` 组件，Android 端对接 `SurfaceTexture` + `MediaCodec` 硬件解码，Windows 端对接原生纹理共享，避免视频帧在 Dart 层来回拷贝。

### 3.4 Windows Service 与输入注入（`nex-host` + `nex-input`）
* **为什么必须有 Windows Service**（参考 RustDesk `NT AUTHORITY\SYSTEM` 方案）：
  * 普通用户进程在遇到 **UAC 提权弹窗**、**Ctrl+Alt+Del** 或 **Windows 锁屏（Winlogon 桌面）** 时，DXGI 会返回 `DXGI_ERROR_ACCESS_LOST`，且 `SendInput` 会被 UIPI 安全机制拦截。
* **落地架构**：
  * `nex-host` 注册为 Windows Service，以 `SYSTEM` 权限常驻后台。
  * 通过 `WTSGetActiveConsoleSessionId` 监听当前控制台会话变化，在对应 Session（含 Winlogon）通过 `CreateProcessAsUser` 拉起采集/注入 Worker，并通过 **Named Pipe（命名管道）** 与托盘 GUI 通信。
* **输入注入**：
  * 桌面与常规控制：Windows `SendInput` API（支持扫描码 ScanCode，兼容大部分游戏按键）。
  * 手柄扩展（Phase 3）：通过 **ViGEmBus** 驱动虚拟 Xbox 360 / DualShock 4 手柄，满足远程手柄游戏需求。

---

## 4. Cargo Workspace 目录结构

```text
nex-desk/
├── Cargo.toml                  # Workspace 根配置
├── ARCHITECTURE.md             # 本架构方案文档
└── crates/
    ├── nex-core/               # 公共协议定义(bincode/prost)、信令消息、Ed25519设备认证、错误类型
    ├── nex-capture/            # Windows DXGI / WGC 屏幕采集 + WASAPI 音频采集
    ├── nex-codec/              # 视频(NVENC/QSV/AMF/x264)与音频(Opus)编解码封装
    ├── nex-net/                # STUN 打洞、QUIC(Streams + Datagrams)传输、QoS 自适应码率
    ├── nex-input/              # Windows 键鼠捕获(RawInput)与注入(SendInput / ViGEm)
    ├── nex-host/               # 被控端程序（Windows Service + 采集编码主循环 + IPC）
    ├── nex-client/             # 控制端程序（egui/iced 原生 UI + wgpu 渲染 + 输入捕获）
    └── nex-server/             # 服务端（信令 WebSocket + STUN + Relay 转发）
```

---

## 5. 分阶段实施路线图

| 阶段 | 目标 | 核心交付物 |
| :--- | :--- | :--- |
| **Phase 1：局域网直连 MVP** | 跑通端到端采集→编码→传输→渲染→键鼠控制闭环 | Workspace 骨架、DXGI 抓屏、H.264 编解码、QUIC 局域网直连、`egui + wgpu` 原生客户端、基础键鼠注入 |
| **Phase 2：公网穿透与音视频增强** | 具备跨网可用性与低延迟抗抖动能力 | `nex-server`（信令/STUN/Relay）、UDP 打洞、WASAPI + Opus 声音同步、QUIC Datagram + VideoQoS 动态码率 |
| **Phase 3：游戏特性与系统级完善** | 达到 UU远程级可用度 | Windows Service 锁屏/UAC 穿透、Raw Input 相对鼠标模式、ViGEm 虚拟手柄、多显示器切换、剪贴板/文件传输 |
