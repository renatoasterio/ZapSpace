use std::io;

/// Why a file could not be made ready to send.
///
/// The messages are meant for logs, so they never carry the name or the path of
/// a file. The window words each case its own way.
#[derive(Debug, thiserror::Error)]
pub enum MediaError {
    #[error("the file could not be read or written: {0}")]
    Io(#[from] io::Error),
    #[error("the file is empty")]
    Empty,
    #[error("the file is too big: {size} bytes, and the limit is {limit}")]
    TooBig { size: u64, limit: u64 },
    #[error("this kind of file cannot be sent that way: {0}")]
    Unsupported(&'static str),
    #[error("the picture could not be read: {0}")]
    Picture(String),
    #[error("the system tool `{0}` is not available")]
    ToolMissing(&'static str),
    #[error("the system tool `{tool}` failed: {detail}")]
    Tool { tool: &'static str, detail: String },
    #[error("the system tool `{0}` took too long")]
    TimedOut(&'static str),
    #[error("cancelled")]
    Cancelled,
}
