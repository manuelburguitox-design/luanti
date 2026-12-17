//! Delimitación de frames de `lnet` sobre el stream TCP.
//!
//! [`lnet::encode_frame`] produce un frame autocontenido (`u16` BE de id de
//! comando + payload `bincode`), pero un stream TCP no conserva bordes de
//! mensaje. Aquí cada frame viaja precedido de su longitud en `u16`
//! big-endian, igual que el prefijo de tamaño de los paquetes TCP de Luanti
//! (ver `src/network/connection.h` upstream: cada paquete lleva su tamaño en
//! 16 bits BE). El contenido es exactamente el frame de `lnet`, de modo que
//! [`lnet::decode_frame`] lo divide en cabecera y payload sin cambios.
//!
//! La longitud es `u16`, así que un frame nunca excede 65535 bytes y la
//! reserva de memoria al leer está acotada (sin riesgo de asignaciones
//! descomunales por datos maliciosos).
//!
//! # Por qué vive aquí y no en `lnet` ni en `lserver`
//!
//! Es una reimplementación local (≈40 líneas) del módulo `framing` de
//! `lserver`, con la misma semántica sobre el cable. `lclient` NO depende de
//! `lserver` (`AGENTS.md` §1: ownership por crate; `lserver` pertenece a otro
//! agente), y mover este módulo a `lnet` —para compartirlo entre cliente y
//! servidor— es objetivo de la fase 5 según `NOTES.md`. Hasta entonces, los
//! dos extremos hablan el mismo formato porque ambos lo describen contra la
//! misma fuente upstream (`src/network/connection.h`).

use lcore::{Error, Result};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Lee un frame completo del stream: `[u16 BE len][len bytes del frame]`.
///
/// Devuelve los bytes del frame tal como los produce
/// [`lnet::encode_frame`], listos para [`lnet::decode_frame`]. Un error de
/// E/S (incluido EOF) se propaga como [`lcore::Error::Io`]: nunca hay pánico.
pub async fn read_frame<R>(reader: &mut R) -> Result<Vec<u8>>
where
    R: AsyncRead + Unpin,
{
    let mut len_buf = [0u8; 2];
    reader.read_exact(&mut len_buf).await?;
    let len = u16::from_be_bytes(len_buf);
    let mut frame = vec![0u8; usize::from(len)];
    reader.read_exact(&mut frame).await?;
    Ok(frame)
}

/// Escribe un frame de `lnet` precedido de su longitud en `u16` BE.
///
/// `frame` debe ser la salida de [`lnet::encode_frame`]. Los errores de E/S
/// se propagan como [`lcore::Error::Io`]; un frame de más de 65535 bytes es
/// [`lcore::Error::Protocol`].
pub async fn write_frame<W>(writer: &mut W, frame: &[u8]) -> Result<()>
where
    W: AsyncWrite + Unpin,
{
    let len = u16::try_from(frame.len())
        .map_err(|_| Error::Protocol("frame exceeds 65535 bytes".to_string()))?;
    writer.write_all(&len.to_be_bytes()).await?;
    writer.write_all(frame).await?;
    writer.flush().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    /// Round-trip: write_frame → read_frame conserva los bytes.
    #[tokio::test]
    async fn frame_round_trip() {
        let (mut a, mut b) = duplex(64);
        let frame = [0x00, 0x11, 0xDE, 0xAD, 0xBE, 0xEF];
        write_frame(&mut a, &frame).await.unwrap();
        let read = read_frame(&mut b).await.unwrap();
        assert_eq!(read, frame);
    }

    /// Frame mínimo (solo cabecera de comando): len = 2.
    #[tokio::test]
    async fn header_only_frame_round_trip() {
        let (mut a, mut b) = duplex(64);
        let frame = [0x80, 0x01];
        write_frame(&mut a, &frame).await.unwrap();
        assert_eq!(read_frame(&mut b).await.unwrap(), frame);
    }

    /// Varios frames seguidos conservan sus bordes (el prefijo de longitud
    /// es lo que permite re-sincronizar el stream).
    #[tokio::test]
    async fn consecutive_frames_keep_their_borders() {
        let (mut a, mut b) = duplex(256);
        let frames: Vec<Vec<u8>> = vec![
            vec![0x00, 0x02, 0x01],
            vec![0x00, 0x20, 0x02, 0x03, 0x04],
            vec![0x80, 0x01, 0xAA],
        ];
        for frame in &frames {
            write_frame(&mut a, frame).await.unwrap();
        }
        for expected in &frames {
            assert_eq!(&read_frame(&mut b).await.unwrap(), expected);
        }
    }

    /// EOF anticipado (el otro extremo desconecta): error de E/S, nunca
    /// pánico.
    #[tokio::test]
    async fn truncated_frame_is_error() {
        let (mut a, mut b) = duplex(64);
        a.write_all(&[0x00, 0x10, 0x00]).await.unwrap();
        drop(a);
        let err = read_frame(&mut b).await.unwrap_err();
        assert!(matches!(err, Error::Io(_)));
    }

    /// Frame demasiado grande para u16: error de protocolo, nunca pánico.
    #[tokio::test]
    async fn oversized_frame_is_error() {
        let mut big = vec![0u8; 65536];
        big[0] = 1;
        let (mut a, mut _b) = duplex(1024);
        let err = write_frame(&mut a, &big).await.unwrap_err();
        assert!(matches!(err, Error::Protocol(_)));
    }
}
