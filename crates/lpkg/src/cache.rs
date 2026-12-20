//! Cache offline del indice del catalogo.
//!
//! Almacena el indice JSON del catalogo en disco junto con un archivo de
//! metadatos (momento de descarga y tamano). Ofrece:
//! - caducidad por TTL (despues de `ttl_secs` el indice se considera obsoleto),
//! - tamano acotado (`max_size_bytes`; al excederse se evictan las entradas
//!   mas antiguas),
//! - escritura atomica (archivo temporal + `sync_all` + `rename`) para no
//!   dejar el indice a medio escribir.
//!
//! La cache es tolerante: un archivo corrupto se ignora (se registra y se
//! trata como ausencia de cache) en lugar de fallar el arranque.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::catalog::Catalog;
use crate::error::{Error, Result};

/// Opciones de la cache offline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogCacheOptions {
    /// Directorio donde se guardan los indices en cache.
    pub cache_dir: PathBuf,
    /// Tiempo de vida de una entrada en segundos. `0` = caducidad inmediata
    /// (la entrada nunca se considera valida).
    pub ttl_secs: u64,
    /// Tamano total maximo en bytes de todas las entradas en cache. Al
    /// excederse, se eliminan las mas antiguas (`fetched_at`).
    pub max_size_bytes: u64,
}

/// Metadatos de una entrada almacenada.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct CacheEntryMeta {
    /// Momento de descarga en segundos desde la era Unix.
    pub fetched_at: u64,
    /// Tamano en bytes del archivo JSON almacenado.
    pub size_bytes: u64,
    /// Clave de la entrada.
    pub key: String,
}

/// Mapa de claves a metadatos, guardado en `metadata.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct CacheMetadata {
    entries: BTreeMap<String, CacheEntryMeta>,
}

/// Cache offline del indice del catalogo.
pub struct CatalogCache {
    options: CatalogCacheOptions,
    metadata: CacheMetadata,
}

impl CatalogCache {
    /// Crea una cache para `options`. Si el directorio no existe se crea.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] si no se puede crear el directorio ni leer/crear los
    /// metadatos existentes.
    pub fn new(options: CatalogCacheOptions) -> Result<Self> {
        std::fs::create_dir_all(&options.cache_dir).map_err(|source| Error::Io {
            path: options.cache_dir.display().to_string(),
            source,
        })?;
        let metadata = Self::load_metadata(&options.cache_dir)?;
        Ok(Self { options, metadata })
    }

    /// Ruta del archivo JSON de una clave.
    fn entry_path(cache_dir: &Path, key: &str) -> PathBuf {
        // Nombre de archivo seguro: solo alfanumerico, guion, guion bajo,
        // punto; cualquier otro caracter se reemplaza por guion bajo.
        let safe: String = key
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        cache_dir.join(format!("{safe}.json"))
    }

    /// Ruta del archivo de metadatos.
    fn metadata_path(cache_dir: &Path) -> PathBuf {
        cache_dir.join("metadata.json")
    }

    /// Carga los metadatos existentes (tolerante: archivo ausente o corrupto
    /// devuelve metadatos vacios).
    fn load_metadata(cache_dir: &Path) -> Result<CacheMetadata> {
        let path = Self::metadata_path(cache_dir);
        match std::fs::read(&path) {
            Ok(data) => match serde_json::from_slice(&data) {
                Ok(meta) => Ok(meta),
                Err(_) => {
                    // Metadatos corruptos: empezar de cero (tolerante).
                    Ok(CacheMetadata::default())
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(CacheMetadata::default()),
            Err(e) => Err(Error::Io {
                path: path.display().to_string(),
                source: e,
            }),
        }
    }

    /// Persiste los metadatos de forma atomica.
    fn save_metadata(&self) -> Result<()> {
        let path = Self::metadata_path(&self.options.cache_dir);
        let data = serde_json::to_vec_pretty(&self.metadata).map_err(Error::Catalog)?;
        Self::write_atomic(&path, &data)
    }

    /// Escribe `data` en `path` de forma atomica (temp + sync_all + rename).
    fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
        let temp = path.with_extension("tmp");
        {
            let mut f = std::fs::File::create(&temp).map_err(|source| Error::Io {
                path: temp.display().to_string(),
                source,
            })?;
            use std::io::Write;
            f.write_all(data).map_err(|source| Error::Io {
                path: temp.display().to_string(),
                source,
            })?;
            f.sync_all().map_err(|source| Error::Io {
                path: temp.display().to_string(),
                source,
            })?;
        }
        std::fs::rename(&temp, path).map_err(|source| Error::Io {
            path: path.display().to_string(),
            source,
        })?;
        Ok(())
    }

    /// Momento actual en segundos desde la era Unix.
    fn now_secs() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }

