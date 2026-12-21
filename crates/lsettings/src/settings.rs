//! Estructuras de configuración tipadas y su carga/guardado en TOML.
//!
//! El archivo de configuración es [`DEFAULT_CONFIG_PATH`] (`luanti.toml`),
//! con siete secciones: `[server]`, `[world]`, `[lighting]`, `[chat]`,
//! `[auth]`, `[daynight]` y `[mods]`. Cualquier sección o campo ausente usa
//! el default documentado (todos los structs llevan `#[serde(default)]` a
//! nivel de struct Y de campo), de modo que los archivos TOML parciales son
//! válidos.
//!
//! ## Política de defaults (fase 5 de `NOTES.md`)
//!
//! Toda funcionalidad nueva viene **apagada por defecto** (opt-in):
//! `world.save_enabled`, `lighting.enabled`, `chat.enabled`, `auth.enabled`,
//! `daynight.enabled` y `mods.dangerous_capabilities` son `false` hasta que
//! el usuario los active explícitamente en el archivo. Los `Default`
//! manuales de abajo codifican esa política (no los `Default` "mudos" de
//! serde).

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

/// Nombre por defecto del archivo de configuración, relativo al
/// directorio de trabajo del proceso.
pub const DEFAULT_CONFIG_PATH: &str = "luanti.toml";

/// Sección `[server]`: red del servidor dedicado.
///
/// Los campos son opcionales en el TOML: un archivo parcial funciona y
/// los ausentes usan el [`Default`](ServerSettings::default) documentado.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct ServerSettings {
    /// Dirección `IP:puerto` a la que escucha el servidor.
    ///
    /// Default: `"127.0.0.1:30000"` (loopback y el puerto por defecto de
    /// Luanti; ver `ServerConfig` de `lserver`).
    ///
    /// El default de serde apunta a `default_bind_addr`: un campo ausente
    /// DENTRO de una sección presente debe recibir el valor de política,
    /// no el default del tipo (`String` vacío) — serde aplica el default
    /// del campo (`default = "fn"`), no el `Default` del struct.
    #[serde(default = "default_bind_addr")]
    pub bind_addr: String,
}

/// Default de serde para `ServerSettings::bind_addr` (fuente única del
/// valor de política; lo usa también el `Default` manual del struct).
fn default_bind_addr() -> String {
    "127.0.0.1:30000".to_string()
}

impl Default for ServerSettings {
    fn default() -> Self {
        Self {
            bind_addr: default_bind_addr(),
        }
    }
}

/// Sección `[world]`: generación y persistencia del mundo.
///
/// Los campos son opcionales en el TOML: un archivo parcial funciona y
/// los ausentes usan el [`Default`](WorldSettings::default) documentado.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct WorldSettings {
    /// Semilla del generador de terreno.
    ///
    /// Default: `0`.
    #[serde(default)]
    pub seed: u64,

    /// Radio (en bloques) del área de spawn generada/enviada al conectar.
    ///
    /// Default: `2`. El default de serde apunta a `default_gen_radius`
    /// (valor de política; el default del tipo `u16` sería 0).
    #[serde(default = "default_gen_radius")]
    pub gen_radius: u16,

    /// Guardar/cargar el mapa en disco (mecanismo: `lpersist`).
    ///
    /// Default: `false` — política del propietario: toda funcionalidad
    /// nueva es opt-in.
    #[serde(default)]
    pub save_enabled: bool,

    /// Directorio (relativo) donde vive el mundo.
    ///
    /// Default: `"world"`. El default de serde apunta a `default_world_dir`
    /// (valor de política; el del tipo sería vacío).
    #[serde(default = "default_world_dir")]
    pub world_dir: String,
}

/// Default de serde para `WorldSettings::gen_radius` (fuente única del
/// valor de política).
fn default_gen_radius() -> u16 {
    2
}

/// Default de serde para `WorldSettings::world_dir` (fuente única del
/// valor de política).
fn default_world_dir() -> String {
    "world".to_string()
}

