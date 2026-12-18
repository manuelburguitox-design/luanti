//! # lauth — autenticación de jugadores (fase 6)
//!
//! Registro y autenticación de jugadores en memoria: hash salteado en
//! reposo, tokens de sesión opacos y privilegios por jugador. `lserver`
//! (ola 2 de la fase 6) lo consume para el login del handshake.
//!
//! ## Documentación de seguridad HONESTA (subset fase 6)
//!
//! - **En reposo**: las contraseñas nunca se almacenan. Cada registro
//!   genera una sal aleatoria de 16 bytes (`rand` 0.10, CSPRNG
//!   ChaCha20) y guarda `sha256$<salt_hex>$<hash_hex>` con
//!   `hash = sha256(salt || password)` (`sha2` 0.11). La sal impide
//!   tablas precomputadas y delata reutilización de contraseña entre
//!   cuentas.
//! - **En el cable**: este crate NO transporta contraseñas. En fase 6
//!   la contraseña viaja por la red EN CLARO, así que solo es segura
//!   sobre transporte confiable (loopback o LAN de confianza). NO
//!   exponga este esquema a internet pública sin TLS.
//! - **No es zero-knowledge**: a diferencia del upstream Luanti
//!   (SRP-6a, `AUTH_MECHANISM_SRP` en `networkprotocol.h`), aquí el
//!   servidor verifica la contraseña directamente, así que la
//!   conoce. SRP-6a exige aritmética de enteros grandes y se difiere a
//!   fase 7; TLS también es fase 7.
//! - **Tokens de sesión**: 32 bytes aleatorios, opacos e inforjables
//!   sin adivinar 2^256 posibilidades. En fase 6 NO expiran (sin TTL):
//!   invalídelos con [`AuthManager::invalidate_session`] (p. ej. al
//!   desconectar un cliente) o [`AuthManager::remove`].
//! - **Existencia de nombres**: [`AuthManager::authenticate`] distingue
//!   [`Error::UnknownUser`] de [`Error::WrongPassword`], lo que revela
//!   si un nombre existe (inherente a este esquema; SRP-6a lo oculta).
//! - **Comparación de hashes** en tiempo constante respecto al
//!   contenido (acumulación XOR, sin retorno anticipado); ver
//!   `hash::constant_time_eq` (limitaciones documentadas allí).
//! - **Nombres**: case-sensitive ("Alice" y "alice" son jugadores
//!   distintos); política estricta (3..=16 chars alfanuméricos + `_` +
//!   `-`), más estricta que upstream (que no fija conjunto de
//!   caracteres).
//! - **Sin persistencia**: todo vive en memoria; el equivalente al
//!   `auth.txt` de upstream es trabajo futuro.
//!
//! ## APIs externas verificadas (sin compilar en este entorno)
//!
//! - `sha2` 0.11.3: el trait clásico `Digest` sobrevive vía blanket
//!   impl (`digest` 0.11); `Sha256::new/update/finalize` y
//!   `Output<Sha256> → [u8; 32]` con `.into()`. Ver `hash.rs`.
//! - `rand` 0.10.5: `rand::rng()` → `ThreadRng` con
//!   `TryRng::Error = Infallible` ⇒ `Rng::fill_bytes` infalible. Ver
//!   `hash.rs` y `token.rs`.

mod error;
mod hash;
mod token;

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard};

pub use error::Error;
pub use token::SessionToken;

/// Alias de resultado del crate: errores de [`Error`].
pub type Result<T> = std::result::Result<T, Error>;

/// Privilegios otorgados por defecto al registrar un jugador.
///
/// Subset fase 6: solo `interact` (lo mínimo para jugar). El upstream
/// Luanti gestiona privilegios en su base de datos de auth; aquí la
/// administración es [`AuthManager::grant_privilege`] y
/// [`AuthManager::revoke_privilege`].
pub const DEFAULT_PRIVILEGES: [&str; 1] = ["interact"];

