//! Configuración del servidor dedicado.
//!
//! [`ServerConfig`] reúne los parámetros ajustables del servidor: la
//! dirección de bind de red, el rango de protocolo de red y la versión del
//! formato de serialización que el servidor soporta (compuerta de versión
//! del handshake `TOSERVER_INIT`, fase 2), la semilla del mundo, el radio
//! de streaming del área de spawn, el directorio de mods (fase 4) y los
//! flags de las features opt-in de la fase 5 (`lighting_enabled`,
//! `chat_enabled`, `save_enabled`, `world_dir`).
//!
//! Fase 6 (ola 2): añade [`ServerConfig::auth_enabled`] (login de jugadores
//! tras el handshake, gate de `TOSERVER_LOGIN`), [`ServerConfig::daynight_enabled`]
//! + [`ServerConfig::daynight_time_speed`] (ciclo día/noche con
//! [`llight::DayNightCycle`] y difusión `TOCLIENT_TIME_OF_DAY`) y
//! [`ServerConfig::mod_runtime`] (selección del backend de scripts de los
//! mods: `"luau"` o `"wasm"`).
//!
//! Fase 5: [`ServerConfig::from_settings`] proyecta los ajustes del motor
//! ([`lsettings::Settings`], archivo `luanti.toml`) sobre la configuración
//! del servidor; los defaults de ambos lados coinciden (toda feature nueva
//! viene apagada por defecto, política del propietario).

use std::net::SocketAddr;
use std::path::PathBuf;

use tracing::warn;

/// Puerto por defecto del servidor Luanti.
///
/// Luanti histórico usa `30000` para su servidor dedicado (ver
/// `doc/protocol.txt` upstream, que se conecta a `port = 30000`).
pub const DEFAULT_PORT: u16 = 30000;

/// Versión mínima de protocolo de red soportada por defecto (inclusive).
///
/// El cliente de los tests de fase 1 anuncia `min_proto_version = 1`, así
/// que el rango por defecto debe cubrirlo.
pub const DEFAULT_PROTO_MIN: u16 = 1;

/// Versión máxima de protocolo de red soportada por defecto (inclusive).
///
/// El rango por defecto `1..=8` debe aceptar al cliente de los tests de
/// fase 1, que anuncia `max_proto_version = 7`.
pub const DEFAULT_PROTO_MAX: u16 = 8;

/// Versión del formato de serialización que el servidor despliega por
/// defecto (la anuncia en `TOCLIENT_HELLO.serialization_ver`).
pub const DEFAULT_SERIALIZATION_VER: u8 = 1;

/// Radio de streaming del área de spawn por defecto, en bloques.
///
/// Con radio `r` el servidor envía los bloques de las columnas
/// `(bx, bz)` con `|bx|, |bz| <= r` tras el handshake. `0` desactiva el
/// streaming.
pub const DEFAULT_GEN_RADIUS: u16 = 2;

/// Semilla del mundo por defecto para la generación de terreno
/// (`lworldgen`).
pub const DEFAULT_SEED: u64 = 0;

/// Directorio de mods por defecto (fase 4), relativo al CWD del proceso.
///
/// Si el directorio no existe, el servidor loguea y arranca SIN mods: un
/// directorio de mods ausente o ilegible NUNCA hace fallar el arranque
/// (ver [`ServerConfig::mods_dir`]).
pub const DEFAULT_MODS_DIR: &str = "mods";

/// Intervalo de envío recomendado que anuncia `TOCLIENT_AUTH_ACCEPT`
/// (fase 3).
///
/// Upstream escribe el ajuste `dedicated_server_step` (el writer es
/// `Server::acceptAuth` en `src/server.cpp`, master:
/// `g_settings->getFloat("dedicated_server_step")`). Este subset fija `0.1`
/// segundos — el mismo periodo que el loop de tick del mundo
/// ([`DEFAULT_WORLD_TICK_INTERVAL`], 10 Hz)— y lo documenta como constante
/// fija (no hay archivo de ajustes en la migración).
pub const DEFAULT_RECOMMENDED_SEND_INTERVAL: f32 = 0.1;

/// Periodo del loop de tick de mundo (node timers, fase 3): 100 ms = 10 Hz.
///
/// El loop (ver [`crate::timers::world_tick_loop`], lanzado por
/// [`crate::Server::run`]) avanza el reloj de [`lmap::NodeTimers`] por el
/// delta real transcurrido en cada tick de `tokio::time::interval` con este
/// periodo. Coincide con [`DEFAULT_RECOMMENDED_SEND_INTERVAL`], igual que
/// upstream usa `dedicated_server_step` para el intervalo recomendado de
/// envío.
pub const DEFAULT_WORLD_TICK_INTERVAL: std::time::Duration = std::time::Duration::from_millis(100);

