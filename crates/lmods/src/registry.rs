//! Registro de mods: carga desde directorio, lifecycle, drenado y hot reload.
//!
//! El registro es el punto único que posee las instancias: cada mod cargado
//! es un [`ModManifest`] + una [`ModInstance`] viva. El estado del mundo
//! (Map, timers) vive en Rust; las instancias son desechables y
//! [`reload`](ModRegistry::reload) las destruye y recrea sin tocar el mundo.
//!
//! # Hilos
//!
//! `ModRegistry` NO es `Send`/`Sync`: posee instancias Luau atadas a su hilo
//! de creación. Úsalo desde un único hilo (el tick del servidor).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::api::{ModCommand, ModEvent, ModQuery, ModQueryResult};
use crate::error::{Error, Result};
use crate::manifest::{validate_name, Capability, ModManifest, MANIFEST_FILE};
use crate::runtime::{ModHostAccess, ModInstance, ModRuntime, ScriptSource};

/// Un mod cargado: su manifiesto validado y su instancia viva.
pub struct LoadedMod {
    manifest: ModManifest,
    instance: Box<dyn ModInstance>,
}

impl LoadedMod {
    /// El manifiesto con el que se cargó el mod.
    pub fn manifest(&self) -> &ModManifest {
        &self.manifest
    }

    /// Acceso inmutable a la instancia del mod.
    pub fn instance(&self) -> &dyn ModInstance {
        &*self.instance
    }
}

/// Registro de mods: carga, lifecycle, consultas y drenado de comandos.
///
/// Véase la doc del módulo para la política de errores y de hilos.
pub struct ModRegistry {
    runtime: Arc<dyn ModRuntime>,
    host: Arc<dyn ModHostAccess>,
    dir: PathBuf,
    /// Mods cargados, ordenados por nombre (orden determinista de
    /// despacho/carga; `BTreeMap`, no `HashMap`).
    mods: BTreeMap<String, LoadedMod>,
    /// ¿El usuario/servidor concedió consentimiento explícito para
    /// capacidades peligrosas (ola A3)? Default `false` (seguro): sin él, un
    /// mod que declare `engine_hooks`/`raw_shaders` se rechaza al cargar.
    /// Lo alimenta el host desde el ajuste `[mods].dangerous_capabilities`.
    dangerous_consent: bool,
}

impl ModRegistry {
    /// Crea un registro vacío sobre `dir` (el directorio de mods).
    ///
    /// `runtime` es la puerta de backends (`LuauRuntime` hoy; WASM en fase
    /// 5) y `host` el acceso inyectado que reciben las instancias. El
    /// consentimiento de capacidades peligrosas arranca en `false`
    /// (seguro); el host lo concede con
    /// [`set_dangerous_consent`](Self::set_dangerous_consent).
    pub fn new(
        runtime: Arc<dyn ModRuntime>,
        host: Arc<dyn ModHostAccess>,
        dir: impl Into<PathBuf>,
    ) -> Self {
        Self {
            runtime,
            host,
            dir: dir.into(),
            mods: BTreeMap::new(),
            dangerous_consent: false,
        }
    }

    /// Concede (o revoca) el consentimiento explícito para capacidades
    /// peligrosas (ola A3). El host lo deriva del ajuste del usuario/servidor
    /// (`[mods].dangerous_capabilities` en `lsettings`). Con `false`
    /// (default), un mod que declare [`Capability::is_dangerous`](
    /// crate::manifest::Capability::is_dangerous) se rechaza al cargar con
    /// [`Error::DangerousCapabilityDenied`](crate::error::Error::
    /// DangerousCapabilityDenied).
    pub fn set_dangerous_consent(&mut self, consent: bool) {
        self.dangerous_consent = consent;
    }

    /// ¿Se concedió consentimiento para capacidades peligrosas?
    #[must_use]
    pub fn dangerous_consent(&self) -> bool {
        self.dangerous_consent
    }