/// Longitud mínima de un nombre válido (chars Unicode).
const NAME_MIN: usize = 3;
/// Longitud máxima de un nombre válido (chars Unicode).
const NAME_MAX: usize = 16;

/// Registro de un jugador tal como lo almacena [`AuthManager`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayerRecord {
    /// Nombre único y case-sensitive (ver [`AuthManager::register`]).
    pub name: String,
    /// Hash de la contraseña en formato `sha256$<salt_hex>$<hash_hex>`,
    /// con `hash = sha256(salt || password)`; la sal es aleatoria por
    /// registro (16 bytes → 32 chars hex) y el hash ocupa 32 bytes
    /// (64 chars hex). La contraseña NUNCA se almacena.
    pub password_hash: String,
    /// Privilegios concedidos; [`DEFAULT_PRIVILEGES`] al registrarse.
    pub privileges: Vec<String>,
}

/// Registro de jugadores en memoria: registro, autenticación, sesiones
/// y privilegios.
///
/// Todos los métodos toman `&self` (el estado vive detrás de un
/// `Mutex` interno cuyo veneno se recupera, como en `lserver`);
/// [`Clone`] produce un asa que **comparte** el estado con el original.
/// El tipo es `Send + Sync` (usable desde tareas tokio e hilos
/// dedicados).
///
/// En memoria únicamente: nada se persiste a disco en fase 6.
///
/// # Examples
///
/// ```
/// use lauth::AuthManager;
///
/// let auth = AuthManager::new();
/// auth.register("alice", "s3cret").unwrap();
/// let token = auth.authenticate("alice", "s3cret").unwrap();
/// assert_eq!(auth.session_name(&token).as_deref(), Some("alice"));
/// assert!(auth.has_privilege("alice", "interact"));
/// assert!(auth.authenticate("alice", "wrong").is_err());
/// ```
#[derive(Clone, Debug, Default)]
pub struct AuthManager {
    inner: Arc<Mutex<Inner>>,
}

/// Estado interior de [`AuthManager`] (privado).
#[derive(Debug, Default)]
struct Inner {
    /// Jugadores por nombre (`BTreeMap`: iteración determinista).
    players: BTreeMap<String, PlayerRecord>,
    /// Sesiones activas: token → nombre del dueño.
    sessions: HashMap<SessionToken, String>,
}

impl AuthManager {
    /// Crea un manager vacío.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registra un jugador nuevo con los [`DEFAULT_PRIVILEGES`].
    ///
    /// Genera una sal aleatoria de 16 bytes y guarda
    /// `sha256$<salt_hex>$<hash_hex>` con
    /// `hash = sha256(salt || password)`; la contraseña nunca se
    /// almacena. Los nombres son case-sensitive.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidName`]: el nombre no tiene entre 3 y 16 chars
    ///   (chars Unicode) o contiene caracteres que no sean
    ///   alfanuméricos, `_` o `-`.
    /// - [`Error::NameTaken`]: el nombre ya existe.
    ///
    /// La contraseña no se valida (cualquier UTF-8, incluida la vacía —
    /// desaconsejada); documentado como decisión de subset.
    ///
    /// # Examples
    ///
    /// ```
    /// use lauth::{AuthManager, Error};
    ///
    /// let auth = AuthManager::new();
    /// auth.register("bob", "pw").unwrap();
    /// assert!(matches!(auth.register("bob", "other"), Err(Error::NameTaken(_))));
    /// assert!(matches!(auth.register("x", "pw"), Err(Error::InvalidName(_))));
    /// assert_eq!(auth.list_names(), vec!["bob".to_string()]);
    /// ```
    pub fn register(&self, name: &str, password: &str) -> Result<()> {
        if !is_valid_name(name) {
            return Err(Error::InvalidName(name.to_string()));
        }
        let mut inner = lock(&self.inner);
        if inner.players.contains_key(name) {
            return Err(Error::NameTaken(name.to_string()));
        }
        let salt = hash::random_bytes(hash::SALT_LEN);
        let password_hash = hash::format_password_hash(&salt, password);
        inner.players.insert(
            name.to_string(),
            PlayerRecord {
                name: name.to_string(),
                password_hash,
                privileges: DEFAULT_PRIVILEGES.map(String::from).to_vec(),
            },
        );
        tracing::info!(player = %name, "jugador registrado");
        Ok(())
    }