impl Default for WorldSettings {
    fn default() -> Self {
        Self {
            seed: 0,
            gen_radius: default_gen_radius(),
            save_enabled: false,
            world_dir: default_world_dir(),
        }
    }
}

/// Sección `[lighting]`: iluminación completa (param1, propagación).
///
/// Default: [`enabled`](LightingSettings::enabled) = `false` — política
/// del propietario: opt-in.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct LightingSettings {
    /// Activar la iluminación completa del motor.
    ///
    /// Default: `false` (opt-in). El `Default` derivado produce
    /// exactamente ese valor: la política documentada coincide con el
    /// valor derivado (clippy::derivable_impls).
    #[serde(default)]
    pub enabled: bool,
}

/// Sección `[chat]`: chat por cable cliente↔servidor.
///
/// Default: [`enabled`](ChatSettings::enabled) = `false` — política del
/// propietario: opt-in.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct ChatSettings {
    /// Activar los mensajes de chat por cable.
    ///
    /// Default: `false` (opt-in). El `Default` derivado produce
    /// exactamente ese valor: la política documentada coincide con el
    /// valor derivado (clippy::derivable_impls).
    #[serde(default)]
    pub enabled: bool,
}

/// Sección `[auth]`: login de jugadores (fase 6, ola 2).
///
/// Default: [`enabled`](AuthSettings::enabled) = `false` — política del
/// propietario: opt-in.
///
/// **Advertencia de seguridad (honestidad por encima de todo)**: con
/// `auth.enabled = true` la contraseña viaja EN CLARO por TCP. El crate
/// `lsecure` implementa SRP-6a (RFC 5054) y TLS, pero su cableado al
/// servidor dedicado no está en `master`. En reposo `lauth` hashea con
/// `sha256(salt||password)`, pero el cable no cifra. No activar en redes no
/// confiables.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct AuthSettings {
    /// Exigir login (`TOSERVER_LOGIN`) tras el handshake antes de permitir
    /// edición/chat.
    ///
    /// Default: `false` (opt-in). El `Default` derivado produce exactamente
    /// ese valor: la política documentada coincide con el valor derivado
    /// (clippy::derivable_impls).
    #[serde(default)]
    pub enabled: bool,
}

/// Sección `[daynight]`: ciclo día/noche del mundo (fase 6, ola 2).
///
/// Default: [`enabled`](DayNightSettings::enabled) = `false` — política del
/// propietario: opt-in.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct DayNightSettings {
    /// Activar el ciclo día/noche (`llight::DayNightCycle` en el loop de
    /// tick del servidor + difusión `TOCLIENT_TIME_OF_DAY`).
    ///
    /// Default: `false` (opt-in).
    #[serde(default)]
    pub enabled: bool,
    /// Minutos de juego por minuto real (ajuste upstream `time_speed`,
    /// `src/defaultsettings.cpp`: `72`). Con `72`, un día de mundo dura
    /// 1200 s reales (20 min), ver el análisis de `llight::daynight`.
    ///
    /// Default: `72`. El default de serde apunta a `default_time_speed`
    /// (valor de política; el del tipo sería 0 — un día instantáneo).
    #[serde(default = "default_time_speed")]
    pub time_speed: u32,
}

/// Default de serde para `DayNightSettings::time_speed` (fuente única del
/// valor de política; espeja `time_speed = 72` de upstream).
fn default_time_speed() -> u32 {
    72
}

impl Default for DayNightSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            time_speed: default_time_speed(),
        }
    }
}

