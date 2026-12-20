//! Errores de `lsecure` (SRP-6a + TLS).
//!
//! Los mensajes de error llevan contexto útil para depuración y logs, pero
//! NUNCA secretos: contraseñas, claves privadas, verifiers, valores privados
//! `a`/`b` ni claves de sesión `K`.

use thiserror::Error;

/// Alias de resultado del crate: errores de [`Error`].
pub type Result<T> = std::result::Result<T, Error>;

/// Errores de la capa criptográfica y de transporte de `lsecure`.
#[derive(Debug, Error)]
pub enum Error {
    /// Parámetros de grupo SRP inválidos o no soportados.
    #[error("parámetros de grupo SRP inválidos: {0}")]
    InvalidGroup(String),

    /// Valor público del par (A o B) inválido: cero módulo N o fuera de
    /// [1, N-1] (requisito de seguridad de RFC 5054 §2.5.3/§2.5.4).
    #[error("valor público SRP inválido: {0}")]
    InvalidPublicValue(String),

    /// Prueba de autenticación mutua no coincide (M1 o M2): contraseña
    /// incorrecta o activo atacante.
    #[error("prueba de autenticación SRP no coincide: {0}")]
    ProofMismatch(String),

    /// Mensaje SRP truncado o con longitud de campo inválida.
    #[error("mensaje SRP truncado: {0}")]
    TruncatedMessage(String),

    /// Mensaje SRP excede el límite de tamaño permitido.
    #[error("mensaje SRP demasiado grande: {0} bytes, límite {1}")]
    MessageTooLarge(usize, usize),

    /// Error de serialización/deserialización (bincode).
    #[error("error de serialización SRP: {0}")]
    Serialization(String),

    /// Error de configuración TLS (certificado, clave, pin).
    #[error("error de configuración TLS: {0}")]
    TlsConfig(String),

    /// Error del handshake TLS (certificado no trusted, pin no coincide,
    /// fallo de criptografía).
    #[error("error del handshake TLS: {0}")]
    TlsHandshake(String),

    /// Error de E/S del canal cifrado (trama, conexión cerrada).
    #[error("error de E/S del canal TLS: {0}")]
    Io(#[from] std::io::Error),

    /// Frame del canal cifrado excede el límite de tamaño.
    #[error("frame TLS demasiado grande: {0} bytes, límite {1}")]
    FrameTooLarge(usize, usize),

    /// El par cerró el canal antes de completar el intercambio.
    #[error("canal TLS cerrado prematuramente")]
    ConnectionClosed,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_displays_without_secrets() {
        let e = Error::ProofMismatch("M1".into());
        let msg = e.to_string();
        assert!(msg.contains("M1"));
        assert!(!msg.contains("secreto"));
        let e = Error::MessageTooLarge(9000, 4096);
        assert_eq!(
            e.to_string(),
            "mensaje SRP demasiado grande: 9000 bytes, límite 4096"
        );
    }
}