    /// Verifica las credenciales y, si son correctas, emite un token de
    /// sesión [`SessionToken`].
    ///
    /// Recalcula el hash con la sal almacenada y lo compara en tiempo
    /// constante respecto al contenido (ver `hash::verify_password`).
    ///
    /// # Errors
    ///
    /// - [`Error::UnknownUser`]: no existe jugador con ese nombre
    ///   (revela existencia — inherente al esquema, ver la doc del
    ///   crate).
    /// - [`Error::WrongPassword`]: la contraseña no coincide, o el hash
    ///   almacenado está corrupto (fail closed).
    ///
    /// El token NO expira en fase 6 (sin TTL): invalíquelo con
    /// [`AuthManager::invalidate_session`] o [`AuthManager::remove`].
    ///
    /// # Examples
    ///
    /// ```
    /// use lauth::{AuthManager, Error};
    ///
    /// let auth = AuthManager::new();
    /// auth.register("carol", "pw").unwrap();
    /// let token = auth.authenticate("carol", "pw").unwrap();
    /// assert_eq!(auth.session_name(&token).as_deref(), Some("carol"));
    /// assert!(matches!(
    ///     auth.authenticate("carol", "bad"),
    ///     Err(Error::WrongPassword)
    /// ));
    /// assert!(matches!(
    ///     auth.authenticate("dave", "pw"),
    ///     Err(Error::UnknownUser(_))
    /// ));
    /// ```
    pub fn authenticate(&self, name: &str, password: &str) -> Result<SessionToken> {
        let token = SessionToken::random();
        // UN solo lock de principio a fin: la verificación + el alta de
        // la sesión son atómicos (un `remove` concurrente no puede
        // colarse entre ambos pasos). El sha256 de una contraseña es
        // microsegundos; el lock corto no justifica la ventana de
        // carrera.
        let mut inner = lock(&self.inner);
        let stored_hash = match inner.players.get(name) {
            Some(record) => record.password_hash.clone(),
            None => {
                tracing::debug!(player = %name, "fallo de autenticación: usuario desconocido");
                return Err(Error::UnknownUser(name.to_string()));
            }
        };
        if !hash::verify_password(&stored_hash, password) {
            tracing::debug!(player = %name, "fallo de autenticación: contraseña incorrecta");
            return Err(Error::WrongPassword);
        }
        inner.sessions.insert(token.clone(), name.to_string());
        tracing::info!(player = %name, "autenticación correcta");
        Ok(token)
    }

    /// Nombre del dueño de un token de sesión válido, o `None` si el
    /// token es desconocido (nunca emitido, ya invalidado, o el jugador
    /// fue eliminado).
    ///
    /// Desviación documentada del contrato (`Option<&str>` →
    /// `Option<String>`): el estado vive detrás del `Mutex` interno y
    /// devolver una referencia obligaría a quien llama a portar el
    /// guard; el clonado cuesta una string pequeña por consulta.
    ///
    /// # Examples
    ///
    /// ```
    /// use lauth::AuthManager;
    ///
    /// let auth = AuthManager::new();
    /// auth.register("erin", "pw").unwrap();
    /// let token = auth.authenticate("erin", "pw").unwrap();
    /// assert!(auth.session_name(&token).is_some());
    /// // Un token de otro manager (o fabricado) es desconocido:
    /// let other = AuthManager::new();
    /// assert!(other.session_name(&token).is_none());
    /// ```
    pub fn session_name(&self, token: &SessionToken) -> Option<String> {
        let inner = lock(&self.inner);
        inner.sessions.get(token).cloned()
    }