/// Configuración del servidor dedicado.
///
/// Por defecto escucha en `127.0.0.1:30000` (puerto de Luanti, sólo local)
/// con protocolo de red `1..=8`, versión de serialización 1, streaming del
/// área de spawn activado (radio 2 bloques) y semilla 0. Usa
/// [`ServerConfig::with_port`] para elegir puerto (p. ej. `0` para uno
/// efímero en tests) y los constructores `with_*` para ajustar el resto;
/// todos son encadenables.
///
/// # Compuerta de versión + handshake INIT2/auth (fases 2 y 3)
///
/// Al recibir `TOSERVER_INIT` el servidor aplica, en orden:
///
/// 1. Si `client.serialization_ver > serialization_ver`, rechaza con
///    `TOCLIENT_ACCESS_DENIED` código `SERVER_ACCESSDENIED_WRONG_VERSION`
///    y cierra la conexión (el servidor no puede leer un formato de
///    serialización más nuevo que el que despliega).
/// 2. Si la intersección de rangos
///    `[max(client.min_proto_version, proto_min),
///    min(client.max_proto_version, proto_max)]`
///    está vacía (límite inferior > límite superior), el mismo rechazo.
///    Un rango de cliente invertido (`min > max`) cae aquí sin pánico.
/// 3. Si no, responde `TOCLIENT_HELLO` con
///    `proto_version = min(client.max_proto_version, proto_max)` (la cima
///    de la intersección) y `auth_methods = AUTH_MECHANISM_NONE`
///    solamente (subset fase 3: SRP y legacy password se difieren según
///    `NOTES.md`), seguido de `TOCLIENT_AUTH_ACCEPT` (aceptación de auth
///    inmediata; ver [`crate::Server`] y `build_auth_accept`).
/// 4. Espera el `TOSERVER_INIT2` del cliente (ACK de `TOCLIENT_AUTH_ACCEPT`
///    según upstream) y, solo tras recibirlo, streamea el área de spawn con
///    `TOCLIENT_BLOCKDATA` si [`ServerConfig::gen_radius`] > 0 (generación
///    paralela con rayon; ver [`crate::streaming`]).
///
/// Tras el handshake, el subset fase 4 acepta [`lnet::TOSERVER_EDIT_NODE`]
/// (edición de nodos: el servidor aplica el cambio al `Map` y difunde
/// `TOCLIENT_ADDNODE` a todos los clientes; ver [`crate::server`]).
/// Cualquier otro frame posterior cierra la conexión (logueada, nunca
/// pánico).
///
/// Nota: ya no deriva `Copy` porque [`ServerConfig::mods_dir`] y
/// [`ServerConfig::world_dir`] son [`PathBuf`]; la config se mueve o se
/// comparte por referencia.
///
/// # Features opt-in (fase 5)
///
/// [`ServerConfig::lighting_enabled`], [`ServerConfig::chat_enabled`] y
/// [`ServerConfig::save_enabled`] son los gates de las features de la fase
/// 5 (todas `false` por defecto, política del propietario): la
/// iluminación completa en `param1`, el chat por cable y la persistencia
/// del mapa. [`ServerConfig::from_settings`] los proyecta desde
/// [`lsettings::Settings`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerConfig {
    /// Dirección IP y puerto a los que se bindea el listener TCP.
    pub bind_addr: SocketAddr,
    /// Versión mínima de protocolo de red soportada (inclusive).
    pub proto_min: u16,
    /// Versión máxima de protocolo de red soportada (inclusive).
    pub proto_max: u16,
    /// Versión del formato de serialización que el servidor despliega
    /// (u8). Un cliente que anuncie una versión mayor es rechazado con
    /// `SERVER_ACCESSDENIED_WRONG_VERSION`.
    pub serialization_ver: u8,
    /// Radio de streaming del área de spawn, en bloques: tras el handshake
    /// se envían los bloques de las columnas `(bx, bz)` con
    /// `|bx|, |bz| <= gen_radius`. `0` desactiva el streaming.
    ///
    /// Nota: el radio efectivo se limita a `i16::MAX` (las coordenadas de
    /// bloque son `i16` en [`lcore::V3S`]); los radios grandes consumen
    /// mucha memoria y tiempo de generación.
    pub gen_radius: u16,
    /// Semilla del mundo para la generación de terreno (`lworldgen`).
    pub seed: u64,
    /// Directorio de mods que carga el servidor al arrancar (fase 4).
    ///
    /// [`crate::Server::run`] lanza el hilo dedicado de mods (módulo
    /// interno `crate::mods`), que carga los subdirectorios con `mod.toml`
    /// desde aquí vía [`lmods::ModRegistry::load_all`]. Si el directorio no
    /// existe (o no se puede leer), se loguea y el servidor sigue SIN
    /// mods: el arranque nunca falla por esto. Por defecto
    /// [`DEFAULT_MODS_DIR`] (`"mods"`, relativo al CWD).
    pub mods_dir: PathBuf,
    /// Gate de la iluminación completa (`param1`, propagación; fase 5).
    ///
    /// Con `true`, [`llight::propagate_light`] se aplica a los bloques del
    /// área de spawn recién generados y a cada edición de nodo aplicada
    /// (clientes y mods) ANTES de serializar/difundir. Con `false`
    /// (default, política opt-in) el camino es idéntico al de las fases
    /// anteriores: `param1` sin tocar.
    pub lighting_enabled: bool,
    /// Gate del chat por cable (fase 5).
    ///
    /// Con `true`, `TOSERVER_CHAT_MESSAGE` se valida (contenido ≤ 512 bytes
    /// UTF-8, `sender` corregido al jugador autenticado de la conexión) y se
    /// difunde `TOCLIENT_CHAT_MESSAGE` a todos los clientes (incluido el
    /// emisor); los comandos `Chat` de mods también se difunden (con
    /// `sender` = nombre del mod). Con `false` (default, política opt-in)
    /// los mensajes se loguean e ignoran y el chat de mods solo se loguea
    /// (comportamiento de la fase 4).
    pub chat_enabled: bool,
    /// Gate de la persistencia del mapa (fase 5).
    ///
    /// Con `true`, [`Server::run`](crate::Server::run) carga el mundo de
    /// [`Self::world_dir`] al arrancar (si el directorio existe) y lo guarda
    /// al apagar, ANTES del shutdown de mods (mecanismo: `lpersist`). Con
    /// `false` (default, política opt-in) hay cero escrituras en disco.
    pub save_enabled: bool,
    /// Directorio del mundo persistido (fase 5), relativo al CWD del
    /// proceso.
    ///
    /// Lo usan [`Server::run`](crate::Server::run) (carga al arrancar,
    /// guardado al apagar) vía `lpersist::WorldStorage` cuando
    /// [`Self::save_enabled`] está activo. Por defecto coincide con
    /// [`lsettings::WorldSettings::default`] (`"world"`): misma fuente de
    /// verdad que el archivo de ajustes.
    pub world_dir: PathBuf,
    /// Gate del login de jugadores (fase 6, ola 2; ajuste `auth.enabled`).
    ///
    /// Con `true`, tras el `TOSERVER_INIT2` el servidor espera un
    /// `TOSERVER_LOGIN` (con timeout, ver
    /// [`DEFAULT_LOGIN_TIMEOUT`](crate::server::DEFAULT_LOGIN_TIMEOUT)) y
    /// verifica las credenciales contra [`lauth::AuthManager`]: éxito →
    /// `TOCLIENT_LOGIN_OK` y la conexión queda autorizada (edición/chat
    /// permitidos; antes del login las acciones se descartan); fallo →
    /// `TOCLIENT_ACCESS_DENIED` (`SERVER_ACCESSDENIED_WRONG_PASSWORD`) y
    /// cierre. Un usuario desconocido se AUTO-REGISTRA en su primer login
    /// (simplificación documentada: el registro explícito de upstream es
    /// fase 7). Con `false` (default, política opt-in) el flujo es el de
    /// las fases 1-5: ningún login se espera ni se exige.
    ///
    /// # Advertencia de seguridad (honestidad por encima de todo)
    ///
    /// Con este gate activo la contraseña viaja **EN CLARO** por TCP: el
    /// crate `lsecure` implementa SRP-6a+TLS pero su cableado al servidor
    /// dedicado no está en `master`. En reposo `lauth` hashea con
    /// `sha256(salt||password)`, pero el cable no cifra. **No activar en
    /// redes no confiables.**
    pub auth_enabled: bool,
    /// Gate del ciclo día/noche (fase 6, ola 2; ajuste `daynight.enabled`).
    ///
    /// Con `true`, [`Server::run`](crate::Server::run) avanza un
    /// [`llight::DayNightCycle`] en el loop de tick de mundo (gate
    /// [`Self::daynight_time_speed`]) y difunde `TOCLIENT_TIME_OF_DAY` a
    /// los clientes (al terminar el streaming de cada conexión y
    /// periódicamente, ver
    /// [`TIME_OF_DAY_BROADCAST_INTERVAL`](crate::server::TIME_OF_DAY_BROADCAST_INTERVAL)).
    /// La hora se consulta con [`Server::daynight_time`](crate::Server::daynight_time).
    /// Con `false` (default, política opt-in) el ciclo nunca avanza y no se
    /// difunde nada (comportamiento de las fases 1-5).
    pub daynight_enabled: bool,
    /// Minutos de juego por minuto real del ciclo día/noche (fase 6; ajuste
    /// `daynight.time_speed`, espejo del `time_speed` upstream de
    /// `src/defaultsettings.cpp`, default `72`).
    ///
    /// El loop de tick avanza el [`llight::DayNightCycle`] con
    /// `dtime * (time_speed / 72.0)` segundos por tick: con `72` (default)
    /// un día de mundo dura [`llight::DEFAULT_DAY_LENGTH_SECONDS`] = 1200 s
    /// reales (20 min; verificado en `src/environment.cpp` y
    /// `src/defaultsettings.cpp` upstream, documentado en `llight::daynight`).
    /// `0` congela el tiempo (mismo comportamiento que upstream con
    /// `time_speed = 0`).
    ///
    /// Por defecto coincide con
    /// [`lsettings::DayNightSettings::default`]: misma fuente de verdad que
    /// el archivo de ajustes.
    pub daynight_time_speed: u32,
    /// Runtime de scripts de los mods (fase 6, ola 2; ajuste
    /// `mods.runtime`): `"luau"` (default) o `"wasm"`.
    ///
    /// Lo usa el hilo dedicado de mods (módulo interno `crate::mods`) para
    /// construir el [`lmods::ModRegistry`]: `"wasm"` →
    /// [`lmods::wasm::WasmRuntime`] (wasmtime + fuel), `"luau"` →
    /// [`lmods::luau::LuauRuntime`]. Un valor desconocido degrada a
    /// `"luau"` con un `warn` (el arranque nunca falla por un ajuste mal
    /// escrito). Con `"wasm"`, los mods con scripts de texto (`.lua`/
    /// `.luau`) hacen fallar SU carga (error claro de `lmods`, logueado y
    /// saltado por [`lmods::ModRegistry::load_all`]): el servidor sigue con
    /// los mods que sí cargaron.
    ///
    /// Por defecto coincide con [`lsettings::ModsSettings::default`]
    /// (`"luau"`): misma fuente de verdad que el archivo de ajustes.
    pub mod_runtime: String,
    /// Consentimiento explícito para capacidades peligrosas de mods (ola
    /// A3): `engine_hooks` / `raw_shaders`. Default `false` (seguro): sin
    /// él, un mod con capacidad peligrosa se rechaza al cargar
    /// ([`lmods::ModRegistry::set_dangerous_consent`]). Misma fuente de
    /// verdad que [`lsettings::ModsSettings::dangerous_capabilities`].
    pub dangerous_capabilities: bool,
}

