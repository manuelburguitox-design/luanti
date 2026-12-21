//! Login seguro SRP-6a (Fase 11, capa 3).
//! Primitivos de servidor para autenticar jugadores sin enviar la contraseña
//! en claro por TCP. Se integra con [`lsecure`]: el servidor guarda el
//! `Verifier` (derivado de la password, nunca la password misma) y ejecuta el
//! intercambio SRP-6a (RFC 5054) con el cliente.
//!
//! Los handshakes de red de varias rondas (A / B / M1 / M2) se cablean en el
//! protocolo de `lserver` en la siguienteintegracion del protocolo; este
//! modulo expone los primitives criptograficos del servidor listos para usar.

use lsecure::{Group, Verifier, make_verifier, Server};
use std::collections::HashMap;
use thiserror::Error;

/// Credencial SRP de un usuario almacenada en reposo: nunca la password, solo
/// el `Verifier` + `salt`. El grupo es RFC 5054 (2048 bits por defecto).
#[derive(Clone, Debug)]
pub struct SrpCredential {
    pub username: String,
    pub salt: Vec<u8>,
    pub verifier: Verifier,
}

/// Registro de credenciales SRP en memoria.
/// (Fase 11: se persiste con `lpersist` en la evolucion segura).
#[derive(Default)]
pub struct SrpAuth {
    users: HashMap<String, SrpCredential>,
}

impl SrpAuth {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registra (o sobrescribe) la credencial SRP de un usuario.
    /// La `password` solo se usa para derivar el `Verifier` y se descarta.
    pub fn register(
        &mut self,
        username: &str,
        password: &str,
        salt: &[u8],
    ) -> Result<(), SrpError> {
        let verifier =
            make_verifier(&Group::default(), username, password, salt);
        self.users.insert(
            username.to_owned(),
            SrpCredential {
                username: username.to_owned(),
                salt: salt.to_vec(),
                verifier,
            },
        );
        Ok(())
    }

    /// Devuelve el `Verifier` de `username` para iniciar una sesion SRP.
    #[must_use]
    pub fn verifier_for(&self, username: &str) -> Option<&Verifier> {
        self.users.get(username).map(|c| &c.verifier)
    }

    /// Inicia una sesion de servidor SRP para `username` con el
    /// `ClientPublic` del cliente (`Server::receive_client` de `lsecure`).
    pub fn start_session(
        &self,
        username: &str,
        client: &lsecure::ClientPublic,
    ) -> Result<(Server, lsecure::ServerPublic), SrpError> {
        let credential = self
            .users
            .get(username)
            .ok_or_else(|| SrpError::UnknownUser(username.to_owned()))?;
        Server::receive_client(Group::default(), &credential.verifier, client)
            .map_err(SrpError::Lsecure)
    }
}

#[derive(Debug, Error)]
pub enum SrpError {
    #[error("error criptografico de lsecure: {0}")]
    Lsecure(#[from] lsecure::Error),
    #[error("usuario no registrado en SRP: {0}")]
    UnknownUser(String),
}
