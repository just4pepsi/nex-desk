use bytes::Bytes;
use nex_core::{ControlMessage, NexError, Result, VideoFrameHeader};
use quinn::{ClientConfig, Connection, Endpoint, RecvStream, SendStream, ServerConfig};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use std::net::SocketAddr;
use std::sync::Arc;
use tracing::debug;

/// 局域网 QUIC 端点封装（负责服务端监听与客户端直连）。
pub struct QuicEndpoint;

impl QuicEndpoint {
    /// 绑定并启动 QUIC 服务端监听（自动生成自签名 TLS 证书）。
    pub fn bind_server(addr: SocketAddr) -> Result<Endpoint> {
        let cert = rcgen::generate_simple_self_signed(vec!["nex-desk.local".to_string()])
            .map_err(|e| NexError::Network(format!("生成自签名证书失败: {e}")))?;

        let cert_der = CertificateDer::from(cert.cert);
        let key_der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(cert.key_pair.serialize_der()));

        let mut server_crypto = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(|e| NexError::Network(format!("TLS 协议配置失败: {e}")))?
        .with_no_client_auth()
        .with_single_cert(vec![cert_der], key_der)
        .map_err(|e| NexError::Network(format!("加载服务端证书失败: {e}")))?;

        server_crypto.alpn_protocols = vec![b"nex-desk".to_vec()];

        let server_config = ServerConfig::with_crypto(Arc::new(
            quinn::crypto::rustls::QuicServerConfig::try_from(server_crypto)
                .map_err(|e| NexError::Network(format!("创建 QUIC 服务端配置失败: {e}")))?,
        ));

        let endpoint = Endpoint::server(server_config, addr)
            .map_err(|e| NexError::Network(format!("绑定 QUIC 服务端失败: {e}")))?;

        debug!("QUIC 服务端已监听: {}", addr);
        Ok(endpoint)
    }

    /// 连接至指定地址的 QUIC 服务端（局域网 MVP 阶段跳过证书校验）。
    pub async fn connect_client(addr: SocketAddr) -> Result<QuicSession> {
        let mut client_crypto = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(|e| NexError::Network(format!("TLS 协议配置失败: {e}")))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(SkipServerVerification))
        .with_no_client_auth();

        client_crypto.alpn_protocols = vec![b"nex-desk".to_vec()];

        let client_config = ClientConfig::new(Arc::new(
            quinn::crypto::rustls::QuicClientConfig::try_from(client_crypto)
                .map_err(|e| NexError::Network(format!("创建 QUIC 客户端配置失败: {e}")))?,
        ));

        let mut endpoint = Endpoint::client("0.0.0.0:0".parse().unwrap())
            .map_err(|e| NexError::Network(format!("创建 QUIC 客户端端点失败: {e}")))?;
        endpoint.set_default_client_config(client_config);

        let conn = endpoint
            .connect(addr, "nex-desk.local")
            .map_err(|e| NexError::Network(format!("发起 QUIC 连接失败: {e}")))?
            .await
            .map_err(|e| NexError::Network(format!("QUIC 握手失败: {e}")))?;

        debug!("QUIC 已连接至: {}", addr);
        Ok(QuicSession::new(conn))
    }
}

/// 封装已建立的 QUIC 会话，提供控制流与媒体帧收发接口。
#[derive(Clone)]
pub struct QuicSession {
    conn: Connection,
}

impl QuicSession {
    pub fn new(conn: Connection) -> Self {
        Self { conn }
    }

    /// 获取底层 `quinn::Connection` 引用。
    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    /// 通过独立 QUIC 单向流发送一条控制指令（长度前缀 + bincode）。
    pub async fn send_control(&self, msg: &ControlMessage) -> Result<()> {
        let payload = bincode::serialize(msg)?;
        let mut stream = self
            .conn
            .open_uni()
            .await
            .map_err(|e| NexError::Network(format!("打开控制流失败: {e}")))?;
        write_framed(&mut stream, &payload).await?;
        stream
            .finish()
            .map_err(|e| NexError::Network(format!("关闭控制流失败: {e}")))?;
        Ok(())
    }

    /// 从 QUIC 接收流读取一条控制指令。
    pub async fn recv_control(stream: &mut RecvStream) -> Result<ControlMessage> {
        let buf = read_framed(stream).await?;
        let msg = bincode::deserialize(&buf)?;
        Ok(msg)
    }

    /// 通过 QUIC 单向流发送一帧视频（帧头 + 编码负载），适合局域网大帧可靠传输。
    pub async fn send_video_frame(&self, header: &VideoFrameHeader, payload: &[u8]) -> Result<()> {
        let header_bytes = bincode::serialize(header)?;
        let mut stream = self
            .conn
            .open_uni()
            .await
            .map_err(|e| NexError::Network(format!("打开视频流失败: {e}")))?;

        write_framed(&mut stream, &header_bytes).await?;
        write_framed(&mut stream, payload).await?;
        stream
            .finish()
            .map_err(|e| NexError::Network(format!("关闭视频流失败: {e}")))?;
        Ok(())
    }

    /// 从 QUIC 接收流读取一帧视频（帧头 + 编码负载）。
    pub async fn recv_video_frame(stream: &mut RecvStream) -> Result<(VideoFrameHeader, Vec<u8>)> {
        let header_bytes = read_framed(stream).await?;
        let header: VideoFrameHeader = bincode::deserialize(&header_bytes)?;
        let payload = read_framed(stream).await?;
        Ok((header, payload))
    }

    /// 通过不可靠 QUIC Datagram 发送低延迟数据包（用于后续公网弱网媒体分片）。
    pub fn send_datagram(&self, data: Bytes) -> Result<()> {
        self.conn
            .send_datagram(data)
            .map_err(|e| NexError::Network(format!("发送 Datagram 失败: {e}")))?;
        Ok(())
    }
}

async fn write_framed(stream: &mut SendStream, data: &[u8]) -> Result<()> {
    let len = (data.len() as u32).to_be_bytes();
    stream
        .write_all(&len)
        .await
        .map_err(|e| NexError::Network(format!("写入长度前缀失败: {e}")))?;
    stream
        .write_all(data)
        .await
        .map_err(|e| NexError::Network(format!("写入数据负载失败: {e}")))?;
    Ok(())
}

async fn read_framed(stream: &mut RecvStream) -> Result<Vec<u8>> {
    let mut len_buf = [0u8; 4];
    stream
        .read_exact(&mut len_buf)
        .await
        .map_err(|e| NexError::Network(format!("读取长度前缀失败: {e}")))?;
    let len = u32::from_be_bytes(len_buf) as usize;
    let mut buf = vec![0u8; len];
    stream
        .read_exact(&mut buf)
        .await
        .map_err(|e| NexError::Network(format!("读取数据负载失败: {e}")))?;
    Ok(buf)
}

/// 局域网 MVP 阶段使用的自签名证书跳过校验器（生产环境需替换为 Ed25519 公钥指纹校验）。
#[derive(Debug)]
struct SkipServerVerification;

impl rustls::client::danger::ServerCertVerifier for SkipServerVerification {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> std::result::Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        vec![
            rustls::SignatureScheme::ECDSA_NISTP256_SHA256,
            rustls::SignatureScheme::ED25519,
            rustls::SignatureScheme::RSA_PSS_SHA256,
        ]
    }
}