    /// Invalida un token de sesión (p. ej. al desconectarse un
    /// cliente). Devuelve si el token estaba activo.
    ///
    /// API adicional al contrato mínimo: sin ella los tokens vivirían
    /// para siempre (sin TTL en fase 6) y el manager filtraría memoria
    /// con cada conexión.
    ///
    /// # Examples
    ///
    /// ```
    /// use lauth::AuthManager;
    ///
    /// let auth = AuthManager::new();
    /// auth.register("frank", "pw").unwrap();
    /// let token = auth.authenticate("frank", "pw").unwrap();
    /// assert!(auth.invalidate_session(&token));
    /// assert!(auth.session_name(&token).is_none());
    /// assert!(!auth.invalidate_session(&token));
    /// ```
    pub fn invalidate_session(&self, token: &SessionToken) -> bool {
        let mut inner = lock(&self.inner);
        inner.sessions.remove(token).is_some()
    }

    /// Concede un privilegio a un jugador (idempotente: concederlo dos
    /// veces no lo duplica).
    ///
    /// # Errors
    ///
    /// - [`Error::UnknownUser`]: el jugador no existe.
    ///
    /// # Examples
    ///
    /// ```
    /// use lauth::{AuthManager, Error};
    ///
    /// let auth = AuthManager::new();
    /// auth.register("grace", "pw").unwrap();
    /// auth.grant_privilege("grace", "fly").unwrap();
    /// assert!(auth.has_privilege("grace", "fly"));
    /// assert!(matches!(
    ///     auth.grant_privilege("hank", "fly"),
    ///     Err(Error::UnknownUser(_))
    /// ));
    /// ```
    pub fn grant_privilege(&self, name: &str, privilege: &str) -> Result<()> {
        let mut inner = lock(&self.inner);
        match inner.players.get_mut(name) {
            Some(record) => {
                if !record.privileges.iter().any(|p| p == privilege) {
                    record.privileges.push(privilege.to_string());
                }
                tracing::debug!(player = %name, privilege = %privilege, "privilegio concedido");
                Ok(())
            }
            None => Err(Error::UnknownUser(name.to_string())),
        }
    }

    /// Quita un privilegio a un jugador. Devuelve si lo tenía (false si
    /// el jugador no existe o no lo tenía).
    ///
    /// # Examples
    ///
    /// ```
    /// use lauth::AuthManager;
    ///
    /// let auth = AuthManager::new();
    /// auth.register("ivan", "pw").unwrap();
    /// assert!(auth.has_privilege("ivan", "interact"));
    /// assert!(auth.revoke_privilege("ivan", "interact"));
    /// assert!(!auth.has_privilege("ivan", "interact"));
    /// assert!(!auth.revoke_privilege("ivan", "interact")); // ya quitado
    /// assert!(!auth.revoke_privilege("judy", "interact")); // usuario desconocido
    /// ```
    pub fn revoke_privilege(&self, name: &str, privilege: &str) -> bool {
        let mut inner = lock(&self.inner);
        match inner.players.get_mut(name) {
            Some(record) => {
                let before = record.privileges.len();
                record.privileges.retain(|p| p.as_str() != privilege);
                record.privileges.len() != before
            }
            None => false,
        }
    }

    /// Si el jugador tiene el privilegio (jugador desconocido →
    /// `false`).
    ///
    /// # Examples
    ///
    /// ```
    /// use lauth::AuthManager;
    ///
    /// let auth = AuthManager::new();
    /// auth.register("judy", "pw").unwrap();
    /// assert!(auth.has_privilege("judy", "interact"));
    /// assert!(!auth.has_privilege("judy", "fly"));
    /// assert!(!auth.has_privilege("nick", "interact")); // desconocido
    /// ```
    pub fn has_privilege(&self, name: &str, privilege: &str) -> bool {
        let inner = lock(&self.inner);
        inner
            .players
            .get(name)
            .is_some_and(|r| r.privileges.iter().any(|p| p == privilege))
    }

