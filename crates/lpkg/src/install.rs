//! Instalador de paquetes de mod.
//!
//! Provee [`Installer`], que gestiona el ciclo de vida de los paquetes
//! instalados en el directorio de mods:
//! - instalacion desde el catalogo (descarga, verificacion de SHA-256,
//!   validacion de zip y de `mod.toml`, extraccion a staging, renombrado
//!   atomico),
//! - actualización conservando la configuracion de usuario,
//! - desinstalacion, activar/desactivar y listado de instalados con hash y
//!   version.
//!
//! Nunca se escribe ni borra fuera del directorio de mods gestionado.

use std::path::{Path, PathBuf};

use lmods::manifest::ModManifest;
use serde::{Deserialize, Serialize};

use crate::capability::summarize_capabilities;
use crate::catalog::Catalog;
use crate::error::{Error, Result};
use crate::package::{extract_archive, validate_archive, ZipLimits};
use crate::transport::Fetcher;

/// Meta informacion de un paquete instalado (guardada en
/// `<mods_dir>/<id>/.lpkg-meta.json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct InstalledMeta {
    /// Version instalada.
    pub version: String,
    /// SHA-256 del archivo fuente (hexadecimal).
    pub sha256: String,
    /// Capacidades declaradas por el paquete.
    pub capabilities: Vec<String>,
    /// Capacidades peligrosas (subconjunto de `capabilities`).
    pub dangerous_capabilities: Vec<String>,
    /// Si el paquete esta activado (la UI decide si lo carga).
    pub enabled: bool,
    /// Momento de instalacion (segundos desde la era Unix, opcional).
    pub installed_at: Option<u64>,
}

/// Paquete instalado con su informacion de meta.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledPackage {
    /// Identificador del paquete (nombre del directorio).
    pub id: String,
    /// Version instalada.
    pub version: String,
    /// SHA-256 del archivo fuente.
    pub sha256: String,
    /// Capacidades declaradas.
    pub capabilities: Vec<String>,
    /// Capacidades peligrosas.
    pub dangerous_capabilities: Vec<String>,
    /// Si esta activado.
    pub enabled: bool,
}

const META_FILE: &str = ".lpkg-meta.json";
const STAGING_DIR: &str = ".staging";

/// Instalador de paquetes. Todo ocurre dentro de `mods_dir` (y su subdirectorio
/// de staging `.staging`); nunca se toca nada fuera.
pub struct Installer {
    /// Directorio raiz de mods gestionado.
    mods_dir: PathBuf,
    /// Directorio de staging (mismo sistema de archivos que `mods_dir` para
    /// renombrados atomicos).
    staging_root: PathBuf,
    /// Fetcher para descargar paquetes.
    fetcher: Box<dyn Fetcher>,
    /// Limites de validacion de zip.
    zip_limits: ZipLimits,
}

impl Installer {
    /// Crea un instalador para `mods_dir`. Crea el directorio y el de staging
    /// si faltan.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] si no se pueden crear los directorios.
    pub fn new(mods_dir: PathBuf, fetcher: Box<dyn Fetcher>) -> Result<Self> {
        let staging_root = mods_dir.join(STAGING_DIR);
        std::fs::create_dir_all(&mods_dir).map_err(|source| Error::Io {
            path: mods_dir.display().to_string(),
            source,
        })?;
        std::fs::create_dir_all(&staging_root).map_err(|source| Error::Io {
            path: staging_root.display().to_string(),
            source,
        })?;
        Ok(Self {
            mods_dir,
            staging_root,
            fetcher,
            zip_limits: ZipLimits::default(),
        })
    }

    /// Establece limites personalizados de validacion de zip.
    #[must_use]
    pub fn with_zip_limits(mut self, limits: ZipLimits) -> Self {
        self.zip_limits = limits;
        self
    }

    /// Ruta del directorio de un paquete instalado.
    #[must_use]
    pub fn package_dir(&self, id: &str) -> PathBuf {
        self.mods_dir.join(id)
    }

    /// Ruta del archivo de meta de un paquete instalado.
    #[must_use]
    pub fn meta_path(&self, id: &str) -> PathBuf {
        self.package_dir(id).join(META_FILE)
    }