/// Sección `[mods]`: runtime de mods.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct ModsSettings {
    /// Directorio (relativo) de donde se cargan los mods.
    ///
    /// Default: `"mods"`. El default de serde apunta a `default_mods_dir`
    /// (valor de política; el del tipo sería vacío).
    #[serde(default = "default_mods_dir")]
    pub dir: String,
    /// Runtime de scripts: `"luau"` (default) o `"wasm"` (fase 6, ola 2).
    ///
    /// Con `"wasm"` los mods con scripts `.wasm` se ejecutan en
    /// `lmods::WasmRuntime` (wasmtime); los `.lua` de un mod se reportan
    /// como incompatibles con el runtime elegido (se loguean y se salta,
    /// sin tumbar el servidor). Un valor desconocido degrada a `"luau"`
    /// con un warning (decisión de `lserver`, la única fuente de verdad
    /// del runtime en ejecución).
    ///
    /// Default: `"luau"`. El default de serde apunta a
    /// `default_mod_runtime` (valor de política).
    #[serde(default = "default_mod_runtime")]
    pub runtime: String,
    /// Consentimiento EXPLÍCITO para capacidades peligrosas de mods (ola
    /// A3): `engine_hooks` (sustituir el bucle de un subsistema del motor)
    /// y `raw_shaders` (inyectar WGSL crudo).
    ///
    /// Default `false` (seguro): sin este consentimiento, un mod que declare
    /// una capacidad peligrosa se RECHAZA al cargar
    /// (`lmods::Error::DangerousCapabilityDenied`, logueado y saltado; el
    /// resto de mods no se ve afectado). Al activarlo (el usuario/servidor
    /// asume la responsabilidad), esos mods sí cargan. La seguridad no se
    /// negocia: es un opt-in consciente y registrado (el servidor loguea un
    /// `warn` al arrancar con el flag activo).
    #[serde(default = "default_dangerous_capabilities")]
    pub dangerous_capabilities: bool,
}

/// Default de serde para `ModsSettings::dir` (fuente única del valor de
/// política).
fn default_mods_dir() -> String {
    "mods".to_string()
}

/// Default de serde para `ModsSettings::runtime` (fuente única del valor de
/// política).
fn default_mod_runtime() -> String {
    "luau".to_string()
}

/// Default de serde para `ModsSettings::dangerous_capabilities` (fuente
/// única del valor de política): apagado (seguro por defecto).
fn default_dangerous_capabilities() -> bool {
    false
}

impl Default for ModsSettings {
    fn default() -> Self {
        Self {
            dir: default_mods_dir(),
            runtime: default_mod_runtime(),
            dangerous_capabilities: default_dangerous_capabilities(),
        }
    }
}

/// Configuración completa del motor: la raíz del archivo `luanti.toml`.
///
/// Las siete secciones son opcionales ([`serde(default)]` a nivel de
/// struct Y de campo): un TOML vacío o con secciones a medias parsea y
/// rellena con los [`Default`](Settings::default) documentados.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Settings {
    /// Sección `[server]`.
    #[serde(default)]
    pub server: ServerSettings,

    /// Sección `[world]`.
    #[serde(default)]
    pub world: WorldSettings,

    /// Sección `[lighting]`.
    #[serde(default)]
    pub lighting: LightingSettings,

    /// Sección `[chat]`.
    #[serde(default)]
    pub chat: ChatSettings,

    /// Sección `[auth]` (fase 6, ola 2; opt-in, ver la advertencia de
    /// seguridad de [`AuthSettings`]).
    #[serde(default)]
    pub auth: AuthSettings,

    /// Sección `[daynight]` (fase 6, ola 2; opt-in).
    #[serde(default)]
    pub daynight: DayNightSettings,

    /// Sección `[mods]`.
    #[serde(default)]
    pub mods: ModsSettings,
}

// `Settings::default` se deriva: cada sección aporta su propio Default
// documentado (ServerSettings/WorldSettings/ModsSettings son manuales por
// sus valores de política; LightingSettings/ChatSettings derivan porque su
// valor coincide con la política opt-in — clippy::derivable_impls).

impl Settings {
    /// Carga estricta: lee `path` y lo parsea como [`Settings`].
    ///
    /// A diferencia de [`load_or_default`](Self::load_or_default), esta
    /// llamada NO tolera problemas: archivo ausente o ilegible →
    /// [`Error::Io`]; TOML malformado o tipos incorrectos →
    /// [`Error::TomlParse`]. Secciones/campos ausentes SÍ son válidos
    /// (defaults), siempre que el archivo exista y sea TOML correcto.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] si el archivo no se puede leer (incluye ausente);
    /// [`Error::TomlParse`] si el contenido no parsea.
    pub fn load(path: impl AsRef<Path>) -> Result<Settings> {
        let text = fs::read_to_string(path)?;
        let settings: Settings = toml::from_str(&text)?;
        Ok(settings)
    }

