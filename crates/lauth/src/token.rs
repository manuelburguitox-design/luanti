//! Tokens de sesión opacos e inforjables.

use std::fmt;

use rand::Rng;

/// Tamaño de un token de sesión, en bytes (256 bits de entropía).
const TOKEN_LEN: usize = 32;

/// Token de sesión opaco emitido por
/// [`AuthManager::authenticate`](crate::AuthManager::authenticate).
///
/// 32 bytes aleatorios criptográficos: adivinar un token válido sin
/// haberlo obtenido de `authenticate` es inviable (2^256
/// posibilidades). [`Display`] lo muestra en hex (útil para
/// depuración), pero [`Debug`](fmt::Debug) va enmascarado para no
/// filtrarlo por logs. No se puede construir desde fuera del crate:
/// solo `authenticate` los emite, y [`Clone`] copia el mismo token.
///
/// En fase 6 los tokens no expiran (sin TTL): invalídelos con
/// [`AuthManager::invalidate_session`](crate::AuthManager::invalidate_session)
/// o [`AuthManager::remove`](crate::AuthManager::remove).
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct SessionToken {
    bytes: [u8; TOKEN_LEN],
}

impl SessionToken {
    /// Genera un token nuevo con bytes aleatorios.
    ///
    /// `rand` 0.10 (verificado en la fuente): `rand::rng()` devuelve un
    /// `ThreadRng` (base ChaCha20) cuyo `TryRng::Error` es
    /// `Infallible`, así que [`Rng::fill_bytes`] no puede fallar ni
    /// paniquear — no se necesita `unwrap`.
    pub(crate) fn random() -> Self {
        let mut bytes = [0u8; TOKEN_LEN];
        rand::rng().fill_bytes(&mut bytes);
        Self { bytes }
    }
}

impl fmt::Display for SessionToken {
    /// Representación hex en minúsculas (64 chars). El token es una
    /// credencial de portador: no lo registre en producción.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.bytes {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for SessionToken {
    /// Representación ENMASCARADA: nunca imprime los bytes (evita la
    /// filtración del secreto vía `{:?}` en logs o mensajes de error).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SessionToken(<redacted>)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_is_lowercase_hex_of_64_chars() {
        let t = SessionToken::random();
        let s = t.to_string();
        assert_eq!(s.len(), 64);
        assert!(s
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        // Round-trip: Display == hex de los bytes internos.
        let expected: String = t.bytes.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(s, expected);
    }

    #[test]
    fn debug_is_redacted() {
        let t = SessionToken::random();
        let d = format!("{t:?}");
        assert!(d.contains("redacted"));
        assert!(!d.contains(&t.to_string()));
    }

    #[test]
    fn random_tokens_differ() {
        assert_ne!(SessionToken::random(), SessionToken::random());
    }

    #[test]
    fn eq_hash_clone() {
        let t = SessionToken::random();
        let u = t.clone();
        assert_eq!(t, u);
        let mut set = std::collections::HashSet::new();
        set.insert(t.clone());
        assert!(set.contains(&u));
        assert!(!set.contains(&SessionToken::random()));
    }
}