impl Default for ServerConfig {
    /// Configuración por defecto: `127.0.0.1:30000`, protocolo `1..=8`,
    /// serialización 1, radio de streaming 2, semilla 0, directorio de
    /// mods [`DEFAULT_MODS_DIR`], las features opt-in de la fase 5 APAGADAS
    /// (`lighting_enabled`/`chat_enabled`/`save_enabled` = `false`,
    /// `world_dir` = default de [`lsettings::WorldSettings`], `"world"`) y
    /// las de la fase 6 (ola 2) también apagadas/neutrales
    /// (`auth_enabled`/`daynight_enabled` = `false`,
    /// `daynight_time_speed` = default de [`lsettings::DayNightSettings`]
    /// (`72`), `mod_runtime` = default de [`lsettings::ModsSettings`]
    /// (`"luau"`)). Coincide con [`ServerConfig::from_settings`] aplicado a
    /// [`lsettings::Settings::default`].
    fn default() -> Self {
        Self {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], DEFAULT_PORT)),
            proto_min: DEFAULT_PROTO_MIN,
            proto_max: DEFAULT_PROTO_MAX,
            serialization_ver: DEFAULT_SERIALIZATION_VER,
            gen_radius: DEFAULT_GEN_RADIUS,
            seed: DEFAULT_SEED,
            mods_dir: PathBuf::from(DEFAULT_MODS_DIR),
            lighting_enabled: false,
            chat_enabled: false,
            save_enabled: false,
            // Misma fuente de verdad que el archivo de ajustes (la política
            // del valor vive en lsettings).
            world_dir: PathBuf::from(lsettings::WorldSettings::default().world_dir),
            auth_enabled: false,
            daynight_enabled: false,
            // Misma fuente de verdad que el archivo de ajustes.
            daynight_time_speed: lsettings::DayNightSettings::default().time_speed,
            // Misma fuente de verdad que el archivo de ajustes.
            mod_runtime: lsettings::ModsSettings::default().runtime,
            // Misma fuente de verdad que el archivo de ajustes (apagado).
            dangerous_capabilities: lsettings::ModsSettings::default().dangerous_capabilities,
        }
    }
}

