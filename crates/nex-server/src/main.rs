//! `nex-server` 公网信令与中继服务端：
//! - 信令服务（默认 0.0.0.0:21115）：负责设备注册、公网地址探测、NAT 打洞候选地址交换与中继会话分配。
//! - 中继服务（默认 0.0.0.0:21117）：当 P2P 打洞失败时，按 `session_id` 配对两端并提供双向流中继转发。

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use nex_core::{ServerConfig, SignalingMessage};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, RwLock};
use tracing::{info, warn};

/// 在线设备条目。
#[derive(Clone)]
struct PeerEntry {
    /// 服务端观测到的设备公网地址。
    public_addr: SocketAddr,
    /// 设备上报的局域网候选地址列表。
    local_addrs: Vec<SocketAddr>,
    /// 向该设备推送信令消息的通道。
    tx: mpsc::UnboundedSender<SignalingMessage>,
}

/// 服务端全局共享状态。
struct ServerState {
    /// 在线设备表：`device_id -> PeerEntry`。
    peers: RwLock<HashMap<String, PeerEntry>>,
    /// 等待配对的中继连接：`session_id -> 先到达一端的 TcpStream`。
    relay_waiters: RwLock<HashMap<u64, TcpStream>>,
    /// 递增的中继会话 ID 生成器。
    next_session_id: AtomicU64,
    /// 对外通告的中继服务地址（默认与监听地址一致）。
    relay_addr: SocketAddr,
}

#[tokio::main]
async fn main() -> nex_core::Result<()> {
    // 初始化日志订阅器（默认 info 级别，可通过 RUST_LOG 环境变量覆盖）
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let config = ServerConfig::default();

    let state = Arc::new(ServerState {
        peers: RwLock::new(HashMap::new()),
        relay_waiters: RwLock::new(HashMap::new()),
        next_session_id: AtomicU64::new(1),
        relay_addr: config.relay_addr,
    });

    let sig_listener = TcpListener::bind(config.signaling_addr).await?;
    let relay_listener = TcpListener::bind(config.relay_addr).await?;

    info!(
        signaling = %config.signaling_addr,
        relay = %config.relay_addr,
        "nex-server 已启动，等待设备注册与中继连接"
    );

    let sig_state = Arc::clone(&state);
    let sig_task = tokio::spawn(async move {
        loop {
            match sig_listener.accept().await {
                Ok((stream, peer_addr)) => {
                    let st = Arc::clone(&sig_state);
                    tokio::spawn(async move {
                        if let Err(e) = handle_signaling_conn(stream, peer_addr, st).await {
                            warn!(%peer_addr, error = %e, "信令连接异常结束");
                        }
                    });
                }
                Err(e) => warn!(error = %e, "信令端口 accept 失败"),
            }
        }
    });

    let relay_state = Arc::clone(&state);
    let relay_task = tokio::spawn(async move {
        loop {
            match relay_listener.accept().await {
                Ok((stream, peer_addr)) => {
                    let st = Arc::clone(&relay_state);
                    tokio::spawn(async move {
                        if let Err(e) = handle_relay_conn(stream, peer_addr, st).await {
                            warn!(%peer_addr, error = %e, "中继连接异常结束");
                        }
                    });
                }
                Err(e) => warn!(error = %e, "中继端口 accept 失败"),
            }
        }
    });

    let _ = tokio::join!(sig_task, relay_task);
    Ok(())
}