    /// Gate de consentimiento (ola A3): si el manifiesto declara una
    /// capacidad peligrosa y no hay consentimiento explícito, rechaza el
    /// mod con [`Error::DangerousCapabilityDenied`](crate::error::Error::
    /// DangerousCapabilityDenied) (la primera capacidad peligrosa que
    /// encuentre). Sin capacidades peligrosas, `Ok`.
    fn check_dangerous_consent(&self, manifest: &ModManifest) -> Result<()> {
        if self.dangerous_consent {
            return Ok(());
        }
        for capability in &manifest.capabilities {
            if capability.is_dangerous() {
                return Err(Error::DangerousCapabilityDenied {
                    name: manifest.name.clone(),
                    capability: *capability,
                });
            }
        }
        Ok(())
    }

    /// Directorio de mods observado por el registro.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Nombre del backend de runtime en uso (p. ej. `"luau"`).
    pub fn runtime_name(&self) -> &str {
        self.runtime.name()
    }

    /// Indica si un mod está cargado.
    pub fn contains(&self, name: &str) -> bool {
        self.mods.contains_key(name)
    }

    /// Número de mods cargados.
    pub fn len(&self) -> usize {
        self.mods.len()
    }

    /// Si no hay mods cargados.
    pub fn is_empty(&self) -> bool {
        self.mods.is_empty()
    }

    /// Nombres de los mods cargados, en orden determinista.
    pub fn loaded_names(&self) -> Vec<String> {
        self.mods.keys().cloned().collect()
    }

    /// Acceso a un mod cargado, si existe.
    pub fn get(&self, name: &str) -> Option<&LoadedMod> {
        self.mods.get(name)
    }

    /// Acceso mutable a la instancia de un mod cargado, si existe.
    pub fn instance_mut(&mut self, name: &str) -> Option<&mut (dyn ModInstance + '_)> {
        match self.mods.get_mut(name) {
            Some(loaded) => Some(&mut *loaded.instance),
            None => None,
        }
    }

    /// Carga un mod por nombre (subdirectorio de [`dir`](Self::dir) con
    /// `mod.toml` + scripts).
    ///
    /// Todo o nada: si el manifiesto, un script o la creación de la instancia
    /// fallan, el mod NO queda cargado.
    ///
    /// # Errors
    ///
    /// [`Error::ModAlreadyLoaded`] si ya está cargado; [`Error::InvalidModName`]
    /// si el nombre es inseguro; [`Error::Io`]/[`Error::Toml`]/
    /// [`Error::InvalidManifest`] si los archivos fallan; el error del
    /// runtime si un script no compila o excede el presupuesto al cargarse.
    pub fn load(&mut self, name: &str) -> Result<()> {
        if self.mods.contains_key(name) {
            return Err(Error::ModAlreadyLoaded(name.to_string()));
        }
        let (manifest, scripts) = self.read_mod_files(name)?;
        // Gate de consentimiento (ola A3): capacidades peligrosas sin
        // consentimiento explícito → mod rechazado (el resto sigue).
        self.check_dangerous_consent(&manifest)?;
        let instance = self
            .runtime
            .create_instance(&manifest, &scripts, Arc::clone(&self.host))?;
        self.mods
            .insert(name.to_string(), LoadedMod { manifest, instance });
        Ok(())
    }