    /// Momento actual en segundos desde la era Unix.
    fn now_secs() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }

    /// Lee la meta de un paquete instalado.
    fn read_meta(&self, id: &str) -> Result<InstalledMeta> {
        let path = self.meta_path(id);
        let data = std::fs::read(&path).map_err(|source| Error::Io {
            path: path.display().to_string(),
            source,
        })?;
        serde_json::from_slice(&data).map_err(Error::Catalog)
    }

    /// Escribe la meta de un paquete instalado.
    fn write_meta(&self, id: &str, meta: &InstalledMeta) -> Result<()> {
        let path = self.meta_path(id);
        let data = serde_json::to_vec_pretty(meta).map_err(Error::Catalog)?;
        // Escritura atomica del meta.
        let temp = path.with_extension("tmp");
        {
            use std::io::Write;
            let mut f = std::fs::File::create(&temp).map_err(|source| Error::Io {
                path: temp.display().to_string(),
                source,
            })?;
            f.write_all(&data).map_err(|source| Error::Io {
                path: temp.display().to_string(),
                source,
            })?;
            f.sync_all().map_err(|source| Error::Io {
                path: temp.display().to_string(),
                source,
            })?;
        }
        std::fs::rename(&temp, &path).map_err(|source| Error::Io {
            path: path.display().to_string(),
            source,
        })?;
        Ok(())
    }

    /// Asegura que `path` esta dentro de `root` (defensa contra traversal).
    fn ensure_within(path: &Path, root: &Path) -> Result<()> {
        let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let root_canonical = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        if !canonical.starts_with(&root_canonical) {
            return Err(Error::ZipSlip {
                path: path.display().to_string(),
            });
        }
        Ok(())
    }

    /// Lista los paquetes instalados con su meta.
    ///
    /// Ignora directorios sin `mod.toml` valida y el directorio de staging.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] si no se puede leer el directorio de mods.
    pub fn list_installed(&self) -> Result<Vec<InstalledPackage>> {
        let mut out = Vec::new();
        let entries = std::fs::read_dir(&self.mods_dir).map_err(|source| Error::Io {
            path: self.mods_dir.display().to_string(),
            source,
        })?;
        for entry in entries {
            let entry = entry.map_err(|source| Error::Io {
                path: self.mods_dir.display().to_string(),
                source,
            })?;
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let id = match path.file_name().and_then(|n| n.to_str()) {
                Some(n) if n == STAGING_DIR || n.starts_with('.') => continue,
                Some(n) => n.to_string(),
                None => continue,
            };
            // Solo considerar directorios con mod.toml y meta.
            if !path.join("mod.toml").exists() || !self.meta_path(&id).exists() {
                continue;
            }
            let meta = self.read_meta(&id).unwrap_or_else(|_| InstalledMeta {
                version: String::new(),
                sha256: String::new(),
                capabilities: Vec::new(),
                dangerous_capabilities: Vec::new(),
                enabled: true,
                installed_at: None,
            });
            out.push(InstalledPackage {
                id: id.clone(),
                version: meta.version.clone(),
                sha256: meta.sha256.clone(),
                capabilities: meta.capabilities.clone(),
                dangerous_capabilities: meta.dangerous_capabilities.clone(),
                enabled: meta.enabled,
            });
        }
        out.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(out)
    }

    /// Devuelve el resumen de capacidades (normales / peligrosas) de un paquete
    /// instalado, para que la UI pida consentimiento antes de activarlo.
    ///
    /// # Errors
    ///
    /// [`Error::NotInstalled`] si el paquete no esta instalado.
    pub fn capability_summary(&self, id: &str) -> Result<crate::capability::CapabilitySummary> {
        if !self.package_dir(id).exists() {
            return Err(Error::NotInstalled { id: id.to_string() });
        }
        let meta = self.read_meta(id)?;
        Ok(summarize_capabilities(&meta.capabilities))
    }

    /// Instala un paquete desde el catalogo.
    ///
    /// Resuelve la version mas reciente que satisface `version_req`, descarga
    /// el archivo verificando su SHA-256 contra el catalogo, valida el zip y
    /// el `mod.toml` (reutilizando `lmods`), y lo instala de forma atomica en
    /// `<mods_dir>/<id>`.
    ///
    /// # Errors
    ///
    /// Errores de resolucion, transporte, checksum, zip, manifiesto o E/S.
    /// Nunca deja el paquete a medio instalar (se usa staging y se limpia en
    /// caso de fallo).
    pub fn install_from_catalog(
        &mut self,
        catalog: &Catalog,
        id: &str,
        version_req: &str,
    ) -> Result<InstalledPackage> {
        if self.package_dir(id).exists() {
            return Err(Error::AlreadyInstalled { id: id.to_string() });
        }
        let version = catalog.resolve_version(id, version_req)?;
        let sha256_hex = version.sha256.as_str();

        // Staging: archivo comprimido y directorio de extraccion.
        let staging_archive = self
            .staging_root
            .join(format!("{id}-{}.lpak", version.version));
        let staging_dir = self.staging_root.join(id);
        let _ = std::fs::remove_dir_all(&staging_dir);
        let _ = std::fs::remove_file(&staging_archive);

        // 1. Descarga con hash en streaming.
        let (size, hash) = self
            .fetcher
            .download_hashed(&version.download_url, &staging_archive)?;
        let _ = size;
        let hash_hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
        if hash_hex.to_lowercase() != sha256_hex.to_lowercase() {
            let _ = std::fs::remove_file(&staging_archive);
            return Err(Error::ChecksumMismatch {
                url: version.download_url.clone(),
                expected: sha256_hex.to_string(),
                got: hash_hex,
            });
        }

        // 2. Validar zip.
        validate_archive(&staging_archive, &self.zip_limits)?;

        // 3. Extraer a staging.
        extract_archive(&staging_archive, &staging_dir, &self.zip_limits)?;

        // 4. Validar mod.toml (reutiliza lmods).
        let manifest_path = staging_dir.join("mod.toml");
        let manifest_toml =
            std::fs::read_to_string(&manifest_path).map_err(|source| Error::Io {
                path: manifest_path.display().to_string(),
                source,
            })?;
        let manifest =
            ModManifest::from_toml(&manifest_toml).map_err(|e| Error::InvalidManifest {
                name: id.to_string(),
                reason: e.to_string(),
            })?;

        // 5. Capacidades y resumen.
        let capabilities: Vec<String> = manifest
            .capabilities
            .iter()
            .map(|c| c.as_str().to_string())
            .collect();
        let summary = summarize_capabilities(&capabilities);

        // 6. Escribir meta dentro del staging (viaja con el paquete al renombrar).
        let meta = InstalledMeta {
            version: version.version.clone(),
            sha256: version.sha256.clone(),
            capabilities: capabilities.clone(),
            dangerous_capabilities: summary.dangerous.clone(),
            enabled: false, // no se activa automaticamente; la UI pide consentimiento
            installed_at: Some(Self::now_secs()),
        };
        let meta_path = staging_dir.join(META_FILE);
        let meta_data = serde_json::to_vec_pretty(&meta).map_err(Error::Catalog)?;
        std::fs::write(&meta_path, meta_data).map_err(|source| Error::Io {
            path: meta_path.display().to_string(),
            source,
        })?;

        // 7. Instalacion atomica: renombrar staging -> mods_dir/<id> (mismo FS).
        let target = self.package_dir(id);
        match std::fs::rename(&staging_dir, &target) {
            Ok(()) => {}
            Err(source) => {
                let _ = std::fs::remove_dir_all(&staging_dir);
                let _ = std::fs::remove_file(&staging_archive);
                return Err(Error::Io {
                    path: target.display().to_string(),
                    source,
                });
            }
        }
        let _ = std::fs::remove_file(&staging_archive);

        Ok(InstalledPackage {
            id: id.to_string(),
            version: meta.version,
            sha256: meta.sha256,
            capabilities,
            dangerous_capabilities: summary.dangerous,
            enabled: meta.enabled,
        })
    }

    /// Actualiza un paquete instalado a la ultima version que satisfaga
    /// `version_req` (por defecto `"*"` = mas reciente). Conserva la
    /// configuracion de usuario (`user.toml` y el directorio `user_data/`, si
    /// existen) y el estado de activacion (`enabled`).
    ///
    /// La operación es atomica con rollback: si falla despues de mover la
    /// version anterior, se restaura.
    ///
    /// # Errors
    ///
    /// [`Error::NotInstalled`] si el paquete no esta instalado; errores de
    /// resolucion, transporte, checksum, zip, manifiesto o E/S.
    pub fn update(
        &mut self,
        catalog: &Catalog,
        id: &str,
        version_req: Option<&str>,
    ) -> Result<InstalledPackage> {
        let target = self.package_dir(id);
        if !target.exists() || !self.meta_path(id).exists() {
            return Err(Error::NotInstalled { id: id.to_string() });
        }
        let old_meta = self.read_meta(id)?;
        let req = version_req.unwrap_or("*");
        let version = catalog.resolve_version(id, req)?;

        // Ya esta actualizado.
        if version.version == old_meta.version {
            return Ok(InstalledPackage {
                id: id.to_string(),
                version: old_meta.version.clone(),
                sha256: old_meta.sha256.clone(),
                capabilities: old_meta.capabilities.clone(),
                dangerous_capabilities: old_meta.dangerous_capabilities.clone(),
                enabled: old_meta.enabled,
            });
        }

        let staging_new = self.staging_root.join(format!("{id}.new"));
        let _ = std::fs::remove_dir_all(&staging_new);
        let staging_archive = self
            .staging_root
            .join(format!("{id}-{}.lpak", version.version));
        let _ = std::fs::remove_file(&staging_archive);

        let result = (|| -> Result<InstalledPackage> {
            // 1. Descarga y verifica hash.
            let (_size, hash) = self
                .fetcher
                .download_hashed(&version.download_url, &staging_archive)?;
            let hash_hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
            if hash_hex.to_lowercase() != version.sha256.to_lowercase() {
                return Err(Error::ChecksumMismatch {
                    url: version.download_url.clone(),
                    expected: version.sha256.clone(),
                    got: hash_hex,
                });
            }

            // 2. Validar zip y extraer a staging.
            validate_archive(&staging_archive, &self.zip_limits)?;
            extract_archive(&staging_archive, &staging_new, &self.zip_limits)?;

            // 3. Validar mod.toml.
            let manifest_path = staging_new.join("mod.toml");
            let manifest_toml =
                std::fs::read_to_string(&manifest_path).map_err(|source| Error::Io {
                    path: manifest_path.display().to_string(),
                    source,
                })?;
            let manifest =
                ModManifest::from_toml(&manifest_toml).map_err(|e| Error::InvalidManifest {
                    name: id.to_string(),
                    reason: e.to_string(),
                })?;
            let capabilities: Vec<String> = manifest
                .capabilities
                .iter()
                .map(|c| c.as_str().to_string())
                .collect();
            let summary = summarize_capabilities(&capabilities);

            // 4. Conservar configuracion de usuario de la version anterior.
            Self::preserve_user_config(&target, &staging_new);

            // 5. Escribir meta en staging.
            let meta = InstalledMeta {
                version: version.version.clone(),
                sha256: version.sha256.clone(),
                capabilities: capabilities.clone(),
                dangerous_capabilities: summary.dangerous.clone(),
                enabled: old_meta.enabled,
                installed_at: Some(Self::now_secs()),
            };
            let meta_data = serde_json::to_vec_pretty(&meta).map_err(Error::Catalog)?;
            std::fs::write(staging_new.join(META_FILE), &meta_data).map_err(|source| {
                Error::Io {
                    path: staging_new.join(META_FILE).display().to_string(),
                    source,
                }
            })?;

            // 6. Cambio atomico con rollback.
            let old_backup = self.mods_dir.join(format!("{id}.old"));
            let _ = std::fs::remove_dir_all(&old_backup);
            std::fs::rename(&target, &old_backup).map_err(|source| Error::Io {
                path: target.display().to_string(),
                source,
            })?;
            // Punto de no retorno parcial: si falla el siguiente renombrado,
            // restaurar desde .old.
            match std::fs::rename(&staging_new, &target) {
                Ok(()) => {}
                Err(source) => {
                    let _ = std::fs::rename(&old_backup, &target);
                    return Err(Error::Io {
                        path: target.display().to_string(),
                        source,
                    });
                }
            }
            // Eliminar la version anterior.
            let _ = std::fs::remove_dir_all(&old_backup);
            let _ = std::fs::remove_file(&staging_archive);

            Ok(InstalledPackage {
                id: id.to_string(),
                version: meta.version,
                sha256: meta.sha256,
                capabilities,
                dangerous_capabilities: summary.dangerous,
                enabled: meta.enabled,
            })
        })();

        // Limpiar staging en cualquier caso.
        let _ = std::fs::remove_dir_all(&staging_new);
        let _ = std::fs::remove_file(&staging_archive);
        result
    }

    /// Copia la configuracion de usuario (`user.toml` y `user_data/`) de
    /// `src_dir` a `dst_dir` si existen.
    fn preserve_user_config(src_dir: &Path, dst_dir: &Path) {
        let user_toml = src_dir.join("user.toml");
        if user_toml.exists() {
            let _ = std::fs::copy(&user_toml, dst_dir.join("user.toml"));
        }
        let user_data = src_dir.join("user_data");
        if user_data.is_dir() {
            let _ = copy_dir_all(&user_data, &dst_dir.join("user_data"));
        }
    }

    /// Desinstala un paquete. Solo elimina `<mods_dir>/<id>` (dentro del
    /// directorio gestionado).
    ///
    /// # Errors
    ///
    /// [`Error::NotInstalled`] si no esta instalado; [`Error::Io`] en falla de
    /// borrado.
    pub fn uninstall(&mut self, id: &str) -> Result<()> {
        let target = self.package_dir(id);
        if !target.exists() {
            return Err(Error::NotInstalled { id: id.to_string() });
        }
        Self::ensure_within(&target, &self.mods_dir)?;
        std::fs::remove_dir_all(&target).map_err(|source| Error::Io {
            path: target.display().to_string(),
            source,
        })?;
        let meta_path = self.meta_path(id);
        let _ = std::fs::remove_file(&meta_path);
        Ok(())
    }

    /// Activa o desactiva un paquete instalado (actualiza el flag `enabled` en
    /// su meta). `lpkg` no activa capacidades peligrosas por si solo: este
    /// cambio solo refleja la decision de la UI/usuario.
    ///
    /// # Errors
    ///
    /// [`Error::NotInstalled`] si el paquete no esta instalado.
    pub fn set_enabled(&mut self, id: &str, enabled: bool) -> Result<()> {
        let target = self.package_dir(id);
        if !target.exists() || !self.meta_path(id).exists() {
            return Err(Error::NotInstalled { id: id.to_string() });
        }
        let mut meta = self.read_meta(id)?;
        meta.enabled = enabled;
        self.write_meta(id, &meta)
    }

    /// Directorio raiz de mods gestionado (solo lectura).
    #[must_use]
    pub fn mods_dir(&self) -> &Path {
        &self.mods_dir
    }
}

