//! Configuración del cliente headless: [`ClientConfig`] y las constantes del
//! protocolo que el cliente anuncia en `TOSERVER_INIT` y valida contra el
//! `TOCLIENT_HELLO` del servidor durante el handshake.

use std::net::SocketAddr;
use std::time::Duration;

/// Puerto por defecto del servidor Luanti: 30000.
///
/// Luanti histórico usa `30000` para su servidor dedicado (ver
/// `doc/protocol.txt` upstream). La constante se replica aquí —en vez de
/// importarla de `lserver`— porque `lclient` NO depende de `lserver`
/// (`AGENTS.md` §1: ownership por crate); la unificación en `lnet` es objetivo
/// de la fase 5.
pub const DEFAULT_PORT: u16 = 30000;

/// Nombre de jugador por defecto que anuncia el `TOSERVER_INIT`.
pub const DEFAULT_PLAYER_NAME: &str = "rust_client";

/// Timeout de lectura por defecto de [`ClientConfig::read_timeout`]: 5 s.
///
/// Suficiente para un servidor local y corto bastante para que un bucle de
/// recepción detecte una conexión muerta sin colgarse. Los tests usan
/// timeouts mucho menores vía [`ClientConfig::with_read_timeout`].
pub const DEFAULT_READ_TIMEOUT: Duration = Duration::from_secs(5);

/// Timeout de lectura por defecto de [`ClientConfig::login_timeout`]: 10 s.
///
/// La respuesta al login (`TOCLIENT_LOGIN_OK` o `TOCLIENT_ACCESS_DENIED`)
/// puede tardar más que un mensaje cualquiera del bucle normal porque el
/// servidor verifica las credenciales contra su almacén (`lauth`). Mismo
/// patrón que [`DEFAULT_READ_TIMEOUT`]: generoso en producción, inyectable en
/// tests vía [`ClientConfig::with_login_timeout`] (un timeout corto permite
/// probar el camino de [`Error::LoginTimeout`](crate::Error::LoginTimeout)
/// sin esperar 10 s).
///
/// [`Error::LoginTimeout`]: crate::Error::LoginTimeout
pub const DEFAULT_LOGIN_TIMEOUT: Duration = Duration::from_secs(10);

/// Versión del formato de serialización que el cliente soporta (la anuncia en
/// `TOSERVER_INIT.serialization_ver`; C++: `SER_FMT_VER_HIGHEST_READ`).
///
/// El subset de la migración habla el formato bulk `serialize_bulk(2, 1)` de
/// `lmap` (el de `TOCLIENT_BLOCKDATA`, 16 KiB/bloque), que corresponde a la
/// versión 1. Un `TOCLIENT_HELLO` con `serialization_ver` mayor se rechaza:
/// el cliente no sabría decodificarlo (verificado contra la compuerta de
/// versión de `lserver`, que aplica la regla simétrica).
pub const SERIALIZATION_VERSION: u8 = 1;

/// Versión mínima de protocolo de red que anuncia el cliente (inclusive).
///
/// El contrato de la fase 4 fija el rango anunciado `1..=7`: cubre el rango
/// por defecto de `lserver` (`1..=8`), de modo que la negociación
/// `proto_version = min(client.max, server.max)` despliega `7`.
pub const PROTOCOL_VERSION_MIN: u16 = 1;

/// Versión máxima de protocolo de red que anuncia el cliente (inclusive).
///
/// Ver [`PROTOCOL_VERSION_MIN`]: rango `1..=7` del contrato de la fase 4.
pub const PROTOCOL_VERSION_MAX: u16 = 7;

/// Invariante del rango anunciado, verificada en tiempo de compilación
/// (mismo idiom que `lworldgen::settings`).
const _: () = assert!(PROTOCOL_VERSION_MIN <= PROTOCOL_VERSION_MAX);