/// 处理单个设备的 TCP 信令长连接。
async fn handle_signaling_conn(
    stream: TcpStream,
    peer_addr: SocketAddr,
    state: Arc<ServerState>,
) -> nex_core::Result<()> {
    let (mut reader, mut writer) = stream.into_split();
    let (tx, mut rx) = mpsc::unbounded_channel::<SignalingMessage>();
    let mut registered_id: Option<String> = None;

    // 独立写任务：将通道中的信令消息编码并发送给对端
    let write_task = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if send_signaling_msg(&mut writer, &msg).await.is_err() {
                break;
            }
        }
    });

    // 读循环：接收设备发来的信令请求
    loop {
        let msg = match recv_signaling_msg(&mut reader).await {
            Ok(m) => m,
            Err(_) => break,
        };

        match msg {
            SignalingMessage::Register {
                device_id,
                local_addrs,
            } => {
                info!(%device_id, %peer_addr, ?local_addrs, "设备注册上线");
                let entry = PeerEntry {
                    public_addr: peer_addr,
                    local_addrs,
                    tx: tx.clone(),
                };
                state.peers.write().await.insert(device_id.clone(), entry);
                registered_id = Some(device_id);

                let _ = tx.send(SignalingMessage::RegisterAck {
                    public_addr: peer_addr,
                });
            }
            SignalingMessage::PunchRequest { from_id, target_id } => {
                let peers = state.peers.read().await;
                let from_entry = peers.get(&from_id).cloned();
                let target_entry = peers.get(&target_id).cloned();
                drop(peers);

                match (from_entry, target_entry) {
                    (Some(from), Some(target)) => {
                        // 1. 交换双方的公网地址与局域网候选地址，供 P2P 打洞尝试
                        let mut from_candidates = vec![from.public_addr];
                        from_candidates.extend(from.local_addrs.iter().copied());

                        let mut target_candidates = vec![target.public_addr];
                        target_candidates.extend(target.local_addrs.iter().copied());

                        let _ = target.tx.send(SignalingMessage::PunchCandidates {
                            peer_id: from_id.clone(),
                            candidates: from_candidates,
                        });
                        let _ = from.tx.send(SignalingMessage::PunchCandidates {
                            peer_id: target_id.clone(),
                            candidates: target_candidates,
                        });

                        // 2. 同时预分配中继会话 ID，便于打洞超时后立即回落到中继
                        let session_id = state.next_session_id.fetch_add(1, Ordering::Relaxed);
                        let fallback = SignalingMessage::RelayFallback {
                            session_id,
                            relay_addr: state.relay_addr,
                        };
                        let _ = from.tx.send(fallback.clone());
                        let _ = target.tx.send(fallback);

                        info!(%from_id, %target_id, session_id, "已下发打洞候选与中继兜底会话");
                    }
                    _ => {
                        warn!(%from_id, %target_id, "打洞请求失败：目标设备不在线");
                    }
                }
            }
            _ => {}
        }
    }

    // 连接断开时清理在线设备记录
    if let Some(id) = registered_id {
        state.peers.write().await.remove(&id);
        info!(device_id = %id, "设备已离线");
    }
    write_task.abort();
    Ok(())
}

/// 处理中继连接：读取前 8 字节 `session_id`（小端 u64），配对后双向转发数据。
async fn handle_relay_conn(
    mut stream: TcpStream,
    peer_addr: SocketAddr,
    state: Arc<ServerState>,
) -> nex_core::Result<()> {
    let session_id = stream.read_u64_le().await?;
    let peer_stream = state.relay_waiters.write().await.remove(&session_id);

    match peer_stream {
        Some(mut other) => {
            info!(session_id, %peer_addr, "中继会话配对成功，开始双向转发");
            let _ = tokio::io::copy_bidirectional(&mut stream, &mut other).await;
            info!(session_id, "中继会话转发结束");
        }
        None => {
            info!(session_id, %peer_addr, "中继端已就绪，等待对端加入");
            state.relay_waiters.write().await.insert(session_id, stream);
        }
    }

    Ok(())
}

/// 发送带 4 字节小端长度前缀的 `SignalingMessage`。
async fn send_signaling_msg<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    msg: &SignalingMessage,
) -> nex_core::Result<()> {
    let payload = bincode::serialize(msg)?;
    let len = payload.len() as u32;
    writer.write_all(&len.to_le_bytes()).await?;
    writer.write_all(&payload).await?;
    writer.flush().await?;
    Ok(())
}

/// 读取带 4 字节小端长度前缀的 `SignalingMessage`。
async fn recv_signaling_msg<R: AsyncReadExt + Unpin>(
    reader: &mut R,
) -> nex_core::Result<SignalingMessage> {
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf).await?;
    let len = u32::from_le_bytes(len_buf) as usize;
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).await?;
    Ok(bincode::deserialize(&buf)?)
}