/// Copia recursiva de un directorio (para preservar configuracion de usuario).
fn copy_dir_all(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        if src_path.is_dir() {
            copy_dir_all(&src_path, &dst_path)?;
        } else {
            std::fs::copy(&src_path, &dst_path)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{Catalog, Package, Version};
    use crate::transport::MockFetcher;
    use sha2::{Digest, Sha256};
    use std::io::Write;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static TMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

    fn make_catalog() -> Catalog {
        let mut c = Catalog::default_catalog();
        c.packages.push(Package {
            id: "demo".into(),
            name: "Demo".into(),
            author: "a".into(),
            license: "MIT".into(),
            categories: vec!["juego".into()],
            tags: vec![],
            capabilities: vec!["node_read".into(), "engine_hooks".into()],
            api_version: "1".into(),
            engine_min: "0.1".into(),
            description: "d".into(),
            screenshots: vec![],
            versions: vec![
                Version {
                    version: "1.0.0".into(),
                    release: "2026-01-01".into(),
                    download_url: "https://example.com/demo-1.0.0.lpak".into(),
                    sha256: "0".repeat(64),
                    size: 10,
                    dependencies: vec![],
                    description: None,
                },
                Version {
                    version: "2.0.0".into(),
                    release: "2026-02-01".into(),
                    download_url: "https://example.com/demo-2.0.0.lpak".into(),
                    sha256: "0".repeat(64),
                    size: 10,
                    dependencies: vec![],
                    description: None,
                },
            ],
        });
        c
    }

    fn make_zip_lpak(bytes: &[u8]) -> Vec<u8> {
        let cursor = std::io::Cursor::new(Vec::new());
        let mut zip = zip::write::ZipWriter::new(cursor);
        let options = zip::write::FileOptions::default();
        zip.start_file("mod.toml", options).unwrap();
        zip.write_all(
            b"name = \"demo\"\nscripts = []\ncapabilities = [\"node_read\", \"engine_hooks\"]\n",
        )
        .unwrap();
        zip.start_file("init.luau", options).unwrap();
        zip.write_all(bytes).unwrap();
        zip.finish().unwrap().into_inner()
    }

    fn temp_mods_dir() -> PathBuf {
        let n = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("lpkg-mods-{}-{}", std::process::id(), n))
    }

    #[test]
    fn install_from_catalog_ok() {
        let dir = temp_mods_dir();
        let _ = std::fs::remove_dir_all(&dir);
        let mut c = make_catalog();
        // Calcular hash real del lpak para ponerlo en el catalogo.
        let lpak = make_zip_lpak(b"print('demo')\n");
        let mut hasher = Sha256::new();
        hasher.update(&lpak);
        let hash: String = hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        c.packages[0].versions[0].sha256 = hash.clone();
        c.packages[0].versions[0].download_url = "https://example.com/demo-1.0.0.lpak".into();

        let mut fetcher = MockFetcher::new();
        fetcher.insert("https://example.com/demo-1.0.0.lpak", lpak);

        let mut installer = Installer::new(dir.clone(), Box::new(fetcher)).expect("installer");
        let installed = installer
            .install_from_catalog(&c, "demo", "1.0.0")
            .expect("instalar");
        assert_eq!(installed.id, "demo");
        assert_eq!(installed.version, "1.0.0");
        assert_eq!(installed.sha256, hash);
        assert!(!installed.enabled); // no se activa sola
        assert!(dir.join("demo/mod.toml").exists());
        assert!(dir.join("demo/.lpkg-meta.json").exists());
        // Staging limpio.
        assert!(!dir.join(".staging/demo").exists());
    }

    #[test]
    fn install_bad_checksum_is_rejected() {
        let dir = temp_mods_dir();
        let _ = std::fs::remove_dir_all(&dir);
        let mut c = make_catalog();
        c.packages[0].versions[0].sha256 = "f".repeat(64); // hash falso
        let mut fetcher = MockFetcher::new();
        fetcher.insert("https://example.com/demo-1.0.0.lpak", make_zip_lpak(b"x\n"));
        let mut installer = Installer::new(dir.clone(), Box::new(fetcher)).expect("installer");
        let err = installer
            .install_from_catalog(&c, "demo", "1.0.0")
            .unwrap_err();
        assert!(matches!(err, Error::ChecksumMismatch { .. }));
        // Nada instalado.
        assert!(!dir.join("demo").exists());
    }

    #[test]
    fn install_zip_slip_is_rejected() {
        let dir = temp_mods_dir();
        let _ = std::fs::remove_dir_all(&dir);
        let mut c = make_catalog();
        // Forzar zip-slip reconstruyendo el lpak con ruta insegura.
        let cursor = std::io::Cursor::new(Vec::new());
        let mut zip = zip::write::ZipWriter::new(cursor);
        let options = zip::write::FileOptions::default();
        zip.start_file("../../evil.txt", options).unwrap();
        zip.write_all(b"x\n").unwrap();
        let slip_lpak = zip.finish().unwrap().into_inner();
        let mut hasher = Sha256::new();
        hasher.update(&slip_lpak);
        let hash: String = hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        c.packages[0].versions[0].sha256 = hash;
        let mut fetcher = MockFetcher::new();
        fetcher.insert("https://example.com/demo-1.0.0.lpak", slip_lpak);
        let mut installer = Installer::new(dir.clone(), Box::new(fetcher)).expect("installer");
        let err = installer
            .install_from_catalog(&c, "demo", "1.0.0")
            .unwrap_err();
        assert!(matches!(err, Error::ZipSlip { .. }));
        assert!(!dir.join("demo").exists());
    }

    #[test]
    fn install_invalid_manifest_is_rejected() {
        let dir = temp_mods_dir();
        let _ = std::fs::remove_dir_all(&dir);
        let mut c = make_catalog();
        // lpak con mod.toml invalido (nombre vacio).
        let cursor = std::io::Cursor::new(Vec::new());
        let mut zip = zip::write::ZipWriter::new(cursor);
        let options = zip::write::FileOptions::default();
        zip.start_file("mod.toml", options).unwrap();
        zip.write_all(b"name = \"\"\nscripts = []\n").unwrap();
        let bad_lpak = zip.finish().unwrap().into_inner();
        let mut hasher = Sha256::new();
        hasher.update(&bad_lpak);
        let hash: String = hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        c.packages[0].versions[0].sha256 = hash;
        let mut fetcher = MockFetcher::new();
        fetcher.insert("https://example.com/demo-1.0.0.lpak", bad_lpak);
        let mut installer = Installer::new(dir.clone(), Box::new(fetcher)).expect("installer");
        let err = installer
            .install_from_catalog(&c, "demo", "1.0.0")
            .unwrap_err();
        assert!(matches!(err, Error::InvalidManifest { .. }));
        assert!(!dir.join("demo").exists());
    }

    #[test]
    fn list_installed_and_capability_summary() {
        let dir = temp_mods_dir();
        let _ = std::fs::remove_dir_all(&dir);
        let mut c = make_catalog();
        let lpak = make_zip_lpak(b"print('demo')\n");
        let mut hasher = Sha256::new();
        hasher.update(&lpak);
        let hash: String = hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        c.packages[0].versions[0].sha256 = hash.clone();
        let mut fetcher = MockFetcher::new();
        fetcher.insert("https://example.com/demo-1.0.0.lpak", lpak);
        let mut installer = Installer::new(dir.clone(), Box::new(fetcher)).expect("installer");
        installer
            .install_from_catalog(&c, "demo", "1.0.0")
            .expect("instalar");

        let list = installer.list_installed().expect("listar");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, "demo");
        assert_eq!(list[0].version, "1.0.0");

        let summary = installer.capability_summary("demo").expect("summary");
        // engine_hooks es peligrosa; node_read normal.
        assert!(summary.dangerous.contains(&"engine_hooks".to_string()));
        assert!(summary.normal.contains(&"node_read".to_string()));
        assert!(!summary.normal.contains(&"engine_hooks".to_string()));
    }

    #[test]
    fn set_enabled_toggle() {
        let dir = temp_mods_dir();
        let _ = std::fs::remove_dir_all(&dir);
        let mut c = make_catalog();
        let lpak = make_zip_lpak(b"print('demo')\n");
        let mut hasher = Sha256::new();
        hasher.update(&lpak);
        let hash: String = hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        c.packages[0].versions[0].sha256 = hash;
        let mut fetcher = MockFetcher::new();
        fetcher.insert("https://example.com/demo-1.0.0.lpak", lpak);
        let mut installer = Installer::new(dir.clone(), Box::new(fetcher)).expect("installer");
        installer
            .install_from_catalog(&c, "demo", "1.0.0")
            .expect("instalar");
        installer.set_enabled("demo", true).expect("activar");
        assert!(installer.list_installed().expect("listar")[0].enabled);
        installer.set_enabled("demo", false).expect("desactivar");
        assert!(!installer.list_installed().expect("listar")[0].enabled);
        // No instalado -> error.
        assert!(installer.set_enabled("nope", true).is_err());
    }

    #[test]
    fn update_preserves_version_and_rolls_back_on_bad_checksum() {
        let dir = temp_mods_dir();
        let _ = std::fs::remove_dir_all(&dir);
        // Instalar v1.0.0.
        let mut c = make_catalog();
        let lpak_v1 = make_zip_lpak(b"print('v1')\n");
        let mut h = Sha256::new();
        h.update(&lpak_v1);
        let hash_v1: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
        c.packages[0].versions[0].sha256 = hash_v1.clone();
        let mut fetcher = MockFetcher::new();
        fetcher.insert("https://example.com/demo-1.0.0.lpak", lpak_v1);
        // v2.0.0 con hash MAL (para forzar fallo de actualizacion).
        c.packages[0].versions[1].sha256 = "f".repeat(64);
        fetcher.insert(
            "https://example.com/demo-2.0.0.lpak",
            make_zip_lpak(b"print('v2')\n"),
        );
        let mut installer = Installer::new(dir.clone(), Box::new(fetcher)).expect("installer");
        installer
            .install_from_catalog(&c, "demo", "1.0.0")
            .expect("instalar v1");
        // Actualizar a v2 (que falla por checksum) -> rollback, v1 sigue instalada.
        let err = installer.update(&c, "demo", Some("2.0.0")).unwrap_err();
        assert!(matches!(err, Error::ChecksumMismatch { .. }));
        let list = installer.list_installed().expect("listar");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].version, "1.0.0");
    }

    #[test]
    fn update_ok_new_version() {
        let dir = temp_mods_dir();
        let _ = std::fs::remove_dir_all(&dir);
        let mut c = make_catalog();
        let lpak_v1 = make_zip_lpak(b"print('v1')\n");
        let mut h = Sha256::new();
        h.update(&lpak_v1);
        let hash_v1: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
        c.packages[0].versions[0].sha256 = hash_v1.clone();
        let lpak_v2 = make_zip_lpak(b"print('v2')\n");
        let mut h2 = Sha256::new();
        h2.update(&lpak_v2);
        let hash_v2: String = h2.finalize().iter().map(|b| format!("{b:02x}")).collect();
        c.packages[0].versions[1].sha256 = hash_v2.clone();
        let mut fetcher = MockFetcher::new();
        fetcher.insert("https://example.com/demo-1.0.0.lpak", lpak_v1);
        fetcher.insert("https://example.com/demo-2.0.0.lpak", lpak_v2);
        let mut installer = Installer::new(dir.clone(), Box::new(fetcher)).expect("installer");
        installer
            .install_from_catalog(&c, "demo", "1.0.0")
            .expect("instalar v1");
        installer.set_enabled("demo", true).expect("activar");
        let updated = installer
            .update(&c, "demo", Some("2.0.0"))
            .expect("actualizar");
        assert_eq!(updated.version, "2.0.0");
        assert!(updated.enabled); // se conserva enabled
        assert!(dir.join("demo/mod.toml").exists());
    }

    #[test]
    fn uninstall_removes_package() {
        let dir = temp_mods_dir();
        let _ = std::fs::remove_dir_all(&dir);
        let mut c = make_catalog();
        let lpak = make_zip_lpak(b"print('demo')\n");
        let mut h = Sha256::new();
        h.update(&lpak);
        let hash: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
        c.packages[0].versions[0].sha256 = hash;
        let mut fetcher = MockFetcher::new();
        fetcher.insert("https://example.com/demo-1.0.0.lpak", lpak);
        let mut installer = Installer::new(dir.clone(), Box::new(fetcher)).expect("installer");
        installer
            .install_from_catalog(&c, "demo", "1.0.0")
            .expect("instalar");
        installer.uninstall("demo").expect("desinstalar");
        assert!(!dir.join("demo").exists());
        assert!(installer.list_installed().expect("listar").is_empty());
        assert!(installer.uninstall("demo").is_err()); // ya no esta
    }

    #[test]
    fn never_writes_outside_mods_dir() {
        // ensure_within rechaza rutas fuera de mods_dir.
        let dir = temp_mods_dir();
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("crear");
        let fetcher = MockFetcher::new();
        let _installer = Installer::new(dir.clone(), Box::new(fetcher)).expect("installer");
        let outside = std::env::temp_dir().join("fuera-de-mods");
        assert!(Installer::ensure_within(&outside, &dir).is_err());
        assert!(Installer::ensure_within(&dir.join("demo"), &dir).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn install_already_installed_error() {
        let dir = temp_mods_dir();
        let _ = std::fs::remove_dir_all(&dir);
        let mut c = make_catalog();
        let lpak = make_zip_lpak(b"print('demo')\n");
        let mut h = Sha256::new();
        h.update(&lpak);
        let hash: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
        c.packages[0].versions[0].sha256 = hash;
        let mut fetcher = MockFetcher::new();
        fetcher.insert("https://example.com/demo-1.0.0.lpak", lpak);
        let mut installer = Installer::new(dir.clone(), Box::new(fetcher)).expect("installer");
        installer
            .install_from_catalog(&c, "demo", "1.0.0")
            .expect("instalar");
        let err = installer
            .install_from_catalog(&c, "demo", "1.0.0")
            .unwrap_err();
        assert!(matches!(err, Error::AlreadyInstalled { .. }));
    }
}