/// Configuración del cliente headless.
///
/// Por defecto conecta a `127.0.0.1:30000` (puerto de Luanti) como jugador
/// `"rust_client"`, con un timeout de lectura de 5 s y **sin credenciales**
/// (flujo de las fases 4-5: servidores con `auth.enabled = false`). Los
/// constructores `with_*` son encadenables.
///
/// El handshake que usa esta configuración está documentado en
/// [`Client::connect`](crate::Client::connect).
///
/// [`Client::connect`]: crate::Client::connect
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientConfig {
    /// Dirección IP y puerto del servidor al que conectar (TCP).
    pub server_addr: SocketAddr,
    /// Nombre de jugador que anuncia el `TOSERVER_INIT` (C++: `playerName`).
    pub player_name: String,
    /// Timeout de cada lectura de frame del servidor
    /// ([`Client::read_message`](crate::Client::read_message)). El cliente
    /// nunca bloquea para siempre: al expirar, la lectura devuelve
    /// [`Error::Timeout`](crate::Error::Timeout) y la conexión se cierra.
    ///
    /// [`Client::read_message`]: crate::Client::read_message
    pub read_timeout: Duration,
    /// Nombre de usuario para el login opcional post-handshake
    /// (fase 6, ola 2; se envía en [`lnet::TOSERVER_LOGIN`]).
    ///
    /// Semántica: el login SOLO se intenta si [`username`] y [`password`]
    /// son ambos `Some` (conjunto completo de credenciales vía
    /// [`ClientConfig::with_credentials`]). Si falta cualquiera de las dos
    /// (por defecto: ambas son `None`), el cliente NO hace login y se
    /// comporta exactamente como en las fases 4-5 (servidores con
    /// `auth.enabled = false`): cero regresiones. Un servidor con auth ON
    /// rechazará al cliente que no mande login —eso lo aplica el servidor,
    /// no el cliente—; este campo solo permite que el cliente PUEDA hacerlo.
    ///
    /// **Advertencia de seguridad (honestidad documentada)**: la contraseña
    /// viaja EN CLARO por TCP hasta la fase 7 (SRP-6a/TLS upstream; ver
    /// `NOTES.md` y [`lnet::ToServerLogin`]). Es el subset Rust↔Rust de la
    /// ola 2: no activar credenciales en redes no confiables.
    ///
    /// [`username`]: ClientConfig::username
    /// [`password`]: ClientConfig::password
    pub username: Option<String>,
    /// Contraseña del login opcional post-handshake (fase 6, ola 2).
    ///
    /// Viaja EN CLARO por TCP (ver la advertencia de seguridad de
    /// [`username`](ClientConfig::username) y [`lnet::ToServerLogin`]): la auth
    /// upstream es SRP-6a (la contraseña nunca viaja en claro) y SRP-6a/TLS
    /// es fase 7; este subset es Rust↔Rust. El servidor verifica contra
    /// `lauth` (en reposo hashea con `sha256(salt||password)`, pero EN LA RED
    /// no hay protección en tránsito).
    pub password: Option<String>,
    /// Timeout de la respuesta al login (`TOCLIENT_LOGIN_OK` /
    /// `TOCLIENT_ACCESS_DENIED` tras [`lnet::TOSERVER_LOGIN`]). Por defecto
    /// [`DEFAULT_LOGIN_TIMEOUT`] (10 s). Al expirar, [`Client::connect`]
    /// devuelve [`Error::LoginTimeout`](crate::Error::LoginTimeout) y la
    /// conexión queda cerrada (el cliente se descarta).
    ///
    /// Separado de [`read_timeout`](Self::read_timeout) porque la etapa de
    /// login es puntual y el servidor puede tardar en verificar credenciales;
    /// los tests inyectan un valor corto vía
    /// [`ClientConfig::with_login_timeout`] para probar el timeout sin
    /// esperas largas.
    ///
    /// [`Error::LoginTimeout`]: crate::Error::LoginTimeout
    pub login_timeout: Duration,
}

impl Default for ClientConfig {
    /// Configuración por defecto: `127.0.0.1:30000`, jugador
    /// `"rust_client"`, timeout de lectura 5 s, timeout de login 10 s y
    /// **sin credenciales** (sin login: flujo de las fases 4-5).
    fn default() -> Self {
        Self {
            server_addr: SocketAddr::from(([127, 0, 0, 1], DEFAULT_PORT)),
            player_name: DEFAULT_PLAYER_NAME.to_owned(),
            read_timeout: DEFAULT_READ_TIMEOUT,
            username: None,
            password: None,
            login_timeout: DEFAULT_LOGIN_TIMEOUT,
        }
    }
}

impl ClientConfig {
    /// Crea una configuración que conecta a `server_addr`, dejando el resto
    /// de los campos con sus valores por defecto.
    pub fn new(server_addr: SocketAddr) -> Self {
        Self {
            server_addr,
            ..Self::default()
        }
    }

    /// Configuración en `127.0.0.1` con el puerto indicado.
    ///
    /// Útil para tests: con `port = 0` el sistema operativo asigna un puerto
    /// efímero (el mock de los tests de integración bindea en `127.0.0.1:0` y
    /// lee la dirección real del `TcpListener`).
    pub fn with_port(port: u16) -> Self {
        Self::new(SocketAddr::from(([127, 0, 0, 1], port)))
    }