impl ServerConfig {
    /// Crea una configuración que bindea en `bind_addr`, dejando el resto
    /// de los campos con sus valores por defecto (protocolo `1..=8`,
    /// serialización 1, streaming radio 2, semilla 0).
    pub fn new(bind_addr: SocketAddr) -> Self {
        Self {
            bind_addr,
            ..Self::default()
        }
    }

    /// Configuración en `127.0.0.1` con el puerto indicado.
    ///
    /// Útil para tests: con `port = 0` el sistema operativo asigna un
    /// puerto efímero y [`crate::Server::bind`] devuelve la dirección
    /// real.
    pub fn with_port(port: u16) -> Self {
        Self::new(SocketAddr::from(([127, 0, 0, 1], port)))
    }

    /// Fija el rango de protocolo de red soportado `[min, max]`
    /// (ambos inclusive) y devuelve la configuración para encadenar.
    pub fn with_proto_range(mut self, min: u16, max: u16) -> Self {
        self.proto_min = min;
        self.proto_max = max;
        self
    }

    /// Fija la versión del formato de serialización que el servidor
    /// despliega y devuelve la configuración para encadenar.
    pub fn with_serialization_ver(mut self, version: u8) -> Self {
        self.serialization_ver = version;
        self
    }

    /// Fija el radio de streaming del área de spawn, en bloques; `0`
    /// desactiva el streaming. Devuelve la configuración para encadenar.
    pub fn with_gen_radius(mut self, radius: u16) -> Self {
        self.gen_radius = radius;
        self
    }

