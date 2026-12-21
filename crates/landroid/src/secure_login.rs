//! Login seguro del cliente (Fase 11, capa 3).
//! Flujo SRP-6a (RFC 5054) del lado cliente con `lsecure`: el telefono
//! autentica al servidor sin enviar la contraseña en claro por TCP. Solo
//! target Android. El canal TLS (rustls/ring) se agrega al cablear el
//! socket real de `lclient`; este modulo expone los pasos criptograficos
//! listos para encajar.

use lsecure::messages::ClientProof;
use lsecure::session::Client;
use lsecure::{ClientPublic, Group, ServerProof, ServerPublic, SessionKey};
use thiserror::Error;

/// Errores del login seguro (sin secretos).
#[derive(Debug, Error)]
pub enum SecureLoginError {
    #[error("error criptografico SRP: {0}")]
    Srp(#[from] lsecure::Error),
    #[error("flujo SRP en estado inesperado: {0}")]
    Protocol(String),
}

/// Estado de la sesion SRP del cliente (paso a paso).
/// `group` y `username` se leen solo en el flujo Android (cfg android);
/// se permiten como dead code en el build de host.
#[allow(dead_code)]
pub struct SecureLogin {
    group: Group,
    username: String,
    client: Option<Client>,
    /// `ClientPublic` listo para enviar al servidor (paso 1).
    client_public: Option<ClientPublic>,
    /// `SessionKey` derivado tras verificacion mutua (paso 4).
    session_key: Option<SessionKey>,
}

impl SecureLogin {
    /// Inicia el login para `username`/`password` con el grupo RFC 5054
    /// predeterminado (2048 bits). Devuelve el `ClientPublic` para enviar al
    /// servidor.
    pub fn start(
        group: Group,
        username: String,
        password: String,
    ) -> Result<Self, SecureLoginError> {
        let (client, client_public) = Client::start(group.clone(), username.clone(), password)
            .map_err(SecureLoginError::Srp)?;
        Ok(Self {
            group,
            username,
            client: Some(client),
            client_public: Some(client_public),
            session_key: None,
        })
    }

    /// Devuelve el `ClientPublic` para enviarlo al servidor (una sola vez).
    #[must_use]
    pub fn client_public(&self) -> Option<&ClientPublic> {
        self.client_public.as_ref()
    }

    /// Procesa la respuesta del servidor (`ServerPublic`): deriva la clave de
    /// sesion y devuelve la `ClientProof` para enviarlo al servidor.
    pub fn receive_server(
        &mut self,
        server: &ServerPublic,
    ) -> Result<ClientProof, SecureLoginError> {
        let client = self
            .client
            .as_mut()
            .ok_or_else(|| SecureLoginError::Protocol("cliente SRP ya consumido".into()))?;
        let proof = client
            .receive_server(server)
            .map_err(SecureLoginError::Srp)?;
        self.client_public = None; // ya se uso
        Ok(proof)
    }

    /// Verifica la prueba del servidor (`ServerProof`) y devuelve la
    /// `SessionKey` compartida (autenticacion mutua completa).
    pub fn verify_server_proof(
        &mut self,
        server_proof: &ServerProof,
    ) -> Result<SessionKey, SecureLoginError> {
        let client = self
            .client
            .as_ref()
            .ok_or_else(|| SecureLoginError::Protocol("cliente SRP ya consumido".into()))?;
        let key = client
            .verify_server_proof(server_proof)
            .map_err(SecureLoginError::Srp)?;
        self.session_key = Some(key.clone());
        Ok(key)
    }

    /// Clave de sesion derivada, si la autenticacion mutua completo.
    #[must_use]
    pub fn session_key(&self) -> Option<&SessionKey> {
        self.session_key.as_ref()
    }
}
