//! 与 `nex-server` 交互的信令客户端及 TCP 中继收发辅助函数。

use std::net::SocketAddr;

use nex_core::{ControlMessage, NexError, Result, SignalingMessage, VideoFrameHeader};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// 与 `nex-server` 保持长连接的信令客户端。
pub struct SignalingClient {
    stream: TcpStream,
    /// 服务端观测到的本机公网地址。
    pub public_addr: SocketAddr,
}

impl SignalingClient {
    /// 连接信令服务器并完成设备注册，返回 `SignalingClient`。
    pub async fn connect(
        server_addr: SocketAddr,
        device_id: String,
        local_addrs: Vec<SocketAddr>,
    ) -> Result<Self> {
        let mut stream = TcpStream::connect(server_addr).await?;
        send_signaling(&mut stream, &SignalingMessage::Register { device_id, local_addrs }).await?;

        match recv_signaling(&mut stream).await? {
            SignalingMessage::RegisterAck { public_addr } => Ok(Self {
                stream,
                public_addr,
            }),
            other => Err(NexError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("期望 RegisterAck，实际收到: {other:?}"),
            ))),
        }
    }

    /// 向信令服务器发起连接目标设备的打洞请求。
    pub async fn request_punch(&mut self, from_id: String, target_id: String) -> Result<()> {
        send_signaling(
            &mut self.stream,
            &SignalingMessage::PunchRequest { from_id, target_id },
        )
        .await
    }

    /// 接收一条信令服务器推送的消息。
    pub async fn recv(&mut self) -> Result<SignalingMessage> {
        recv_signaling(&mut self.stream).await
    }
}

/// 连接 `nex-server` 中继端口并发送 `session_id` 完成配对。
pub async fn connect_relay(relay_addr: SocketAddr, session_id: u64) -> Result<TcpStream> {
    let mut stream = TcpStream::connect(relay_addr).await?;
    stream.write_all(&session_id.to_le_bytes()).await?;
    stream.flush().await?;
    Ok(stream)
}

/// 通过中继 TCP 流发送一帧视频（1 字节类型 `0x01` + `VideoFrameHeader` + 负载）。
pub async fn send_relay_video_frame<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    header: &VideoFrameHeader,
    payload: &[u8],
) -> Result<()> {
    let header_bytes = bincode::serialize(header)?;
    let header_len = header_bytes.len() as u32;
    let payload_len = payload.len() as u32;

    writer.write_u8(0x01).await?;
    writer.write_all(&header_len.to_le_bytes()).await?;
    writer.write_all(&header_bytes).await?;
    writer.write_all(&payload_len.to_le_bytes()).await?;
    writer.write_all(payload).await?;
    writer.flush().await?;
    Ok(())
}

/// 通过中继 TCP 流发送一条控制消息（1 字节类型 `0x02` + 4 字节长度 + `ControlMessage`）。
pub async fn send_relay_control<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    msg: &ControlMessage,
) -> Result<()> {
    let payload = bincode::serialize(msg)?;
    let len = payload.len() as u32;

    writer.write_u8(0x02).await?;
    writer.write_all(&len.to_le_bytes()).await?;
    writer.write_all(&payload).await?;
    writer.flush().await?;
    Ok(())
}

/// 从中继 TCP 流读取下一条数据包（视频帧或控制消息）。
pub enum RelayPacket {
    Video(VideoFrameHeader, Vec<u8>),
    Control(ControlMessage),
}

/// 从中继 TCP 流读取一个完整的 `RelayPacket`。
pub async fn recv_relay_packet<R: AsyncReadExt + Unpin>(reader: &mut R) -> Result<RelayPacket> {
    let kind = reader.read_u8().await?;
    match kind {
        0x01 => {
            let mut hlen_buf = [0u8; 4];
            reader.read_exact(&mut hlen_buf).await?;
            let hlen = u32::from_le_bytes(hlen_buf) as usize;
            let mut hbuf = vec![0u8; hlen];
            reader.read_exact(&mut hbuf).await?;
            let header: VideoFrameHeader = bincode::deserialize(&hbuf)?;

            let mut plen_buf = [0u8; 4];
            reader.read_exact(&mut plen_buf).await?;
            let plen = u32::from_le_bytes(plen_buf) as usize;
            let mut pbuf = vec![0u8; plen];
            reader.read_exact(&mut pbuf).await?;

            Ok(RelayPacket::Video(header, pbuf))
        }
        0x02 => {
            let mut len_buf = [0u8; 4];
            reader.read_exact(&mut len_buf).await?;
            let len = u32::from_le_bytes(len_buf) as usize;
            let mut buf = vec![0u8; len];
            reader.read_exact(&mut buf).await?;
            let msg: ControlMessage = bincode::deserialize(&buf)?;
            Ok(RelayPacket::Control(msg))
        }
        other => Err(NexError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("未知的中继包类型: {other}"),
        ))),
    }
}

async fn send_signaling(stream: &mut TcpStream, msg: &SignalingMessage) -> Result<()> {
    let payload = bincode::serialize(msg)?;
    let len = payload.len() as u32;
    stream.write_all(&len.to_le_bytes()).await?;
    stream.write_all(&payload).await?;
    stream.flush().await?;
    Ok(())
}

async fn recv_signaling(stream: &mut TcpStream) -> Result<SignalingMessage> {
    let mut len_buf = [0u8; 4];
    stream.read_exact(&mut len_buf).await?;
    let len = u32::from_le_bytes(len_buf) as usize;
    let mut buf = vec![0u8; len];
    stream.read_exact(&mut buf).await?;
    Ok(bincode::deserialize(&buf)?)
}