    /// Carga tolerante: el arranque NUNCA falla por ajustes.
    ///
    /// ## Política
    ///
    /// - Archivo ausente o ilegible → loguea (`tracing::warn`) y devuelve
    ///   [`Settings::default`].
    /// - TOML malformado o tipos incorrectos → loguea el error
    ///   (`tracing::warn`) y devuelve [`Settings::default`].
    /// - Archivo válido (aunque parcial) → se respeta; lo ausente ya viene
    ///   relleno con defaults por [`serde(default)]`.
    ///
    /// Es el camino que usa el servidor al arrancar: una configuración
    /// rota degrada a defaults en vez de tumbar el proceso.
    pub fn load_or_default(path: impl AsRef<Path>) -> Settings {
        let path = path.as_ref();
        match Self::load(path) {
            Ok(settings) => {
                tracing::debug!(path = %path.display(), "settings loaded");
                settings
            }
            Err(Error::Io(e)) => {
                tracing::warn!(
                    path = %path.display(),
                    error = %e,
                    "config file missing or unreadable; using defaults"
                );
                Settings::default()
            }
            Err(e) => {
                tracing::warn!(
                    path = %path.display(),
                    error = %e,
                    "config file malformed; using defaults"
                );
                Settings::default()
            }
        }
    }

    /// Serializa la configuración como TOML pretty y la escribe en
    /// `path` (crea o sobrescribe el archivo).
    ///
    /// Los directorios padre deben existir: si no,
    /// [`Error::Io`]. La serialización de estos tipos (solo `String`,
    /// enteros y `bool`) no falla en la práctica; el
    /// [`Error::TomlWrite`] se propaga por completitud.
    ///
    /// # Errors
    ///
    /// [`Error::TomlWrite`] si la serialización fallara; [`Error::Io`] si
    /// la escritura falla.
    pub fn save(&self, path: impl AsRef<Path>) -> Result<()> {
        let text = toml::to_string_pretty(self)?;
        fs::write(path, text)?;
        Ok(())
    }
}

/// Cabecera de comentarios del archivo de ejemplo ([`default_toml`]).
const EXAMPLE_HEADER: &str = "\
# ============================================================
# Luanti — configuración del motor (formato TOML)
#
# Archivo de EJEMPLO con los valores por defecto. Cualquier
# sección ([server], [world], [lighting], [chat], [auth],
# [daynight], [mods]) o campo ausente usa su default
# documentado abajo.
#
# POLÍTICA DEL PROYECTO (fase 5 de NOTES.md): toda
# funcionalidad nueva viene APAGADA por defecto (opt-in).
# Se activa cambiando el valor a true:
#   - world.save_enabled = true  → persistencia del mapa
#   - lighting.enabled   = true  → iluminación completa
#   - chat.enabled       = true  → chat por cable
#   - auth.enabled       = true  → login de jugadores
#     (OJO: el login del servidor dedicado viaja EN CLARO por
#      TCP; lsecure implementa SRP-6a+TLS pero su cableado al
#      servidor no está en master; no exponer en redes no
#      confiables)
#   - daynight.enabled   = true  → ciclo día/noche
#   - mods.dangerous_capabilities = true → permite mods con
#     capacidades peligrosas (engine_hooks, raw_shaders,
#     texture_packs, models); solo con consentimiento explícito
#
# Campos principales: server.bind_addr, world.seed,
# world.gen_radius, world.world_dir, daynight.time_speed,
# mods.dir, mods.runtime (\"luau\" o \"wasm\"),
# mods.dangerous_capabilities.
# ============================================================
";

