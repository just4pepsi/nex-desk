use thiserror::Error;

/// NexDesk 各子 crate 统一使用的错误类型。
#[derive(Debug, Error)]
pub enum NexError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Serialization error: {0}")]
    Serialization(#[from] bincode::Error),

    #[error("Capture error: {0}")]
    Capture(String),

    #[error("Codec error: {0}")]
    Codec(String),

    #[error("Network error: {0}")]
    Network(String),

    #[error("Input injection error: {0}")]
    Input(String),

    #[error("Authentication failed: {0}")]
    Auth(String),

    #[error("Configuration error: {0}")]
    Config(String),
}

pub type Result<T> = std::result::Result<T, NexError>;