    /// Carga todos los subdirectorios con `mod.toml`, en orden de nombre.
    ///
    /// Un mod que falla NO aborta el barrido: se loguea y se continúa con
    /// los demás. Devuelve cuántos mods se cargaron.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] si el directorio de mods no puede leerse.
    pub fn load_all(&mut self) -> Result<usize> {
        let entries = std::fs::read_dir(&self.dir).map_err(|source| Error::Io {
            path: self.dir.clone(),
            source,
        })?;

        let mut names = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|source| Error::Io {
                path: self.dir.clone(),
                source,
            })?;
            let path = entry.path();
            if path.is_dir() && path.join(MANIFEST_FILE).is_file() {
                if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
                    names.push(name.to_string());
                }
            }
        }
        names.sort();

        let mut loaded = 0;
        for name in names {
            match self.load(&name) {
                Ok(()) => loaded += 1,
                Err(error) => {
                    tracing::error!(mod = %name, %error, "failed to load mod; skipping");
                }
            }
        }
        Ok(loaded)
    }

    /// Recarga un mod: crea la instancia nueva ANTES de destruir la vieja,
    /// así un reload fallido deja el mod anterior intacto.
    ///
    /// A la instancia anterior se le despacha `Shutdown` (best effort: el
    /// error se loguea) y luego se destruye: el VM es desechable y el estado
    /// del mundo vive en Rust. Las órdenes encoladas y no drenadas de la
    /// instancia anterior se PERDEN (el servidor debe drenar cada tick).
    ///
    /// Si el mod no estaba cargado, equivale a [`load`](Self::load).
    ///
    /// # Errors
    ///
    /// Los mismos de [`load`](Self::load) más [`Error::Io`] si los archivos
    /// del mod desaparecieron.
    pub fn reload(&mut self, name: &str) -> Result<()> {
        let (manifest, scripts) = self.read_mod_files(name)?;
        // Gate de consentimiento (ola A3): un reload que introduzca una
        // capacidad peligrosa sin consentimiento se rechaza (la instancia
        // anterior queda intacta, garantía de `reload`).
        self.check_dangerous_consent(&manifest)?;
        let instance = self
            .runtime
            .create_instance(&manifest, &scripts, Arc::clone(&self.host))?;

        if let Some(mut previous) = self.mods.remove(name) {
            if let Err(error) = previous.instance.dispatch_event(&ModEvent::Shutdown) {
                tracing::warn!(mod = name, %error, "error during shutdown of the previous instance");
            }
            // `previous` se destruye aquí: el VM viejo muere, el mundo no.
        }

        self.mods
            .insert(name.to_string(), LoadedMod { manifest, instance });
        Ok(())
    }

    /// Descarga un mod: despacha `Shutdown` (best effort) y destruye la VM.
    ///
    /// # Errors
    ///
    /// [`Error::ModNotFound`] si el mod no está cargado.
    pub fn unload(&mut self, name: &str) -> Result<()> {
        let mut loaded = self
            .mods
            .remove(name)
            .ok_or_else(|| Error::ModNotFound(name.to_string()))?;
        if let Err(error) = loaded.instance.dispatch_event(&ModEvent::Shutdown) {
            tracing::warn!(mod = name, %error, "error during shutdown");
        }
        Ok(())
    }

    /// Despacha un evento a los mods cargados (orden determinista), filtrando
    /// por capacidad cuando el evento la exige (ola A2b).
    ///
    /// Según [`ModEvent::required_capability`], `Generate` solo llega a los
    /// mods con `generation` y `NodeChange` solo a los que declaran
    /// `node_events` (menos trabajo y menos superficie: un mod sin la
    /// capacidad no recibe eventos del subsistema). El resto de eventos va a
    /// todos.
    ///
    /// Política de aislamiento: el fallo de un mod no impide que los demás
    /// reciban el evento ni da de baja al mod fallido. Cada error se loguea;
    /// si al menos uno falló, se devuelve [`Error::DispatchFailed`] con un
    /// resumen, para que el servidor pueda registrarlo sin caer.
    ///
    /// # Errors
    ///
    /// [`Error::DispatchFailed`] si algún mod falló al manejar el evento.
    pub fn dispatch_event(&mut self, event: &ModEvent) -> Result<()> {
        let required = event.required_capability();
        let mut failures = Vec::new();
        for (name, loaded) in &mut self.mods {
            let omitted = match required {
                Some(capability) => !loaded.manifest().capabilities.contains(&capability),
                None => false,
            };
            if omitted {
                tracing::debug!(
                    mod = %name,
                    event = event.name(),
                    "evento omitido: el mod no declara la capacidad requerida"
                );
                continue;
            }
            if let Err(error) = loaded.instance.dispatch_event(event) {
                tracing::error!(mod = %name, %error, "mod failed to handle event");
                failures.push(format!("{name}: {error}"));
            }
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(Error::DispatchFailed {
                event: event.name().to_string(),
                details: failures.join("; "),
            })
        }
    }

    /// Drena la cola de comandos de todos los mods, etiquetando cada orden
    /// con el nombre de su mod.
    ///
    /// El servidor ejecuta cada orden con
    /// [`ModHostAccess::execute_command`]
    /// (revalidando la capacidad: defensa en profundidad). Después del
    /// drenado, todas las colas quedan vacías.
    pub fn drain_all_commands(&mut self) -> Vec<(String, ModCommand, Capability)> {
        let mut drained = Vec::new();
        for (name, loaded) in &mut self.mods {
            for (command, capability) in loaded.instance.drain_commands() {
                drained.push((name.clone(), command, capability));
            }
        }
        drained
    }

    /// Ejecuta una consulta sobre un mod cargado (con comprobación de
    /// capacidad dentro de la instancia).
    ///
    /// # Errors
    ///
    /// [`Error::ModNotFound`] si el mod no está cargado.
    pub fn run_query(&mut self, name: &str, query: &ModQuery) -> Result<ModQueryResult> {
        self.instance_mut(name)
            .ok_or_else(|| Error::ModNotFound(name.to_string()))?
            .run_query(query)
    }

    /// Lee y valida los archivos de un mod: `mod.toml` + scripts en orden.
    ///
    /// Los scripts se leen como bytes y se clasifican por extensión:
    /// `*.wasm` → [`ScriptSource::Wasm`] (módulo binario); cualquier otra
    /// extensión → [`ScriptSource::Luau`] (el archivo debe ser UTF-8
    /// válido, si no es [`Error::NonUtf8Script`]).
    fn read_mod_files(&self, name: &str) -> Result<(ModManifest, Vec<(String, ScriptSource)>)> {
        validate_name(name).map_err(|_| Error::InvalidModName(name.to_string()))?;

        let mod_dir = self.dir.join(name);
        let manifest_path = mod_dir.join(MANIFEST_FILE);
        let text = std::fs::read_to_string(&manifest_path).map_err(|source| Error::Io {
            path: manifest_path,
            source,
        })?;
        let manifest = ModManifest::from_toml(&text)?;

        let mut scripts = Vec::with_capacity(manifest.scripts.len());
        for script in &manifest.scripts {
            let path = mod_dir.join(script);
            let bytes = std::fs::read(&path).map_err(|source| Error::Io {
                path: path.clone(),
                source,
            })?;
            let source = if script.ends_with(".wasm") {
                ScriptSource::Wasm(bytes)
            } else {
                match String::from_utf8(bytes) {
                    Ok(code) => ScriptSource::Luau(code),
                    Err(_) => return Err(Error::NonUtf8Script { path }),
                }
            };
            scripts.push((script.clone(), source));
        }
        Ok((manifest, scripts))
    }
}