    /// Elimina un jugador e **invalida todas sus sesiones** (decisión
    /// de seguridad: eliminar un jugador no puede dejar credenciales
    /// activas). Devuelve si el jugador existía.
    ///
    /// # Examples
    ///
    /// ```
    /// use lauth::AuthManager;
    ///
    /// let auth = AuthManager::new();
    /// auth.register("judy", "pw").unwrap();
    /// let token = auth.authenticate("judy", "pw").unwrap();
    /// assert!(auth.remove("judy"));
    /// assert!(auth.session_name(&token).is_none());
    /// assert!(!auth.remove("judy"));
    /// assert!(auth.list_names().is_empty());
    /// ```
    pub fn remove(&self, name: &str) -> bool {
        let mut inner = lock(&self.inner);
        let removed = inner.players.remove(name).is_some();
        if removed {
            inner.sessions.retain(|_, owner| owner.as_str() != name);
            tracing::info!(player = %name, "jugador eliminado (sesiones invalidadas)");
        }
        removed
    }

    /// Nombres registrados, ordenados léxicamente (orden determinista;
    /// `BTreeMap`).
    ///
    /// # Examples
    ///
    /// ```
    /// use lauth::AuthManager;
    ///
    /// let auth = AuthManager::new();
    /// auth.register("zoe", "pw").unwrap();
    /// auth.register("alice", "pw").unwrap();
    /// assert_eq!(
    ///     auth.list_names(),
    ///     vec!["alice".to_string(), "zoe".to_string()]
    /// );
    /// ```
    pub fn list_names(&self) -> Vec<String> {
        let inner = lock(&self.inner);
        inner.players.keys().cloned().collect()
    }
}

/// Valida un nombre de jugador: entre 3 y 16 caracteres (chars Unicode,
/// no bytes) y cada uno alfanumérico ([`char::is_alphanumeric`]) o `_`
/// / `-`. Case-sensitive.
///
/// Política más estricta que upstream Luanti (que no fija conjunto de
/// caracteres); documentada en la doc del crate.
fn is_valid_name(name: &str) -> bool {
    let len = name.chars().count();
    (NAME_MIN..=NAME_MAX).contains(&len)
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '-')
}

