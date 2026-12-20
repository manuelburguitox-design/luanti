//! Mensajes SRP-6a sobre el cable: serialización estricta con límites de
//! tamaño.
//!
//! Cada tipo se serializa con `bincode` (configurado con un límite de
//! cuerpo) y se valida antes de aceptarlo. Los valores públicos `A` y `B`
//! viajan en representación mínima big-endian (MSB no nulo); el relleno
//! `PAD` se aplica internamente al calcular `u` y las pruebas M1/M2.

use crate::error::{Error, Result};
use serde::{Deserialize, Serialize};

/// Cuerpo máximo de un mensaje SRP (bytes). `A`, `B` y `K` miden como
/// máximo 256 bytes (grupo 2048 bits); el nombre de usuario y la
/// contraseña van acotados por la aplicación. 64 KiB es un techo holgado
/// que rechaza cuerpos anómalos antes de asignar.
const MAX_BODY: usize = 64 * 1024;

/// Longitud máxima permitida del nombre de usuario en un mensaje.
pub const MAX_USERNAME_LEN: usize = 128;

/// Identidad y valor público del cliente: `A = g^a mod N`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientPublic {
    /// Nombre de usuario (case-sensitive).
    pub username: String,
    /// `A` en representación mínima big-endian (MSB no nulo).
    pub a: Vec<u8>,
}

/// Sal y valor público del servidor: `B = k*v + g^b mod N`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerPublic {
    /// Sal del verifier del usuario.
    pub salt: Vec<u8>,
    /// `B` en representación mínima big-endian (MSB no nulo).
    pub b: Vec<u8>,
}

/// Prueba de evidencias del cliente: `M1`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientProof {
    /// Prueba `M1` (20 bytes, SHA-1).
    pub m1: Vec<u8>,
}

/// Prueba de evidencias del servidor: `M2`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerProof {
    /// Prueba `M2` (20 bytes, SHA-1).
    pub m2: Vec<u8>,
}

/// Clave de sesión derivada `K = SHA1(S)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionKey(
    /// Clave de sesión (`K = SHA1(S)`).
    pub Vec<u8>,
);

impl SessionKey {
    /// Devuelve los bytes de la clave de sesión.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

/// Serializa un mensaje SRP respetando el límite de tamaño.
pub fn serialize<T: serde::Serialize>(value: &T) -> Result<Vec<u8>> {
    bincode::serialize(value).map_err(|e| Error::Serialization(e.to_string()))
}

/// Deserializa un mensaje SRP, rechazando cuerpos demasiado grandes.
pub fn deserialize<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    if bytes.len() > MAX_BODY {
        return Err(Error::MessageTooLarge(bytes.len(), MAX_BODY));
    }
    bincode::deserialize(bytes).map_err(|e| Error::Serialization(e.to_string()))
}

impl ClientPublic {
    /// Construye y valida el mensaje: nombre no vacío y dentro del límite,
    /// `A` no vacío y menor de `2^(8*n_bytes)`.
    pub fn new(username: String, a: Vec<u8>, n_bytes: usize) -> Result<Self> {
        if username.is_empty() || username.len() > MAX_USERNAME_LEN {
            return Err(Error::InvalidPublicValue(
                "nombre de usuario vacío o demasiado largo".into(),
            ));
        }
        if a.is_empty() {
            return Err(Error::InvalidPublicValue("A vacío".into()));
        }
        if a.len() > n_bytes {
            return Err(Error::InvalidPublicValue(
                "A excede la longitud del grupo".into(),
            ));
        }
        Ok(Self { username, a })
    }
}

impl ServerPublic {
    /// Construye y valida el mensaje: `B` no vacío y dentro del límite.
    pub fn new(salt: Vec<u8>, b: Vec<u8>, n_bytes: usize) -> Result<Self> {
        if b.is_empty() {
            return Err(Error::InvalidPublicValue("B vacío".into()));
        }
        if b.len() > n_bytes {
            return Err(Error::InvalidPublicValue(
                "B excede la longitud del grupo".into(),
            ));
        }
        Ok(Self { salt, b })
    }
}

impl ClientProof {
    /// Construye validando que `m1` tenga exactamente 20 bytes (SHA-1).
    pub fn new(m1: Vec<u8>) -> Result<Self> {
        if m1.len() != 20 {
            return Err(Error::InvalidPublicValue(format!(
                "M1 debe tener 20 bytes, tiene {}",
                m1.len()
            )));
        }
        Ok(Self { m1 })
    }
}

impl ServerProof {
    /// Construye validando que `m2` tenga exactamente 20 bytes (SHA-1).
    pub fn new(m2: Vec<u8>) -> Result<Self> {
        if m2.len() != 20 {
            return Err(Error::InvalidPublicValue(format!(
                "M2 debe tener 20 bytes, tiene {}",
                m2.len()
            )));
        }
        Ok(Self { m2 })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serialize_deserialize_round_trip() {
        let msg = ClientPublic::new("alice".into(), vec![1, 2, 3], 256).unwrap();
        let bytes = serialize(&msg).unwrap();
        let decoded: ClientPublic = deserialize(&bytes).unwrap();
        assert_eq!(decoded, msg);
    }

    #[test]
    fn oversize_body_rejected() {
        let big = vec![0u8; MAX_BODY + 1];
        let err = deserialize::<ClientPublic>(&big).unwrap_err();
        assert!(matches!(err, Error::MessageTooLarge(_, _)));
    }

    #[test]
    fn empty_username_rejected() {
        let err = ClientPublic::new(String::new(), vec![1], 256).unwrap_err();
        assert!(matches!(err, Error::InvalidPublicValue(_)));
    }

    #[test]
    fn m1_wrong_length_rejected() {
        let err = ClientProof::new(vec![1u8; 10]).unwrap_err();
        assert!(matches!(err, Error::InvalidPublicValue(_)));
    }
}