/// Carga SOLO los manifiestos de `dir` (sin VMs ni scripts): barrido
/// tolerante en orden de nombre (subdirectorios con `mod.toml`, la misma
/// convención que [`ModRegistry::load_all`]). Un mod inválido se loguea y se
/// salta (nunca aborta el barrido; el arranque del servidor jamás falla por
/// mods).
///
/// Lo usa la API de contenido (ola A1): `lserver` registra el contenido
/// declarado por los mods ANTES de que ningún cliente conecte (el registro
/// de contenidos es inmutable una vez compartido); el hilo de mods carga las
/// VMs después con [`ModRegistry::load_all`].
#[must_use]
pub fn load_manifests(dir: &std::path::Path) -> Vec<ModManifest> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    let mut names = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() && path.join(MANIFEST_FILE).is_file() {
            if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
                names.push(name.to_string());
            }
        }
    }
    names.sort();
    for name in names {
        let manifest_path = dir.join(&name).join(MANIFEST_FILE);
        match std::fs::read_to_string(&manifest_path) {
            Ok(toml) => match ModManifest::from_toml(&toml) {
                Ok(manifest) => out.push(manifest),
                Err(err) => {
                    tracing::warn!(mod = %name, %err, "invalid manifest; skipping");
                }
            },
            Err(err) => {
                tracing::warn!(mod = %name, %err, "cannot read manifest; skipping");
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runtime mínimo para probar al registro sin Luau.
    struct NoopRuntime;

    struct NoopInstance;

    impl ModInstance for NoopInstance {
        fn dispatch_event(&mut self, _event: &ModEvent) -> Result<()> {
            Ok(())
        }
        fn run_query(&mut self, _query: &ModQuery) -> Result<ModQueryResult> {
            Ok(ModQueryResult::NotFound)
        }
        fn drain_commands(&mut self) -> Vec<(ModCommand, Capability)> {
            Vec::new()
        }
    }

    impl ModRuntime for NoopRuntime {
        fn name(&self) -> &str {
            "noop"
        }
        fn create_instance(
            &self,
            _manifest: &ModManifest,
            _scripts: &[(String, crate::runtime::ScriptSource)],
            _host: Arc<dyn ModHostAccess>,
        ) -> Result<Box<dyn ModInstance>> {
            Ok(Box::new(NoopInstance))
        }
    }

    #[derive(Default)]
    struct NoopHost;

    impl ModHostAccess for NoopHost {
        fn execute_command(&self, _mod_name: &str, _cmd: ModCommand) -> Result<()> {
            Ok(())
        }
        fn query(&self, _mod_name: &str, _q: &ModQuery) -> ModQueryResult {
            ModQueryResult::NotFound
        }
    }

    fn registry_with_dir(dir: PathBuf) -> ModRegistry {
        ModRegistry::new(Arc::new(NoopRuntime), Arc::new(NoopHost), dir)
    }

    #[test]
    fn load_rejects_unsafe_names() {
        let dir = std::env::temp_dir().join("lmods-registry-test-names");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create dir");
        let mut registry = registry_with_dir(dir);

        assert!(matches!(
            registry.load("../etc"),
            Err(Error::InvalidModName(_))
        ));
        assert!(matches!(registry.load(""), Err(Error::InvalidModName(_))));
        assert!(matches!(
            registry.load("a/b"),
            Err(Error::InvalidModName(_))
        ));
    }

    #[test]
    fn load_missing_mod_is_io_error() {
        let dir = std::env::temp_dir().join("lmods-registry-test-missing");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create dir");
        let mut registry = registry_with_dir(dir);

        let error = registry.load("fantasma").expect_err("missing mod");
        assert!(matches!(error, Error::Io { .. }), "{error}");
        assert!(matches!(
            registry.unload("fantasma"),
            Err(Error::ModNotFound(_))
        ));
    }

    #[test]
    fn load_manifests_reads_valid_mods_and_skips_broken_ones() {
        // API de contenido (ola A1): el barrido tolerante de manifiestos que
        // usa lserver al arrancar (registro de contenido ANTES de clientes).
        let dir = std::env::temp_dir().join("lmods-registry-test-manifests");
        let _ = std::fs::remove_dir_all(&dir);
        // Mod válido CON contenido declarado.
        std::fs::create_dir_all(dir.join("gems")).expect("dir gems");
        std::fs::write(
            dir.join("gems/mod.toml"),
            "name = \"gems\"\nscripts = []\n\n[contents.ruby]\ncolor = \"#e0344e\"\nhardness = 2.0\n",
        )
        .expect("write manifest");
        // Mod roto (TOML inválido): se salta, no aborta.
        std::fs::create_dir_all(dir.join("broken")).expect("dir broken");
        std::fs::write(dir.join("broken/mod.toml"), "name = [unclosed").expect("write broken");
        // Subdirectorio sin mod.toml: ignorado.
        std::fs::create_dir_all(dir.join("notamod")).expect("dir notamod");

        let manifests = load_manifests(&dir);
        assert_eq!(manifests.len(), 1, "solo el mod válido");
        assert_eq!(manifests[0].name, "gems");
        assert!(manifests[0].contents.contains_key("ruby"));

        // Directorio ausente: vacío, sin pánico.
        assert!(load_manifests(&dir.join("does-not-exist")).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_all_skips_broken_mods_and_keeps_going() {
        let dir = std::env::temp_dir().join("lmods-registry-test-loadall");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("broken")).expect("broken dir");
        std::fs::create_dir_all(dir.join("healthy")).expect("healthy dir");
        std::fs::write(
            dir.join("healthy/mod.toml"),
            "name = \"healthy\"\nscripts = []",
        )
        .expect("write");
        // "broken" declara un script inexistente → falla al cargar.
        std::fs::write(
            dir.join("broken/mod.toml"),
            "name = \"broken\"\nscripts = [\"missing.luau\"]",
        )
        .expect("write");

        let mut registry = registry_with_dir(dir);
        assert_eq!(registry.load_all().expect("load_all"), 1);
        assert_eq!(registry.loaded_names(), vec!["healthy".to_string()]);
    }

    #[test]
    fn dangerous_capabilities_require_explicit_consent() {
        // Ola A3: un mod con capacidad peligrosa (engine_hooks / raw_shaders)
        // se RECHAZA sin consentimiento explícito, y carga con él.
        let dir = std::env::temp_dir().join("lmods-registry-test-consent");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("risky")).expect("dir risky");
        std::fs::write(
            dir.join("risky/mod.toml"),
            "name = \"risky\"\nscripts = []\ncapabilities = [\"engine_hooks\"]",
        )
        .expect("write manifest");
        std::fs::create_dir_all(dir.join("safe")).expect("dir safe");
        std::fs::write(
            dir.join("safe/mod.toml"),
            "name = \"safe\"\nscripts = []\ncapabilities = [\"node_edit\", \"physics\", \"entities\"]",
        )
        .expect("write safe manifest");

        // Sin consentimiento: el peligroso se rechaza, el seguro carga.
        let mut registry = registry_with_dir(dir.clone());
        assert!(!registry.dangerous_consent());
        let err = registry
            .load("risky")
            .expect_err("debe rechazar sin consentimiento");
        assert!(
            matches!(
                err,
                Error::DangerousCapabilityDenied {
                    capability: Capability::EngineHooks,
                    ..
                }
            ),
            "{err}"
        );
        assert!(
            registry.load("safe").is_ok(),
            "sin capacidad peligrosa carga"
        );
        // raw_shaders también es peligrosa.
        std::fs::write(
            dir.join("risky/mod.toml"),
            "name = \"risky\"\nscripts = []\ncapabilities = [\"raw_shaders\"]",
        )
        .expect("rewrite");
        let err = registry.load("risky").expect_err("raw_shaders peligrosa");
        assert!(matches!(
            err,
            Error::DangerousCapabilityDenied {
                capability: Capability::RawShaders,
                ..
            }
        ));

        // Con consentimiento explícito: el peligroso carga.
        let mut registry = registry_with_dir(dir.clone());
        registry.set_dangerous_consent(true);
        assert!(registry.dangerous_consent());
        std::fs::write(
            dir.join("risky/mod.toml"),
            "name = \"risky\"\nscripts = []\ncapabilities = [\"engine_hooks\"]",
        )
        .expect("rewrite");
        assert!(registry.load("risky").is_ok(), "con consentimiento carga");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn registry_run_query_requires_loaded_mod() {
        let dir = std::env::temp_dir().join("lmods-registry-test-query");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create dir");
        let mut registry = registry_with_dir(dir);
        assert!(matches!(
            registry.run_query("nadie", &ModQuery::GetTime),
            Err(Error::ModNotFound(_))
        ));
    }
}
