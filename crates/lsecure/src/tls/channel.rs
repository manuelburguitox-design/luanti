//! Canal de frames length-prefixed acotado sobre un stream TLS.
//!
//! Cada frame viaja como `u32` big-endian (longitud) seguido del payload,
//! con un límite de tamaño configurable para rechazar frames anómalos antes
//! de asignar memoria. Sirve para transportar los mensajes SRP sobre TLS.

use crate::error::{Error, Result};
use tokio::io::{AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Tamaño máximo por defecto de un frame: 16 MiB.
pub const DEFAULT_MAX_FRAME_SIZE: usize = 16 * 1024 * 1024;

/// Longitud del prefijo: `u32` big-endian (4 bytes).
const LEN_LEN: usize = 4;

/// Envía un frame: `[len: u32 BE][payload]`. Rechaza payloads sobre `max`.
pub async fn send_frame<S: AsyncWrite + Unpin>(
    stream: &mut S,
    payload: &[u8],
    max: usize,
) -> Result<()> {
    if payload.len() > max {
        return Err(Error::FrameTooLarge(payload.len(), max));
    }
    let mut len = [0u8; LEN_LEN];
    len.copy_from_slice(&(payload.len() as u32).to_be_bytes());
    stream.write_all(&len).await.map_err(Error::Io)?;
    stream.write_all(payload).await.map_err(Error::Io)?;
    stream.flush().await.map_err(Error::Io)?;
    Ok(())
}

/// Recibe un frame: lee 4 bytes de longitud, valida contra `max`, luego lee
/// el payload. Devuelve `ConnectionClosed` si el stream se cierra antes.
pub async fn recv_frame<S: tokio::io::AsyncRead + Unpin>(
    stream: &mut S,
    max: usize,
) -> Result<Vec<u8>> {
    let mut len_bytes = [0u8; LEN_LEN];
    stream.read_exact(&mut len_bytes).await.map_err(|e| {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            Error::ConnectionClosed
        } else {
            Error::Io(e)
        }
    })?;
    let len = u32::from_be_bytes(len_bytes) as usize;
    if len > max {
        return Err(Error::FrameTooLarge(len, max));
    }
    let mut payload = vec![0u8; len];
    stream.read_exact(&mut payload).await.map_err(Error::Io)?;
    Ok(payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Error;

    #[tokio::test]
    async fn frame_round_trip_within_limit() {
        let (mut a, mut b) = tokio::io::duplex(1024);
        let payload = b"hola frames";
        send_frame(&mut a, payload, DEFAULT_MAX_FRAME_SIZE)
            .await
            .unwrap();
        let received = recv_frame(&mut b, DEFAULT_MAX_FRAME_SIZE).await.unwrap();
        assert_eq!(received, payload);
    }

    #[tokio::test]
    async fn oversize_frame_rejected() {
        let (mut a, b) = tokio::io::duplex(1024);
        let err = send_frame(&mut a, &[0u8; 100], 50).await.unwrap_err();
        assert!(matches!(err, Error::FrameTooLarge(100, 50)));
        // El receptor no debe bloquearse para siempre si no hay frame.
        let _ = b;
    }

    #[tokio::test]
    async fn truncated_frame_is_connection_closed() {
        let (mut a, mut b) = tokio::io::duplex(1024);
        // Enviar solo 2 bytes de longitud y cerrar.
        let _ = a.write_all(&[0, 1]).await;
        drop(a);
        let err = recv_frame(&mut b, DEFAULT_MAX_FRAME_SIZE)
            .await
            .unwrap_err();
        assert!(matches!(err, Error::ConnectionClosed));
    }
}