/// Genera el archivo de configuración de ejemplo: cabecera de comentarios
/// explicativos + el cuerpo TOML pretty de los
/// [`Default`](Settings::default).
///
/// ## Decisión de formato
///
/// El cuerpo se serializa desde [`Settings::default`] (fuente única de
/// verdad: el ejemplo nunca diverge del código) y la cabecera documenta
/// la política opt-in y cada sección. Si la serialización fallara
/// (imposible con los tipos actuales: `String`, `u64`, `u16`, `bool`),
/// se loguea y se devuelve solo la cabecera: un documento TOML de solo
/// comentarios parsea a los defaults completos (todo es opcional).
pub fn default_toml() -> String {
    let mut out = String::from(EXAMPLE_HEADER);
    match toml::to_string_pretty(&Settings::default()) {
        Ok(body) => out.push_str(&body),
        Err(e) => {
            tracing::warn!(
                error = %e,
                "cannot serialize default settings; example reduced to header comments"
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Ruta temporal única por test: `std::env::temp_dir()` + id de
    /// proceso + contador + etiqueta (sin crate `tempfile`). Los tests
    /// corren en paralelo, así que cada uno necesita su nombre.
    fn temp_path(tag: &str) -> PathBuf {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("lsettings-{tag}-{}-{n}.toml", std::process::id()))
    }

    /// Borra el archivo al soltar (limpieza automática, incluso si el
    /// test falla con `?`/panic en el drop).
    struct TempFile(PathBuf);

    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    /// Configuración con valores distintivos en TODOS los campos
    /// (detecta cualquier campo olvidado en el round-trip).
    fn custom_settings() -> Settings {
        Settings {
            server: ServerSettings {
                bind_addr: "192.0.2.1:12345".to_string(),
            },
            world: WorldSettings {
                seed: 0xDEAD_BEEF,
                gen_radius: 5,
                save_enabled: true,
                world_dir: "mundo_prueba".to_string(),
            },
            lighting: LightingSettings { enabled: true },
            chat: ChatSettings { enabled: true },
            auth: AuthSettings { enabled: true },
            daynight: DayNightSettings {
                enabled: true,
                time_speed: 144,
            },
            mods: ModsSettings {
                dir: "mis_mods".to_string(),
                runtime: "wasm".to_string(),
                dangerous_capabilities: true,
            },
        }
    }

    #[test]
    fn defaults_match_documented_policy() {
        let s = Settings::default();

        // Política del propietario (fase 5): TODA feature nueva viene
        // apagada por defecto (opt-in explícito).
        assert!(
            !s.world.save_enabled,
            "world.save_enabled debe ser false por defecto (política opt-in)"
        );
        assert!(
            !s.lighting.enabled,
            "lighting.enabled debe ser false por defecto (política opt-in)"
        );
        assert!(
            !s.chat.enabled,
            "chat.enabled debe ser false por defecto (política opt-in)"
        );
        assert!(
            !s.auth.enabled,
            "auth.enabled debe ser false por defecto (política opt-in)"
        );
        assert!(
            !s.daynight.enabled,
            "daynight.enabled debe ser false por defecto (política opt-in)"
        );

        // Resto de defaults documentados en el contrato.
        assert_eq!(s.server.bind_addr, "127.0.0.1:30000");
        assert_eq!(s.world.seed, 0);
        assert_eq!(s.world.gen_radius, 2);
        assert_eq!(s.world.world_dir, "world");
        assert_eq!(s.mods.dir, "mods");
        assert_eq!(s.mods.runtime, "luau");
        assert_eq!(s.daynight.time_speed, 72);

        // Nombre del archivo de configuración del contrato.
        assert_eq!(DEFAULT_CONFIG_PATH, "luanti.toml");
    }

    #[test]
    fn save_then_load_round_trips() {
        let path = temp_path("roundtrip");
        let _guard = TempFile(path.clone());

        let settings = custom_settings();
        settings.save(&path).expect("save debe escribir el archivo");
        let loaded = Settings::load(&path).expect("load debe leer lo guardado");
        assert_eq!(loaded, settings);
    }

    #[test]
    fn partial_toml_missing_section_uses_defaults() {
        let path = temp_path("partial-section");
        let _guard = TempFile(path.clone());

        // Solo [server]: las otras seis secciones deben quedar en sus
        // defaults completos.
        fs::write(&path, "[server]\nbind_addr = \"0.0.0.0:1234\"\n").expect("escribir");
        let s = Settings::load(&path).expect("TOML parcial debe parsear");

        assert_eq!(s.server.bind_addr, "0.0.0.0:1234");
        assert_eq!(s.world, WorldSettings::default());
        assert_eq!(s.lighting, LightingSettings::default());
        assert_eq!(s.chat, ChatSettings::default());
        assert_eq!(s.auth, AuthSettings::default());
        assert_eq!(s.daynight, DayNightSettings::default());
        assert_eq!(s.mods, ModsSettings::default());
    }

    #[test]
    fn partial_toml_missing_field_uses_default() {
        let path = temp_path("partial-field");
        let _guard = TempFile(path.clone());

        // [world] con un solo campo: el resto de la sección y las
        // secciones ausentes usan defaults.
        fs::write(&path, "[world]\nseed = 42\n").expect("escribir");
        let s = Settings::load(&path).expect("TOML parcial debe parsear");

        assert_eq!(s.world.seed, 42);
        assert_eq!(s.world.gen_radius, 2, "campo ausente → default");
        assert!(!s.world.save_enabled, "campo ausente → default opt-in");
        assert_eq!(s.world.world_dir, "world");
        assert_eq!(s.server, ServerSettings::default());
        assert_eq!(s.lighting, LightingSettings::default());
        assert_eq!(s.chat, ChatSettings::default());
        assert_eq!(s.auth, AuthSettings::default());
        assert_eq!(s.daynight, DayNightSettings::default());
        assert_eq!(s.mods, ModsSettings::default());

        // Documento vacío: TODO son defaults (ningún campo obligatorio).
        fs::write(&path, "").expect("escribir");
        let s = Settings::load(&path).expect("TOML vacío debe parsear");
        assert_eq!(s, Settings::default());
    }

    #[test]
    fn malformed_toml_load_errors_and_load_or_default_recovers() {
        let path = temp_path("malformed");
        let _guard = TempFile(path.clone());

        // Caso 1: sintaxis inválida.
        fs::write(&path, "!!! esto no es TOML válido !!!").expect("escribir");
        let err = Settings::load(&path).expect_err("TOML malformado debe fallar (estricto)");
        assert!(matches!(err, Error::TomlParse(_)), "err = {err:?}");
        // load_or_default: defaults sin pánico (el arranque no falla).
        assert_eq!(
            Settings::load_or_default(&path),
            Settings::default(),
            "TOML malformado → defaults"
        );

        // Caso 2: tipos incorrectos (string donde va u64).
        fs::write(&path, "[world]\nseed = \"no soy un número\"\n").expect("escribir");
        let err = Settings::load(&path).expect_err("tipo incorrecto debe fallar (estricto)");
        assert!(matches!(err, Error::TomlParse(_)), "err = {err:?}");
        assert_eq!(Settings::load_or_default(&path), Settings::default());
    }

    #[test]
    fn default_toml_parses_to_defaults() {
        let text = default_toml();

        // El ejemplo debe ser TOML válido y coincidir con los defaults
        // (guarda contra divergencia entre el texto y el código).
        let s: Settings = toml::from_str(&text).expect("default_toml debe ser TOML válido");
        assert_eq!(s, Settings::default());
    }

    #[test]
    fn missing_file_load_errors_and_load_or_default_returns_defaults() {
        // Directorio inexistente bajo temp_dir: ausencia garantizada
        // (unique por pid + contador; ningún test lo crea).
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir()
            .join(format!("lsettings-missing-{}-{n}", std::process::id()))
            .join(DEFAULT_CONFIG_PATH);
        assert!(!path.exists(), "la ruta de prueba no debe existir");

        // Llamada estricta: archivo ausente → Err(Error::Io).
        let err = Settings::load(&path).expect_err("archivo ausente debe fallar (estricto)");
        assert!(matches!(err, Error::Io(_)), "err = {err:?}");

        // Llamada tolerante: defaults sin pánico.
        assert_eq!(Settings::load_or_default(&path), Settings::default());
    }
}