/// Bloquea el estado interno recuperando el veneno: un pánico con el
/// lock tomado no destruye el registro (misma política que `lserver`).
///
/// [`PoisonError::into_inner`]: std::sync::PoisonError::into_inner
fn lock(inner: &Mutex<Inner>) -> MutexGuard<'_, Inner> {
    match inner.lock() {
        Ok(guard) => guard,
        Err(poisoned) => {
            tracing::warn!("lauth: mutex interno envenenado; se recupera el estado");
            poisoned.into_inner()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manager_with_player(name: &str, password: &str) -> AuthManager {
        let auth = AuthManager::new();
        auth.register(name, password).unwrap();
        auth
    }

    #[test]
    fn register_and_authenticate_ok() {
        let auth = manager_with_player("alice", "s3cret");
        let token = auth.authenticate("alice", "s3cret").unwrap();
        assert_eq!(auth.session_name(&token).as_deref(), Some("alice"));
    }

    #[test]
    fn authenticate_wrong_password() {
        let auth = manager_with_player("bob", "pw");
        let err = auth.authenticate("bob", "wrong").unwrap_err();
        assert!(matches!(err, Error::WrongPassword));
    }

    #[test]
    fn authenticate_unknown_user() {
        let auth = AuthManager::new();
        assert!(matches!(
            auth.authenticate("ghost", "pw"),
            Err(Error::UnknownUser(_))
        ));
    }

    #[test]
    fn duplicate_registration_rejected() {
        let auth = manager_with_player("carol", "pw");
        assert!(matches!(
            auth.register("carol", "other"),
            Err(Error::NameTaken(_))
        ));
        // El registro rechazado no altera el estado.
        assert_eq!(auth.list_names(), vec!["carol".to_string()]);
    }

    #[test]
    fn invalid_names_rejected() {
        let auth = AuthManager::new();
        let bad = [
            "",                       // vacío
            "a",                      // 1 char
            "ab",                     // 2 chars (corto)
            "nombre_muy_largo_12345", // > 16 chars (largo)
            "a b",                    // espacio
            "no!peut",                // '!'
            "mundo@x",                // '@'
            "tab\tnada",              // tabulador
            "ñandú!",                 // char inválido al final
        ];
        for name in bad {
            assert!(
                matches!(auth.register(name, "pw"), Err(Error::InvalidName(_))),
                "el nombre {name:?} debería ser inválido"
            );
        }
        assert!(auth.list_names().is_empty());
    }

    #[test]
    fn valid_names_accepted() {
        let auth = AuthManager::new();
        // Fronteras: 3 y 16 chars; alfanuméricos, '_' y '-'.
        assert!(auth.register("abc", "pw").is_ok());
        assert!(auth.register("a_b-c", "pw").is_ok());
        assert!(auth.register("Player_1", "pw").is_ok());
        // Alfanumérico Unicode ('ñ' es letra): aceptado (documentado).
        assert!(auth.register("ñandú", "pw").is_ok());
        let sixteen = "a".repeat(16);
        assert!(auth.register(&sixteen, "pw").is_ok());
        let seventeen = "a".repeat(17);
        assert!(matches!(
            auth.register(&seventeen, "pw"),
            Err(Error::InvalidName(_))
        ));
        // abc, a_b-c, Player_1, ñandú y el de 16 chars: 5 válidos.
        assert_eq!(auth.list_names().len(), 5);
    }

    #[test]
    fn names_are_case_sensitive() {
        let auth = AuthManager::new();
        auth.register("Alice", "pw").unwrap();
        assert!(matches!(
            auth.authenticate("alice", "pw"),
            Err(Error::UnknownUser(_))
        ));
        // "alice" es un nombre DISTINTO de "Alice": se registra aparte.
        auth.register("alice", "pw").unwrap();
        assert_eq!(auth.list_names().len(), 2);
    }

    #[test]
    fn privileges_grant_check_revoke() {
        let auth = manager_with_player("dave", "pw");
        assert!(auth.has_privilege("dave", "interact")); // default
        assert!(!auth.has_privilege("dave", "fly"));
        auth.grant_privilege("dave", "fly").unwrap();
        assert!(auth.has_privilege("dave", "fly"));
        assert!(auth.revoke_privilege("dave", "fly"));
        assert!(!auth.has_privilege("dave", "fly"));
        assert!(!auth.revoke_privilege("dave", "fly")); // ya quitado
        assert!(auth.has_privilege("dave", "interact")); // intacto
    }

    #[test]
    fn privileges_unknown_user() {
        let auth = AuthManager::new();
        assert!(!auth.has_privilege("ghost", "interact"));
        assert!(!auth.revoke_privilege("ghost", "interact"));
        assert!(matches!(
            auth.grant_privilege("ghost", "fly"),
            Err(Error::UnknownUser(_))
        ));
    }

    #[test]
    fn remove_player_invalidates_sessions() {
        let auth = manager_with_player("erin", "pw");
        let token = auth.authenticate("erin", "pw").unwrap();
        assert!(auth.remove("erin"));
        // Las sesiones del jugador eliminado dejan de resolver.
        assert!(auth.session_name(&token).is_none());
        assert!(!auth.remove("erin"));
        assert!(auth.list_names().is_empty());
        // Re-registro posible (nombre liberado), con sal nueva y token
        // nuevo.
        auth.register("erin", "pw").unwrap();
        let token2 = auth.authenticate("erin", "pw").unwrap();
        assert_ne!(token, token2);
        assert_eq!(auth.session_name(&token2).as_deref(), Some("erin"));
        assert!(auth.session_name(&token).is_none());
    }

    #[test]
    fn session_token_valid_vs_unknown() {
        let auth = manager_with_player("frank", "pw");
        let token = auth.authenticate("frank", "pw").unwrap();
        assert_eq!(auth.session_name(&token).as_deref(), Some("frank"));

        // Token desconocido: uno emitido por otro manager no vale aquí.
        let other = manager_with_player("grace", "pw");
        let other_token = other.authenticate("grace", "pw").unwrap();
        assert!(auth.session_name(&other_token).is_none());
        assert!(other.session_name(&token).is_none());

        // Token nunca emitido (fabricado con bytes aleatorios): también
        // desconocido.
        let fake = SessionToken::random();
        assert!(auth.session_name(&fake).is_none());
    }

    #[test]
    fn two_sessions_same_user_both_valid() {
        let auth = manager_with_player("heidi", "pw");
        let t1 = auth.authenticate("heidi", "pw").unwrap();
        let t2 = auth.authenticate("heidi", "pw").unwrap();
        assert_ne!(t1, t2); // tokens distintos por authenticate
        assert_eq!(auth.session_name(&t1).as_deref(), Some("heidi"));
        assert_eq!(auth.session_name(&t2).as_deref(), Some("heidi"));
        assert!(auth.invalidate_session(&t1));
        assert!(auth.session_name(&t1).is_none());
        assert!(auth.session_name(&t2).is_some());
    }

    #[test]
    fn same_password_two_users_different_sal_both_authenticate() {
        // La misma contraseña en dos cuentas: los hashes almacenados
        // difieren (sals aleatorias distintas — verificado a nivel de
        // hash en `hash::tests::salts_are_random`) y ambos autentican.
        let auth = AuthManager::new();
        auth.register("ivan", "same-password").unwrap();
        auth.register("judy", "same-password").unwrap();
        assert!(auth.authenticate("ivan", "same-password").is_ok());
        assert!(auth.authenticate("judy", "same-password").is_ok());
        // Cuentas independientes: privilegios separados.
        auth.grant_privilege("ivan", "fly").unwrap();
        assert!(auth.has_privilege("ivan", "fly"));
        assert!(!auth.has_privilege("judy", "fly"));
    }

    #[test]
    fn list_names_deterministic_sorted() {
        let auth = AuthManager::new();
        for name in ["zoe", "alice", "mallory", "bob"] {
            auth.register(name, "pw").unwrap();
        }
        assert_eq!(
            auth.list_names(),
            ["alice", "bob", "mallory", "zoe"].map(String::from)
        );
    }

    #[test]
    fn clone_shares_state() {
        let auth = manager_with_player("karl", "pw");
        let clone = auth.clone();
        clone.register("lisa", "pw").unwrap();
        assert!(auth.has_privilege("lisa", "interact"));
        let token = auth.authenticate("karl", "pw").unwrap();
        assert_eq!(clone.session_name(&token).as_deref(), Some("karl"));
        clone.grant_privilege("karl", "fly").unwrap();
        assert!(auth.has_privilege("karl", "fly"));
        assert!(auth.remove("karl"));
        // ... y el clone ve la eliminación (estado compartido): solo
        // queda "lisa".
        assert_eq!(auth.list_names(), vec!["lisa".to_string()]);
    }

    #[test]
    fn empty_password_allowed_but_discouraged() {
        // Decisión documentada: la contraseña no se valida.
        let auth = AuthManager::new();
        auth.register("mallory2", "").unwrap();
        assert!(auth.authenticate("mallory2", "").is_ok());
        assert!(auth.authenticate("mallory2", "x").is_err());
    }

    #[test]
    fn error_messages_do_not_leak_secrets() {
        let auth = manager_with_player("mona", "sup3rs3cr3t");
        let err = auth.authenticate("mona", "wrong").unwrap_err();
        let msg = err.to_string();
        assert!(!msg.contains("sup3rs3cr3t"));
        let token = auth.authenticate("mona", "sup3rs3cr3t").unwrap();
        // Debug del token va enmascarado.
        assert!(!format!("{token:?}").contains(&token.to_string()));
    }

    #[test]
    fn auth_manager_is_send_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<AuthManager>();
        assert_send_sync::<SessionToken>();
        assert_send_sync::<PlayerRecord>();
        assert_send_sync::<Error>();
    }
}