    /// Ruta de archivo de la entrada.
    fn entry_path_for(&self, key: &str) -> PathBuf {
        Self::entry_path(&self.options.cache_dir, key)
    }

    /// Devuelve el catalogo en cache para `key` si existe, no esta expirado y
    /// el tamano esta dentro del limite.
    ///
    /// Devuelve `None` si no hay entrada, esta expirada o el archivo es
    /// ilegible/corrupto (se ignora silenciosamente).
    #[must_use]
    pub fn get(&self, key: &str) -> Option<Catalog> {
        let meta = self.metadata.entries.get(key)?;
        let path = self.entry_path_for(key);
        // Caducidad por TTL. `ttl_secs == 0` significa caducidad inmediata.
        if self.options.ttl_secs == 0 {
            return None;
        }
        if self.options.ttl_secs > 0 {
            let now = Self::now_secs();
            if now.saturating_sub(meta.fetched_at) >= self.options.ttl_secs {
                return None;
            }
        }
        let data = std::fs::read(&path).ok()?;
        if data.len() as u64 != meta.size_bytes {
            // Tamano inconsistente: ignorar entrada.
            return None;
        }
        serde_json::from_slice(&data).ok()
    }

    /// Indica si la entrada `key` esta expirada o ausente.
    pub fn is_expired(&self, key: &str) -> bool {
        self.get(key).is_none()
    }

    /// Almacena `catalog` bajo `key` (sobrescribe si ya existe).
    ///
    /// # Errors
    ///
    /// [`Error::Io`] o [`Error::Catalog`] (serializacion) si falla la escritura.
    pub fn store(&mut self, key: &str, catalog: &Catalog) -> Result<()> {
        let data = serde_json::to_vec_pretty(catalog).map_err(Error::Catalog)?;
        let size = data.len() as u64;
        let path = self.entry_path_for(key);
        Self::write_atomic(&path, &data)?;

        let now = Self::now_secs();
        self.metadata.entries.insert(
            key.to_string(),
            CacheEntryMeta {
                fetched_at: now,
                size_bytes: size,
                key: key.to_string(),
            },
        );
        self.save_metadata()?;
        self.enforce_size()?;
        Ok(())
    }

    /// Elimina la entrada `key` si existe.
    pub fn remove(&mut self, key: &str) -> Result<()> {
        self.metadata.entries.remove(key);
        let path = self.entry_path_for(key);
        let _ = std::fs::remove_file(&path); // ignorar si no existe
        self.save_metadata()?;
        Ok(())
    }

    /// Devuelve el tamano total en bytes de las entradas en cache.
    #[must_use]
    pub fn total_size(&self) -> u64 {
        self.metadata.entries.values().map(|e| e.size_bytes).sum()
    }

    /// Devuelve el numero de entradas en cache.
    #[must_use]
    pub fn len(&self) -> usize {
        self.metadata.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.metadata.entries.is_empty()
    }

    /// Elimina las entradas mas antiguas hasta que el tamano total este dentro
    /// de `max_size_bytes`.
    fn enforce_size(&mut self) -> Result<()> {
        let limit = self.options.max_size_bytes;
        if limit == 0 {
            // Sin limite permitido: vaciar toda la cache.
            let keys: Vec<String> = self.metadata.entries.keys().cloned().collect();
            for key in keys {
                let _ = std::fs::remove_file(self.entry_path_for(&key));
            }
            self.metadata.entries.clear();
            return self.save_metadata();
        }
        while self.total_size() > limit && !self.metadata.entries.is_empty() {
            // BTreeMap ordenado por clave; la mas antigua es la de menor
            // fetched_at. Buscarla linealmente (entradas pocas).
            let oldest_key = self
                .metadata
                .entries
                .iter()
                .min_by_key(|(_, v)| v.fetched_at)
                .map(|(k, _)| k.clone());
            match oldest_key {
                Some(key) => {
                    let _ = std::fs::remove_file(self.entry_path_for(&key));
                    self.metadata.entries.remove(&key);
                }
                None => break,
            }
        }
        self.save_metadata()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{Catalog, Package, Version};
    use std::sync::atomic::{AtomicUsize, Ordering};

    static TMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

    fn tmp_dir() -> PathBuf {
        let n = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("lpkg-cache-test-{}-{}", std::process::id(), n))
    }

