#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("无效的链接: {0}")]
    InvalidUrl(String),
    #[error("网络错误: {0}")]
    Http(#[from] reqwest::Error),
    #[error("文件错误: {0}")]
    Io(#[from] std::io::Error),
    #[error("服务器返回状态码 {0}")]
    Status(u16),
    #[error("服务器不支持分段下载")]
    RangeNotSupported,
    #[error("连接提前中断")]
    UnexpectedEof,
    #[error("连接超时无数据")]
    Stalled,
    #[error("服务器限流")]
    RateLimited { retry_after_secs: Option<u64> },
    #[error("文件大小不一致: 期望 {expected}, 实际 {actual}")]
    SizeMismatch { expected: u64, actual: u64 },
    #[error("数据库错误: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("{0}")]
    Other(String),
}

impl EngineError {
    /// 可通过重试恢复的错误。
    pub fn retryable(&self) -> bool {
        match self {
            EngineError::Http(e) => !e.is_builder(),
            EngineError::Status(c) => *c >= 500 || *c == 408 || *c == 429,
            EngineError::UnexpectedEof | EngineError::Stalled | EngineError::RateLimited { .. } => {
                true
            }
            _ => false,
        }
    }

    pub fn retry_after_secs(&self) -> Option<u64> {
        match self {
            EngineError::RateLimited { retry_after_secs } => *retry_after_secs,
            _ => None,
        }
    }
}

pub type Result<T> = std::result::Result<T, EngineError>;