    /// Fija la semilla del mundo y devuelve la configuración para
    /// encadenar.
    pub fn with_seed(mut self, seed: u64) -> Self {
        self.seed = seed;
        self
    }

    /// Fija el directorio de mods (fase 4) y devuelve la configuración
    /// para encadenar.
    ///
    /// Si el directorio no existe, el servidor loguea y arranca sin mods
    /// (el arranque nunca falla por esto); ver [`ServerConfig::mods_dir`].
    pub fn with_mods_dir(mut self, mods_dir: impl Into<PathBuf>) -> Self {
        self.mods_dir = mods_dir.into();
        self
    }

    /// Activa/desactiva la iluminación completa (fase 5) y devuelve la
    /// configuración para encadenar. Ver [`ServerConfig::lighting_enabled`].
    pub fn with_lighting_enabled(mut self, enabled: bool) -> Self {
        self.lighting_enabled = enabled;
        self
    }

    /// Activa/desactiva el chat por cable (fase 5) y devuelve la
    /// configuración para encadenar. Ver [`ServerConfig::chat_enabled`].
    pub fn with_chat_enabled(mut self, enabled: bool) -> Self {
        self.chat_enabled = enabled;
        self
    }

    /// Activa/desactiva la persistencia del mapa (fase 5) y devuelve la
    /// configuración para encadenar. Ver [`ServerConfig::save_enabled`].
    pub fn with_save_enabled(mut self, enabled: bool) -> Self {
        self.save_enabled = enabled;
        self
    }

    /// Fija el directorio del mundo persistido (fase 5) y devuelve la
    /// configuración para encadenar. Ver [`ServerConfig::world_dir`].
    pub fn with_world_dir(mut self, world_dir: impl Into<PathBuf>) -> Self {
        self.world_dir = world_dir.into();
        self
    }

    /// Activa/desactiva el login de jugadores (fase 6, ola 2) y devuelve la
    /// configuración para encadenar. Ver [`ServerConfig::auth_enabled`]
    /// (incluye la advertencia de seguridad: la password viaja EN CLARO por
    /// TCP hasta la fase 7).
    pub fn with_auth_enabled(mut self, enabled: bool) -> Self {
        self.auth_enabled = enabled;
        self
    }

    /// Activa/desactiva el ciclo día/noche (fase 6, ola 2) y devuelve la
    /// configuración para encadenar. Ver [`ServerConfig::daynight_enabled`].
    pub fn with_daynight_enabled(mut self, enabled: bool) -> Self {
        self.daynight_enabled = enabled;
        self
    }

    /// Fija los minutos de juego por minuto real del ciclo día/noche (fase
    /// 6) y devuelve la configuración para encadenar. Ver
    /// [`ServerConfig::daynight_time_speed`] (`72` = un día de 1200 s
    /// reales; `0` congela el tiempo).
    pub fn with_daynight_time_speed(mut self, time_speed: u32) -> Self {
        self.daynight_time_speed = time_speed;
        self
    }