    /// Fija el nombre de jugador y devuelve la configuración para encadenar.
    pub fn with_player_name(mut self, player_name: impl Into<String>) -> Self {
        self.player_name = player_name.into();
        self
    }

    /// Fija el timeout de lectura de frames y devuelve la configuración para
    /// encadenar.
    pub fn with_read_timeout(mut self, read_timeout: Duration) -> Self {
        self.read_timeout = read_timeout;
        self
    }

    /// Fija las credenciales del login opcional (fase 6, ola 2) y devuelve la
    /// configuración para encadenar.
    ///
    /// Ambas se fijan JUNTAS a propósito: el login solo se intenta con el
    /// par completo (ver [`username`](ClientConfig::username)); con este builder es
    /// imposible dejar un conjunto a medias. **Advertencia de seguridad**: la
    /// password viaja EN CLARO por TCP hasta la fase 7 (SRP-6a/TLS); ver la
    /// doc de los campos.
    pub fn with_credentials(
        mut self,
        username: impl Into<String>,
        password: impl Into<String>,
    ) -> Self {
        self.username = Some(username.into());
        self.password = Some(password.into());
        self
    }

    /// Fija el timeout de la respuesta al login y devuelve la configuración
    /// para encadenar. Útil en tests para probar [`Error::LoginTimeout`]
    /// (por defecto [`DEFAULT_LOGIN_TIMEOUT`]).
    ///
    /// [`Error::LoginTimeout`]: crate::Error::LoginTimeout
    pub fn with_login_timeout(mut self, login_timeout: Duration) -> Self {
        self.login_timeout = login_timeout;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_luanti_port_and_rust_client() {
        let config = ClientConfig::default();
        assert_eq!(config.server_addr.port(), DEFAULT_PORT);
        assert_eq!(config.server_addr.ip().to_string(), "127.0.0.1");
        assert_eq!(config.player_name, DEFAULT_PLAYER_NAME);
        assert_eq!(config.read_timeout, DEFAULT_READ_TIMEOUT);
    }

    #[test]
    fn default_has_no_credentials_and_10s_login_timeout() {
        // Política de la ola 2: SIN credenciales por defecto (el flujo de las
        // fases 4-5 no cambia); el login es opt-in.
        let config = ClientConfig::default();
        assert_eq!(config.username, None);
        assert_eq!(config.password, None);
        assert_eq!(config.login_timeout, DEFAULT_LOGIN_TIMEOUT);
        assert_eq!(DEFAULT_LOGIN_TIMEOUT, Duration::from_secs(10));
    }

    #[test]
    fn with_port_zero_is_ephemeral() {
        let config = ClientConfig::with_port(0);
        assert_eq!(config.server_addr.port(), 0);
        assert!(config.server_addr.ip().is_loopback());
        // El resto conserva los defaults.
        assert_eq!(config.player_name, DEFAULT_PLAYER_NAME);
        assert_eq!(config.username, None);
        assert_eq!(config.password, None);
    }

    #[test]
    fn builders_are_chainable() {
        let config = ClientConfig::with_port(1234)
            .with_player_name("alice")
            .with_read_timeout(Duration::from_millis(250));
        assert_eq!(config.server_addr.port(), 1234);
        assert_eq!(config.player_name, "alice");
        assert_eq!(config.read_timeout, Duration::from_millis(250));
    }

    #[test]
    fn with_credentials_sets_the_pair_together() {
        // El builder fija username y password JUNTOS (imposible dejar medias:
        // el login solo se intenta con el par completo).
        let config = ClientConfig::default().with_credentials("alice", "s3cret!");
        assert_eq!(config.username.as_deref(), Some("alice"));
        assert_eq!(config.password.as_deref(), Some("s3cret!"));
        // El resto de campos se conserva.
        assert_eq!(config.player_name, DEFAULT_PLAYER_NAME);
        assert_eq!(config.login_timeout, DEFAULT_LOGIN_TIMEOUT);
    }

    #[test]
    fn with_login_timeout_is_chainable() {
        let config = ClientConfig::default().with_login_timeout(Duration::from_millis(300));
        assert_eq!(config.login_timeout, Duration::from_millis(300));
    }

    #[test]
    fn protocol_constants_match_phase4_contract() {
        // Contrato de la fase 4: INIT con serialización 1 y proto 1..=7;
        // el rango por defecto de lserver (1..=8) debe quedar cubierto.
        assert_eq!(SERIALIZATION_VERSION, 1);
        assert_eq!(PROTOCOL_VERSION_MIN, 1);
        assert_eq!(PROTOCOL_VERSION_MAX, 7);
        // El invariante min <= max vive en el `const assert!` del módulo.
    }
}
