use thiserror::Error;

/// Errors produced by PDF inspection, compression, and archive export.
#[derive(Debug, Error)]
pub enum CompressionError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("PDF password is required to open this file")]
    PasswordRequired,

    #[error("Incorrect PDF password")]
    IncorrectPassword,

    #[error("PDF error: {0}")]
    Pdf(String),

    #[error("Image processing error: {0}")]
    Image(String),

    #[error("ZIP export error: {0}")]
    Zip(#[from] zip::result::ZipError),

    #[error("Output validation failed: {0}")]
    ValidationFailed(String),

    #[error("Operation cancelled by user")]
    Cancelled,
}

impl From<lopdf::Error> for CompressionError {
    fn from(err: lopdf::Error) -> Self {
        match err {
            lopdf::Error::InvalidPassword => Self::IncorrectPassword,
            lopdf::Error::Decryption(dec_err) => {
                let msg = dec_err.to_string();
                if msg.to_ascii_lowercase().contains("password") {
                    Self::IncorrectPassword
                } else {
                    Self::Pdf(msg)
                }
            }
            other => Self::Pdf(other.to_string()),
        }
    }
}