    fn sample_catalog() -> Catalog {
        let mut c = Catalog::default_catalog();
        c.packages.push(Package {
            id: "demo".into(),
            name: "Demo".into(),
            author: "a".into(),
            license: "MIT".into(),
            categories: vec![],
            tags: vec![],
            capabilities: vec![],
            api_version: "1".into(),
            engine_min: "0.1".into(),
            description: "d".into(),
            screenshots: vec![],
            versions: vec![Version {
                version: "1.0.0".into(),
                release: "2026-01-01".into(),
                download_url: "https://example.com/d.lpak".into(),
                sha256: "0".repeat(64),
                size: 1,
                dependencies: vec![],
                description: None,
            }],
        });
        c
    }

    #[test]
    fn store_and_get_round_trip() {
        let dir = tmp_dir();
        let _ = std::fs::remove_dir_all(&dir);
        let options = CatalogCacheOptions {
            cache_dir: dir.clone(),
            ttl_secs: 3600,
            max_size_bytes: 1024 * 1024,
        };
        let mut cache = CatalogCache::new(options).expect("crear cache");
        assert!(cache.is_empty());
        assert!(cache.get("default").is_none());

        let cat = sample_catalog();
        cache.store("default", &cat).expect("store");
        assert_eq!(cache.len(), 1);
        assert!(!cache.is_expired("default"));

        let got = cache.get("default").expect("get");
        assert_eq!(got.format_version, crate::catalog::CATALOG_FORMAT_VERSION);
        assert_eq!(got.packages.len(), 1);
        assert_eq!(got.packages[0].id, "demo");
    }

    #[test]
    fn ttl_expiration() {
        let dir = tmp_dir();
        let _ = std::fs::remove_dir_all(&dir);
        let options = CatalogCacheOptions {
            cache_dir: dir.clone(),
            ttl_secs: 0, // caducidad inmediata
            max_size_bytes: 1024 * 1024,
        };
        let mut cache = CatalogCache::new(options).expect("crear cache");
        cache.store("default", &sample_catalog()).expect("store");
        assert!(cache.is_expired("default"));
        assert!(cache.get("default").is_none());
    }

    #[test]
    fn size_bound_evicts_oldest() {
        let dir = tmp_dir();
        let _ = std::fs::remove_dir_all(&dir);
        // Limite muy bajo: solo cabe una entrada pequena.
        let options = CatalogCacheOptions {
            cache_dir: dir.clone(),
            ttl_secs: 3600,
            max_size_bytes: 100,
        };
        let mut cache = CatalogCache::new(options).expect("crear cache");

        let big = sample_catalog();
        let big_size = serde_json::to_vec(&big).unwrap().len() as u64;
        assert!(big_size > 100);

        cache.store("a", &big).expect("store a");
        // El tamano supera el limite, asi que se evicta "a" al almacenar.
        assert!(cache.get("a").is_none());
        assert_eq!(cache.len(), 0);
        assert_eq!(cache.total_size(), 0);
    }

    #[test]
    fn remove_entry() {
        let dir = tmp_dir();
        let _ = std::fs::remove_dir_all(&dir);
        let options = CatalogCacheOptions {
            cache_dir: dir.clone(),
            ttl_secs: 3600,
            max_size_bytes: 1024 * 1024,
        };
        let mut cache = CatalogCache::new(options).expect("crear cache");
        cache.store("default", &sample_catalog()).expect("store");
        cache.remove("default").expect("remove");
        assert!(cache.get("default").is_none());
        assert_eq!(cache.len(), 0);
    }

    #[test]
    fn corrupt_metadata_is_tolerated() {
        let dir = tmp_dir();
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("crear dir");
        let meta_path = dir.join("metadata.json");
        std::fs::write(&meta_path, "{ not valid json").expect("escribir basura");
        let options = CatalogCacheOptions {
            cache_dir: dir.clone(),
            ttl_secs: 3600,
            max_size_bytes: 1024 * 1024,
        };
        let cache = CatalogCache::new(options).expect("crear cache con metadata corrupta");
        assert!(cache.is_empty());
    }

    #[test]
    fn atomic_write_leaves_no_temp_files() {
        let dir = tmp_dir();
        let _ = std::fs::remove_dir_all(&dir);
        let options = CatalogCacheOptions {
            cache_dir: dir.clone(),
            ttl_secs: 3600,
            max_size_bytes: 1024 * 1024,
        };
        let mut cache = CatalogCache::new(options).expect("crear cache");
        cache.store("default", &sample_catalog()).expect("store");
        let temps: Vec<_> = std::fs::read_dir(&dir)
            .expect("leer dir")
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.path()
                    .extension()
                    .map(|ext| ext == "tmp")
                    .unwrap_or(false)
            })
            .collect();
        assert!(temps.is_empty(), "no debe quedar archivos temporales");
    }
}
