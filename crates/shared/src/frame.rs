//! Đóng khung thông điệp IPC: 4 byte độ dài little-endian rồi tới JSON UTF-8.

use serde::{de::DeserializeOwned, Serialize};

/// Giới hạn kích thước một khung. Đủ cho ảnh chụp trạng thái lớn nhưng chặn
/// máy khách lỗi hoặc ác ý bắt service cấp phát vô hạn.
pub const MAX_FRAME_LEN: usize = 8 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    #[error("frame of {0} bytes exceeds the {MAX_FRAME_LEN} byte limit")]
    TooLarge(usize),
    #[error("invalid frame payload: {0}")]
    Json(#[from] serde_json::Error),
    #[error("pipe I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("connection closed")]
    Closed,
}

/// Mã hóa một giá trị thành khung hoàn chỉnh gồm cả tiền tố độ dài.
pub fn encode<T: Serialize>(value: &T) -> Result<Vec<u8>, FrameError> {
    let payload = serde_json::to_vec(value)?;
    if payload.len() > MAX_FRAME_LEN {
        return Err(FrameError::TooLarge(payload.len()));
    }
    let mut frame = Vec::with_capacity(payload.len() + 4);
    frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    frame.extend_from_slice(&payload);
    Ok(frame)
}

/// Đọc độ dài từ tiền tố và kiểm tra giới hạn.
pub fn decode_len(prefix: [u8; 4]) -> Result<usize, FrameError> {
    let len = u32::from_le_bytes(prefix) as usize;
    if len > MAX_FRAME_LEN {
        return Err(FrameError::TooLarge(len));
    }
    Ok(len)
}

pub fn decode<T: DeserializeOwned>(payload: &[u8]) -> Result<T, FrameError> {
    Ok(serde_json::from_slice(payload)?)
}

#[cfg(feature = "client")]
mod io {
    use super::*;
    use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

    /// Đọc một khung. Trả `Closed` nếu đầu bên kia đóng kết nối đúng ở ranh giới khung.
    pub async fn read_frame<R, T>(reader: &mut R) -> Result<T, FrameError>
    where
        R: AsyncRead + Unpin,
        T: DeserializeOwned,
    {
        let mut prefix = [0u8; 4];
        match reader.read_exact(&mut prefix).await {
            Ok(_) => {}
            Err(err) if is_disconnect(&err) => return Err(FrameError::Closed),
            Err(err) => return Err(err.into()),
        }
        let len = decode_len(prefix)?;
        let mut payload = vec![0u8; len];
        match reader.read_exact(&mut payload).await {
            Ok(_) => {}
            Err(err) if is_disconnect(&err) => return Err(FrameError::Closed),
            Err(err) => return Err(err.into()),
        }
        decode(&payload)
    }

    pub async fn write_frame<W, T>(writer: &mut W, value: &T) -> Result<(), FrameError>
    where
        W: AsyncWrite + Unpin,
        T: Serialize,
    {
        let frame = encode(value)?;
        match writer.write_all(&frame).await {
            Ok(()) => {}
            Err(err) if is_disconnect(&err) => return Err(FrameError::Closed),
            Err(err) => return Err(err.into()),
        }
        Ok(())
    }

    fn is_disconnect(err: &std::io::Error) -> bool {
        use std::io::ErrorKind::*;
        // 109 = ERROR_BROKEN_PIPE, 232 = ERROR_NO_DATA, 233 = ERROR_PIPE_NOT_CONNECTED
        matches!(err.kind(), UnexpectedEof | BrokenPipe | ConnectionReset)
            || matches!(err.raw_os_error(), Some(109) | Some(232) | Some(233))
    }
}

#[cfg(feature = "client")]
pub use io::{read_frame, write_frame};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{ClientFrame, Request};

    #[test]
    fn encode_then_decode() {
        let frame = ClientFrame {
            id: 42,
            request: Request::GetSnapshot,
        };
        let bytes = encode(&frame).unwrap();
        let len = decode_len(bytes[..4].try_into().unwrap()).unwrap();
        assert_eq!(len, bytes.len() - 4);
        let back: ClientFrame = decode(&bytes[4..]).unwrap();
        assert_eq!(back, frame);
    }

    #[test]
    fn oversized_length_is_rejected() {
        let prefix = ((MAX_FRAME_LEN as u32) + 1).to_le_bytes();
        assert!(matches!(decode_len(prefix), Err(FrameError::TooLarge(_))));
    }
}