    /// Fija el runtime de scripts de los mods (fase 6: `"luau"` o
    /// `"wasm"`) y devuelve la configuración para encadenar. Ver
    /// [`ServerConfig::mod_runtime`]; un valor desconocido degrada a
    /// `"luau"` en tiempo de carga (con `warn`).
    pub fn with_mod_runtime(mut self, runtime: impl Into<String>) -> Self {
        self.mod_runtime = runtime.into();
        self
    }

    /// Concede (o revoca) el consentimiento para capacidades peligrosas de
    /// mods (ola A3: `engine_hooks` / `raw_shaders`) y devuelve la
    /// configuración para encadenar. Default `false` (seguro). Útil en
    /// tests; en producción lo fija [`lsettings::ModsSettings::
    /// dangerous_capabilities`].
    pub fn with_dangerous_capabilities(mut self, consent: bool) -> Self {
        self.dangerous_capabilities = consent;
        self
    }

    /// Proyecta los ajustes del motor ([`lsettings::Settings`]) sobre la
    /// configuración del servidor (fase 5).
    ///
    /// Mapeo campo a campo:
    ///
    /// * `settings.server.bind_addr` (`"ip:puerto"`) →
    ///   [`Self::bind_addr`]. Un valor no parseable se loguea (`warn`) y
    ///   cae al default `127.0.0.1:30000` (el arranque nunca falla por un
    ///   ajuste de red mal escrito).
    /// * `settings.world.seed` / `settings.world.gen_radius` →
    ///   [`Self::seed`] / [`Self::gen_radius`].
    /// * `settings.world.save_enabled` / `settings.world.world_dir` →
    ///   [`Self::save_enabled`] / [`Self::world_dir`].
    /// * `settings.lighting.enabled` / `settings.chat.enabled` →
    ///   [`Self::lighting_enabled`] / [`Self::chat_enabled`].
    /// * `settings.auth.enabled` → [`Self::auth_enabled`].
    /// * `settings.daynight.enabled` / `settings.daynight.time_speed` →
    ///   [`Self::daynight_enabled`] / [`Self::daynight_time_speed`].
    /// * `settings.mods.dir` / `settings.mods.runtime` →
    ///   [`Self::mods_dir`] / [`Self::mod_runtime`].
    ///
    /// Los campos de protocolo (`proto_min`, `proto_max`,
    /// `serialization_ver`) no viven en los ajustes: conservan sus defaults
    /// documentados ([`DEFAULT_PROTO_MIN`], [`DEFAULT_PROTO_MAX`],
    /// [`DEFAULT_SERIALIZATION_VER`]).
    ///
    /// El resultado de [`ServerConfig::from_settings`] aplicado a
    /// [`lsettings::Settings::default`] coincide con [`ServerConfig::default`]
    /// (testeado): la política opt-in vive en un solo lugar (`lsettings`).
    pub fn from_settings(settings: &lsettings::Settings) -> Self {
        let default_addr = SocketAddr::from(([127, 0, 0, 1], DEFAULT_PORT));
        let bind_addr = match settings.server.bind_addr.parse::<SocketAddr>() {
            Ok(addr) => addr,
            Err(err) => {
                warn!(
                    raw = %settings.server.bind_addr,
                    %err,
                    fallback = %default_addr,
                    "[server].bind_addr inválido; se usa la dirección por defecto"
                );
                default_addr
            }
        };
        Self {
            bind_addr,
            proto_min: DEFAULT_PROTO_MIN,
            proto_max: DEFAULT_PROTO_MAX,
            serialization_ver: DEFAULT_SERIALIZATION_VER,
            gen_radius: settings.world.gen_radius,
            seed: settings.world.seed,
            mods_dir: PathBuf::from(&settings.mods.dir),
            lighting_enabled: settings.lighting.enabled,
            chat_enabled: settings.chat.enabled,
            save_enabled: settings.world.save_enabled,
            world_dir: PathBuf::from(&settings.world.world_dir),
            auth_enabled: settings.auth.enabled,
            daynight_enabled: settings.daynight.enabled,
            daynight_time_speed: settings.daynight.time_speed,
            mod_runtime: settings.mods.runtime.clone(),
            dangerous_capabilities: settings.mods.dangerous_capabilities,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_luanti_port() {
        let config = ServerConfig::default();
        assert_eq!(config.bind_addr.port(), DEFAULT_PORT);
        assert_eq!(config.bind_addr.ip().to_string(), "127.0.0.1");
    }

    #[test]
    fn default_protocol_range_accepts_phase1_client() {
        // El cliente de los tests de fase 1 anuncia min=1, max=7: el rango
        // por defecto debe cubrirlo (contrato de la fase 2).
        let config = ServerConfig::default();
        assert_eq!(config.proto_min, DEFAULT_PROTO_MIN);
        assert_eq!(config.proto_max, DEFAULT_PROTO_MAX);
        assert!(config.proto_min <= 1 && config.proto_max >= 7);
        assert_eq!(config.serialization_ver, DEFAULT_SERIALIZATION_VER);
        assert_eq!(config.gen_radius, DEFAULT_GEN_RADIUS);
        assert_eq!(config.seed, DEFAULT_SEED);
    }

    #[test]
    fn with_port_keeps_localhost() {
        let config = ServerConfig::with_port(1234);
        assert_eq!(config.bind_addr.port(), 1234);
        assert!(config.bind_addr.ip().is_loopback());
    }

    #[test]
    fn with_port_zero_is_ephemeral() {
        assert_eq!(ServerConfig::with_port(0).bind_addr.port(), 0);
    }

    #[test]
    fn new_applies_defaults() {
        let addr = ServerConfig::with_port(0).bind_addr;
        let config = ServerConfig::new(addr);
        let defaults = ServerConfig::default();
        assert_eq!(config.proto_min, defaults.proto_min);
        assert_eq!(config.proto_max, defaults.proto_max);
        assert_eq!(config.serialization_ver, defaults.serialization_ver);
        assert_eq!(config.gen_radius, defaults.gen_radius);
        assert_eq!(config.seed, defaults.seed);
    }

    #[test]
    fn builders_are_chainable() {
        let config = ServerConfig::with_port(0)
            .with_proto_range(3, 9)
            .with_serialization_ver(2)
            .with_gen_radius(4)
            .with_seed(42);
        assert_eq!(config.proto_min, 3);
        assert_eq!(config.proto_max, 9);
        assert_eq!(config.serialization_ver, 2);
        assert_eq!(config.gen_radius, 4);
        assert_eq!(config.seed, 42);
        assert_eq!(config.bind_addr.port(), 0);
    }

    #[test]
    fn with_gen_radius_zero_disables_streaming() {
        assert_eq!(ServerConfig::default().with_gen_radius(0).gen_radius, 0);
    }

    #[test]
    fn default_mods_dir_is_relative_mods() {
        assert_eq!(ServerConfig::default().mods_dir, PathBuf::from("mods"));
        assert_eq!(DEFAULT_MODS_DIR, "mods");
    }

    #[test]
    fn with_mods_dir_is_chainable() {
        let config = ServerConfig::with_port(0)
            .with_mods_dir("/tmp/mis-mods")
            .with_seed(7);
        assert_eq!(config.mods_dir, PathBuf::from("/tmp/mis-mods"));
        assert_eq!(config.seed, 7);
        // Acepta cualquier `Into<PathBuf>` (String, &str, PathBuf).
        let config = ServerConfig::default().with_mods_dir(PathBuf::from("a/b"));
        assert_eq!(config.mods_dir, PathBuf::from("a/b"));
    }

    /// Fase 5: los builders de los flags opt-in son encadenables.
    #[test]
    fn fase5_builders_are_chainable() {
        let config = ServerConfig::with_port(0)
            .with_lighting_enabled(true)
            .with_chat_enabled(true)
            .with_save_enabled(true)
            .with_world_dir("/tmp/mundo");
        assert!(config.lighting_enabled);
        assert!(config.chat_enabled);
        assert!(config.save_enabled);
        assert_eq!(config.world_dir, PathBuf::from("/tmp/mundo"));
    }

    /// La config por defecto trae las features opt-in APAGADAS (política
    /// del propietario) y `world_dir` coincide con el default de lsettings.
    #[test]
    fn default_has_fase5_flags_off() {
        let config = ServerConfig::default();
        assert!(!config.lighting_enabled);
        assert!(!config.chat_enabled);
        assert!(!config.save_enabled);
        assert_eq!(
            config.world_dir,
            PathBuf::from(lsettings::WorldSettings::default().world_dir),
            "misma fuente de verdad que lsettings"
        );
    }

    /// Fase 6 (ola 2): la config por defecto trae auth y día/noche APAGADOS
    /// (política opt-in), `daynight_time_speed` = 72 y `mod_runtime` =
    /// "luau", todos coincidiendo con la fuente de verdad de lsettings.
    #[test]
    fn default_has_fase6_flags_off_and_neutral_values() {
        let config = ServerConfig::default();
        assert!(!config.auth_enabled, "auth.enabled debe ser false (opt-in)");
        assert!(
            !config.daynight_enabled,
            "daynight.enabled debe ser false (opt-in)"
        );
        assert_eq!(
            config.daynight_time_speed,
            lsettings::DayNightSettings::default().time_speed,
            "misma fuente de verdad que lsettings"
        );
        assert_eq!(config.daynight_time_speed, 72, "time_speed upstream");
        assert_eq!(
            config.mod_runtime,
            lsettings::ModsSettings::default().runtime,
            "misma fuente de verdad que lsettings"
        );
        assert_eq!(config.mod_runtime, "luau");
    }

    /// Fase 6 (ola 2): los builders de auth/día/noche/runtime son
    /// encadenables y conservan el resto de la configuración.
    #[test]
    fn fase6_builders_are_chainable() {
        let config = ServerConfig::with_port(0)
            .with_auth_enabled(true)
            .with_daynight_enabled(true)
            .with_daynight_time_speed(360)
            .with_mod_runtime("wasm")
            .with_seed(9);
        assert!(config.auth_enabled);
        assert!(config.daynight_enabled);
        assert_eq!(config.daynight_time_speed, 360);
        assert_eq!(config.mod_runtime, "wasm");
        // El resto de la config no se vio afectado.
        assert_eq!(config.seed, 9);
        assert_eq!(config.bind_addr.port(), 0);
        assert!(!config.lighting_enabled);
    }

    /// `from_settings` proyecta TODOS los campos de un Settings custom:
    /// bind_addr parseado, seed/gen_radius, los flags de la fase 5, los de
    /// la fase 6 (auth, día/noche + velocidad, runtime de mods) y los dos
    /// directorios.
    #[test]
    fn from_settings_maps_every_field() {
        let settings = lsettings::Settings {
            server: lsettings::ServerSettings {
                bind_addr: "192.0.2.1:12345".to_owned(),
            },
            world: lsettings::WorldSettings {
                seed: 0xDEAD_BEEF,
                gen_radius: 5,
                save_enabled: true,
                world_dir: "mundo_prueba".to_owned(),
            },
            lighting: lsettings::LightingSettings { enabled: true },
            chat: lsettings::ChatSettings { enabled: true },
            auth: lsettings::AuthSettings { enabled: true },
            daynight: lsettings::DayNightSettings {
                enabled: true,
                time_speed: 144,
            },
            mods: lsettings::ModsSettings {
                dir: "mis_mods".to_owned(),
                runtime: "wasm".to_owned(),
                dangerous_capabilities: true,
            },
        };
        let config = ServerConfig::from_settings(&settings);
        assert_eq!(config.bind_addr.to_string(), "192.0.2.1:12345");
        assert_eq!(config.seed, 0xDEAD_BEEF);
        assert_eq!(config.gen_radius, 5);
        assert!(config.save_enabled);
        assert_eq!(config.world_dir, PathBuf::from("mundo_prueba"));
        assert!(config.lighting_enabled);
        assert!(config.chat_enabled);
        assert_eq!(config.mods_dir, PathBuf::from("mis_mods"));
        // Fase 6 (ola 2): auth, día/noche y runtime de mods.
        assert!(config.auth_enabled);
        assert!(config.daynight_enabled);
        assert_eq!(config.daynight_time_speed, 144);
        assert_eq!(config.mod_runtime, "wasm");
        // Ola A3: consentimiento de capacidades peligrosas mapeado.
        assert!(config.dangerous_capabilities);
        // Los campos de protocolo conservan sus defaults.
        assert_eq!(config.proto_min, DEFAULT_PROTO_MIN);
        assert_eq!(config.proto_max, DEFAULT_PROTO_MAX);
        assert_eq!(config.serialization_ver, DEFAULT_SERIALIZATION_VER);
    }

    /// Un bind_addr no parseable no tumba la conversión: loguea (warn) y
    /// cae al default `127.0.0.1:30000`; el resto de los campos se aplica
    /// igual.
    #[test]
    fn from_settings_invalid_bind_addr_falls_back_to_default() {
        let mut settings = lsettings::Settings::default();
        settings.server.bind_addr = "no-soy-una-address".to_owned();
        settings.world.seed = 42;
        let config = ServerConfig::from_settings(&settings);
        assert_eq!(
            config.bind_addr,
            SocketAddr::from(([127, 0, 0, 1], DEFAULT_PORT)),
            "bind_addr inválido → default"
        );
        assert_eq!(config.seed, 42, "el resto de campos se respeta");
    }

    /// `from_settings(Settings::default())` == `ServerConfig::default()`:
    /// la política opt-in y los defaults viven en un solo lugar
    /// (lsettings).
    #[test]
    fn from_settings_of_default_matches_config_default() {
        let config = ServerConfig::from_settings(&lsettings::Settings::default());
        assert_eq!(config, ServerConfig::default());
    }
}
