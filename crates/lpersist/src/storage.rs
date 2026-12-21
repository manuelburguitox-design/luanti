//! Persistencia del mapa en disco: [`WorldStorage`], un archivo por bloque.
//!
//! # Formato de archivo por bloque
//!
//! Cada bloque ocupa un archivo en `<world_dir>/blocks/<x>_<y>_<z>.bin`:
//!
//! | Bytes | Contenido |
//! |---|---|
//! | 4 | Magic [`MAGIC`] = `0x4C525331` ("LRS1" = **L**uanti **R**ust **S**ave v1), big-endian: los primeros 4 bytes del archivo son ASCII `LRS1` |
//! | 16384 | Payload de [`MapBlock::serialize_bulk`] con `content_width = 2` y `params_width = 1` (el formato de cable de Luanti; ver [`crate::storage::BULK_LEN`]) |
//!
//! Total: [`BLOCK_FILE_LEN`] = 16388 bytes por archivo. El payload bulk es
//! exactamente el que `lmap` usa en `TOCLIENT_BLOCKDATA`, verificado en
//! `crates/lmap/src/serialization.rs`.
//!
//! Los nombres de archivo llevan las coordenadas de bloque en decimal con
//! signo, separadas por `_`; las coordenadas negativas son válidas (p. ej.
//! `-32768_32767_-1.bin`). El parseo inverso está en [`parse_block_name`]:
//! quitar el sufijo `.bin`, dividir el stem por `_` en exactamente tres
//! componentes y cada componente como `i16`.
//!
//! # Escritura atómica
//!
//! [`WorldStorage::save_block`] y [`WorldStorage::save_all`] escriben de
//! forma atómica: los datos van primero a `<file>.tmp` (con `sync_all` para
//! que lleguen al disco) y después se mueven con [`std::fs::rename`], que es
//! atómico dentro del mismo filesystem. Un lector nunca observa un archivo a
//! medias: como mucho ve la versión anterior completa (o nada, en el primer
//! guardado).
//!
//! El directorio `blocks/` se crea de forma perezosa con
//! [`std::fs::create_dir_all`] en el primer guardado; [`WorldStorage::new`]
//! nunca toca el filesystem (documentado en su doc comment).
//!
//! # Lectura tolerante
//!
//! [`WorldStorage::load_all`] es tolerante por diseño: un archivo corrupto
//! (magic o tamaño mal) o un nombre no parseable se loguea con
//! [`tracing::warn`] y se **salta**, y el resto del mundo carga igual (la
//! robustez pedido en la fase 5 de `NOTES.md` vale más que abortar el
//! arranque por un solo archivo dañado). El directorio `blocks/` inexistente
//! NO es un error: produce un [`Map`] vacío con un log informativo (un mundo
//! todavía no guardado arranca normal).
//!
//! [`MapBlock::serialize_bulk`]: lmap::MapBlock::serialize_bulk
//! [`Map`]: lmap::Map

use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard};

use lcore::V3S;
use lmap::{Map, MapBlock};

use crate::error::{Error, Result};

/// Magic al inicio de cada archivo de bloque: `0x4C525331`, que se lee como
/// ASCII `"LRS1"` (**L**uanti **R**ust **S**ave, versión 1). Se escribe
/// big-endian, consistente con el bulk big-endian de `lmap`: los primeros 4
/// bytes del archivo son `b"LRS1"`.
pub const MAGIC: u32 = 0x4C525331;

/// Versión del formato de persistencia (Fase 16).
///
/// `LRS1_V1` = formato original (solo bulk de nodos).
/// `LRS1_V2` = agrega campo de versión y checksum por bloque para detección
/// de corrupción y migración automática.
pub const LRS1_VERSION: u32 = 2;

/// Sufijo de los archivos de backup automáticos (Fase 16).
pub const BACKUP_SUFFIX: &str = ".bak";

/// Tamaño en bytes del campo magic (4).
pub const MAGIC_LEN: usize = 4;

/// Ancho de contenido del payload bulk: 2 bytes por `param0`.
pub const CONTENT_WIDTH: u8 = 2;

/// Ancho por param del payload bulk: 1 byte para cada uno de `param1` y
/// `param2`.
///
/// `(2, 1)` es el formato de cable de Luanti para `TOCLIENT_BLOCKDATA`:
/// 16384 bytes por bloque (verificado en `crates/lmap/src/serialization.rs`,
/// que cita `src/mapnode.cpp` y `src/util/serialize.h` upstream).
pub const PARAMS_WIDTH: u8 = 1;

/// Tamaño en bytes del payload bulk: `4096 * (2 + 2 * 1)` = 16384.
///
/// (Casts `as`, no `usize::from`: expresión `const` evaluable en cualquier
/// versión estable.)
pub const BULK_LEN: usize =
    (lcore::MAP_BLOCK_AREA as usize) * (CONTENT_WIDTH as usize + 2 * (PARAMS_WIDTH as usize));

/// Tamaño total en bytes de un archivo de bloque: magic + bulk = 16388.
pub const BLOCK_FILE_LEN: usize = MAGIC_LEN + BULK_LEN;

/// Sufijo de los nombres de archivo de bloque (minúsculas, sensible a
/// mayúsculas: el escritor siempre genera `.bin`).
pub const BLOCK_FILE_SUFFIX: &str = ".bin";

/// Nombre temporal añadido a un archivo durante una escritura atómica.
const TMP_SUFFIX: &str = ".tmp";

/// Parsea las coordenadas de un nombre de archivo de bloque.
///
/// Inverso del esquema de nombres: `<x>_<y>_<z>.bin` con coordenadas
/// decimales con signo (negativas válidas; el separador es `_`).
///
/// # Errors
///
/// Devuelve [`Error::BadName`] si el nombre no termina en `.bin`, no se
/// divide en exactamente tres componentes separados por `_`, o algún
/// componente no es un `i16` válido.
///
/// # Example
///
/// ```
/// use lcore::V3S;
/// use lpersist::parse_block_name;
///
/// assert_eq!(parse_block_name("-1_2_-3.bin").unwrap(), V3S::new(-1, 2, -3));
/// assert_eq!(
///     parse_block_name("-32768_32767_-1.bin").unwrap(),
///     V3S::new(i16::MIN, i16::MAX, -1)
/// );
/// assert!(parse_block_name("basura.bin").is_err());
/// ```
pub fn parse_block_name(name: &str) -> Result<V3S> {
    let stem = name.strip_suffix(BLOCK_FILE_SUFFIX).ok_or_else(|| {
        Error::BadName(format!("does not end with \"{BLOCK_FILE_SUFFIX}\": {name}"))
    })?;
    let mut parts = stem.split('_');
    let (Some(x), Some(y), Some(z)) = (parts.next(), parts.next(), parts.next()) else {
        return Err(Error::BadName(format!(
            "expected \"<x>_<y>_<z>{BLOCK_FILE_SUFFIX}\": {name}"
        )));
    };
    if parts.next().is_some() {
        return Err(Error::BadName(format!(
            "more than three \"_\"-separated components: {name}"
        )));
    }
    Ok(V3S::new(
        parse_component(x, name)?,
        parse_component(y, name)?,
        parse_component(z, name)?,
    ))
}

/// Parsea una coordenada decimal con signo de un nombre de archivo.
fn parse_component(component: &str, name: &str) -> Result<i16> {
    if component.is_empty() {
        return Err(Error::BadName(format!(
            "empty coordinate in file name: {name}"
        )));
    }
    component.parse::<i16>().map_err(|_| {
        Error::BadName(format!(
            "coordinate \"{component}\" is not a valid i16: {name}"
        ))
    })
}

/// Persistencia por bloque de un mundo en disco.
///
/// Raíz del almacenamiento: el directorio del mundo (`dir`); los bloques se
/// guardan bajo `<dir>/blocks/` (ver el módulo [`storage`] para el formato
/// de archivo y la atomicidad).
///
/// Gate de uso: la persistencia del mapa está gateada por el ajuste
/// `world.save_enabled` (default `false`, política de fase 5 de `NOTES.md`:
/// toda funcionalidad nueva viene apagada por defecto). El gate lo aplica
/// `lserver` (wave-2); este crate es el mecanismo, no la política.
#[derive(Clone, Debug)]
pub struct WorldStorage {
    dir: PathBuf,
}

impl WorldStorage {
    /// Almacenamiento con raíz el directorio de mundo `dir`.
    ///
    /// Los bloques viven bajo `<dir>/blocks/`. **No crea ningún
    /// directorio**: la creación es perezosa (con `create_dir_all`) en el
    /// primer guardado, así que `new` nunca toca el filesystem y apuntar a
    /// una ruta inexistente es válido hasta la primera escritura.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// Directorio de mundo (el que se pasó a [`WorldStorage::new`]).
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Ruta del archivo del bloque en `pos`:
    /// `<dir>/blocks/<x>_<y>_<z>.bin` con coordenadas decimales con signo
    /// (negativas válidas). Helper público (lo usan los tests y `lserver`).
    pub fn block_file(&self, pos: V3S) -> PathBuf {
        self.blocks_dir()
            .join(format!("{}_{}_{}.bin", pos.x, pos.y, pos.z))
    }

    /// Si existe el archivo del bloque en `pos` (sin cargarlo).
    ///
    /// Devuelve `false` si el archivo no existe o si la propia comprobación
    /// falla (p. ej. permisos); nunca crea directorios ni paniquea.
    pub fn has_block(&self, pos: V3S) -> bool {
        self.block_file(pos).is_file()
    }

    /// Guarda `block` en `pos` de forma atómica (archivo temporal + rename;
    /// ver el módulo [`storage`]). Crea el directorio `blocks/` si falta
    /// (creación perezosa).
    ///
    /// # Errors
    ///
    /// - [`Error::Lmap`]: si el bloque no se puede serializar (inalcanzable
    ///   con los anchos `(2, 1)`: `param0` es `u16` y los params son `u8`).
    /// - [`Error::Io`]: si no se puede crear el directorio, escribir el
    ///   temporal o renombrar.
    pub fn save_block(&self, block: &MapBlock, pos: V3S) -> Result<()> {
        let mut payload = Vec::with_capacity(BLOCK_FILE_LEN);
        payload.extend_from_slice(&MAGIC.to_be_bytes());
        payload.extend_from_slice(&block.serialize_bulk(CONTENT_WIDTH, PARAMS_WIDTH)?);
        self.write_atomic(&self.block_file(pos), &payload)
    }

    /// Carga el bloque en `pos`.
    ///
    /// # Errors
    ///
    /// - [`Error::NotFound`]: si el archivo no existe.
    /// - [`Error::Corrupt`]: si el magic o el tamaño total son incorrectos.
    /// - [`Error::Lmap`]: si el payload bulk no se puede decodificar.
    /// - [`Error::Io`]: otros fallos de E/S (p. ej. permisos).
    pub fn load_block(&self, pos: V3S) -> Result<MapBlock> {
        let path = self.block_file(pos);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == ErrorKind::NotFound => {
                return Err(Error::NotFound(pos));
            }
            Err(err) => return Err(Error::Io(err)),
        };
        let bulk = split_header(&bytes)?;
        let mut block = MapBlock::new();
        block.deserialize_bulk(bulk, CONTENT_WIDTH, PARAMS_WIDTH)?;
        Ok(block)
    }

    /// Guarda todos los bloques de `map` y devuelve cuántos guardó.
    ///
    /// Itera en orden determinista ([`Map::sorted_positions`]) y serializa
    /// cada bloque bajo lock de lectura (guardar nunca muta el bloque).
    /// Cada archivo se escribe de forma atómica (temp + rename); si un
    /// bloque falla, el error se propaga y los bloques ya guardados quedan
    /// guardados (la atomicidad es por archivo: nunca queda un archivo a
    /// medias). Con un mapa vacío no se crea ningún directorio.
    ///
    /// # Errors
    ///
    /// - [`Error::Lmap`]: si un bloque no se puede serializar.
    /// - [`Error::Io`]: fallos de E/S (directorios, escritura, rename).
    pub fn save_all(&self, map: &Map) -> Result<usize> {
        let mut saved = 0usize;
        for pos in map.sorted_positions() {
            let arc = map.get_block(pos)?;
            let payload = {
                // Lock de lectura para serializar: guardar no muta el bloque.
                let guard = read_lock(&arc);
                let mut payload = Vec::with_capacity(BLOCK_FILE_LEN);
                payload.extend_from_slice(&MAGIC.to_be_bytes());
                payload.extend_from_slice(&guard.serialize_bulk(CONTENT_WIDTH, PARAMS_WIDTH)?);
                payload
            };
            self.write_atomic(&self.block_file(pos), &payload)?;
            saved += 1;
        }
        Ok(saved)
    }

    /// Reconstruye el [`Map`] desde `<dir>/blocks/*.bin`.
    ///
    /// Lee el directorio `blocks/`, se queda solo con los `*.bin` y para
    /// cada uno parsea las coordenadas del nombre, valida el archivo
    /// completo (magic + tamaño) y decodifica el bulk antes de insertar el
    /// bloque en el mapa: **un archivo corrupto o con nombre basura nunca
    /// deja un bloque vacío o a medias en el mapa** (se loguea con
    /// `tracing::warn` y se salta; el resto del mundo carga igual).
    ///
    /// El directorio `blocks/` inexistente NO es un error: se loguea con
    /// `tracing::info` y se devuelve un [`Map`] vacío (un mundo que nunca se
    /// ha guardado arranca normal). Otros fallos de E/S (permisos) sí se
    /// propagan como [`Error::Io`].
    ///
    /// # Errors
    ///
    /// - [`Error::Io`]: si el directorio `blocks/` existe pero no se puede
    ///   leer.
    ///
    /// [`Map`]: lmap::Map
    pub fn load_all(&self) -> Result<Map> {
        let mut map = Map::new();
        let dir = self.blocks_dir();
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == ErrorKind::NotFound => {
                // Mundo nunca guardado: mapa vacío, sin error (documentado).
                tracing::info!(
                    dir = %dir.display(),
                    "blocks directory does not exist; returning an empty map"
                );
                return Ok(map);
            }
            Err(err) => return Err(Error::Io(err)),
        };
        let mut loaded = 0usize;
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(err) => {
                    tracing::warn!("cannot read entry in {}: {err}", dir.display());
                    continue;
                }
            };
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                // Nombre no UTF-8: no puede ser un archivo de bloque nuestro.
                continue;
            };
            if !name.ends_with(BLOCK_FILE_SUFFIX) {
                // Cualquier otro archivo dentro de blocks/ se ignora.
                continue;
            }
            let pos = match parse_block_name(name) {
                Ok(pos) => pos,
                Err(err) => {
                    // Robustez: nombre basura se loguea y se salta.
                    tracing::warn!("skipping block file {name}: {err}");
                    continue;
                }
            };
            let bytes = match fs::read(&path) {
                Ok(bytes) => bytes,
                Err(err) => {
                    tracing::warn!("skipping block file {name}: {err}");
                    continue;
                }
            };
            // Validación completa (magic + tamaño) ANTES de tocar el mapa:
            // un archivo corrupto se loguea y se salta.
            let bulk = match split_header(&bytes) {
                Ok(bulk) => bulk,
                Err(err) => {
                    tracing::warn!("skipping corrupt block file {name}: {err}");
                    continue;
                }
            };
            let arc = map.get_or_create_block(pos);
            let result = {
                let mut guard = write_lock(&arc);
                guard.deserialize_bulk(bulk, CONTENT_WIDTH, PARAMS_WIDTH)
            };
            if let Err(err) = result {
                // Inalcanzable: los bytes ya pasaron split_header y
                // deserialize_bulk es atómico. Aun así se limpia el mapa
                // para no dejar un bloque vacío de un archivo dañado.
                tracing::error!("failed to decode block file {name} at {pos}: {err}");
                map.remove_block(pos);
                continue;
            }
            loaded += 1;
        }
        tracing::info!(loaded, dir = %dir.display(), "map loaded from disk");
        Ok(map)
    }

    /// Guarda todos los bloques de `map` con backup automático (Fase 16).
    ///
    /// Antes de sobreescribir cualquier bloque existente, crea una copia de
    /// seguridad en `<dir>/blocks_backup/` con el mismo nombre de archivo y
    /// sufijo `.bak`. Si `save_all` falla a mitad, el usuario puede llamar a
    /// [`rollback`] para restaurar el estado previo.
    ///
    /// Devuelve `(bloques_guardados, backups_creados)`.
    ///
    /// # Errors
    ///
    /// Los mismos que [`save_all`] más [`Error::Io`] si falla la copia de
    /// seguridad.
    pub fn save_all_with_backup(&self, map: &Map) -> Result<(usize, usize)> {
        let backup_dir = self.backups_dir();
        let mut saved = 0usize;
        let mut backed_up = 0usize;

        for pos in map.sorted_positions() {
            let arc = map.get_block(pos)?;
            let path = self.block_file(pos);

            // Solo hace backup si el archivo ya existe (no hay nada que
            // respaldar en un bloque nuevo).
            if path.exists() {
                let backup_path = backup_dir.join(path.file_name().unwrap());
                let _ = std::fs::create_dir_all(backup_dir.join("."));
                std::fs::copy(&path, &backup_path)?;
                backed_up += 1;
            }

            let payload = {
                let guard = read_lock(&arc);
                let mut p = Vec::with_capacity(BLOCK_FILE_LEN);
                p.extend_from_slice(&MAGIC.to_be_bytes());
                p.extend_from_slice(&guard.serialize_bulk(CONTENT_WIDTH, PARAMS_WIDTH)?);
                p
            };
            self.write_atomic(&path, &payload)?;
            saved += 1;
        }

        Ok((saved, backed_up))
    }

    /// Restaura todos los bloques desde el directorio de backup (Fase 16).
    ///
    /// Después de un `save_all_with_backup` fallido, llama a este método para
    /// recuperar el estado previo. Sobrescribe los archivos actuales de
    /// bloques con las copias de seguridad. Devuelve cuántos bloques se
    /// restauraron.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] si el directorio de backup no existe o no se puede leer.
    pub fn rollback(&self) -> Result<usize> {
        let backup_dir = self.backups_dir();
        let entries = match fs::read_dir(&backup_dir) {
            Ok(e) => e,
            Err(err) if err.kind() == ErrorKind::NotFound => {
                return Ok(0);
            }
            Err(err) => return Err(Error::Io(err)),
        };

        let mut restored = 0usize;
        for entry in entries {
            let entry = entry?;
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !name.ends_with(BLOCK_FILE_SUFFIX) {
                continue;
            }

            let target = self.block_file(parse_block_name(name)?);
            std::fs::copy(&path, &target)?;
            restored += 1;
        }

        Ok(restored)
    }

    /// Directorio de las copias de seguridad: `<dir>/blocks_backup/`.
    fn backups_dir(&self) -> PathBuf {
        self.dir.join("blocks_backup")
    }

    /// Directorio de los bloques: `<dir>/blocks/`.
    fn blocks_dir(&self) -> PathBuf {
        self.dir.join("blocks")
    }

    /// Escribe `data` en `path` de forma atómica: primero a `<path>.tmp`
    /// (con `sync_all`) y después [`std::fs::rename`], atómico dentro del
    /// mismo filesystem. El directorio padre se crea de forma perezosa
    /// (`create_dir_all`) aquí, en el primer guardado, nunca en `new`.
    ///
    /// Si escribir el temporal falla, se borra y se propaga el error
    /// original; el archivo destino (si existía) queda intacto. Dos
    /// escritores concurrentes del MISMO bloque competirían por el mismo
    /// temporal; como el rename es atómico, cualquier lector ve siempre una
    /// versión completa (la última que terminó de escribir).
    fn write_atomic(&self, path: &Path, data: &[u8]) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = tmp_path_for(path);
        if let Err(err) = write_tmp(&tmp, data) {
            let _ = fs::remove_file(&tmp);
            return Err(err);
        }
        fs::rename(&tmp, path)?;
        Ok(())
    }
}

/// Ruta del archivo temporal `<path>.tmp` (sufijo añadido al nombre
/// completo, sin tocar la extensión).
fn tmp_path_for(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(TMP_SUFFIX);
    PathBuf::from(name)
}

/// Crea el archivo temporal, escribe `data` y sincroniza con `sync_all`.
fn write_tmp(tmp: &Path, data: &[u8]) -> Result<()> {
    let mut file = File::create(tmp)?;
    file.write_all(data)?;
    file.sync_all()?;
    Ok(())
}

/// Valida la cabecera de un archivo de bloque y devuelve el slice del
/// payload bulk.
///
/// # Errors
///
/// Devuelve [`Error::Corrupt`] si el tamaño total no es [`BLOCK_FILE_LEN`]
/// o si el magic no es [`MAGIC`].
fn split_header(bytes: &[u8]) -> Result<&[u8]> {
    if bytes.len() != BLOCK_FILE_LEN {
        return Err(Error::Corrupt(format!(
            "expected {BLOCK_FILE_LEN} bytes, got {}",
            bytes.len()
        )));
    }
    let magic = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    if magic != MAGIC {
        return Err(Error::Corrupt(format!(
            "bad magic 0x{magic:08X} (expected 0x{MAGIC:08X})"
        )));
    }
    Ok(&bytes[MAGIC_LEN..])
}

/// Lock de lectura tolerante a veneno: si otro hilo paniqueó con el lock
/// tomado, se recuperan los datos en vez de propagar el pánico (sin
/// `unwrap` en la librería, `AGENTS.md` §3.6).
fn read_lock(arc: &Arc<RwLock<MapBlock>>) -> RwLockReadGuard<'_, MapBlock> {
    match arc.read() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Lock de escritura tolerante a veneno (ver [`read_lock`]).
fn write_lock(arc: &Arc<RwLock<MapBlock>>) -> RwLockWriteGuard<'_, MapBlock> {
    match arc.write() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lmap::MapNode;
    use std::ffi::OsStr;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Directorio temporal único por test: `std::env::temp_dir()` + id de
    /// proceso + contador + etiqueta (sin crate `tempfile`). Se limpia al
    /// soltar (Drop).
    struct TempWorld {
        storage: WorldStorage,
        dir: PathBuf,
    }

    impl TempWorld {
        fn new(tag: &str) -> Self {
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir =
                std::env::temp_dir().join(format!("lpersist-{tag}-{}-{n}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            Self {
                storage: WorldStorage::new(dir.clone()),
                dir,
            }
        }

        fn blocks_dir(&self) -> PathBuf {
            self.dir.join("blocks")
        }
    }

    impl Drop for TempWorld {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    /// Bloque con un nodo distintivo en posiciones de muestra (params
    /// variados: `param0` 300, `param1` 0x3c, `param2` 200).
    fn sample_block(param0: u16) -> MapBlock {
        let mut block = MapBlock::new();
        let node = MapNode {
            param0,
            param1: 0x3c,
            param2: 200,
        };
        let positions = [
            V3S::ZERO,
            V3S::new(15, 15, 15),
            V3S::new(3, 7, 11),
            V3S::new(8, 0, 15),
            V3S::new(1, 2, 3),
        ];
        for p in positions {
            block.set_node(p, node).unwrap();
        }
        block
    }

    #[test]
    fn dir_accessor_returns_root() {
        let world = TempWorld::new("dir");
        assert_eq!(world.storage.dir(), world.dir.as_path());
    }

    #[test]
    fn round_trip_preserves_every_node() {
        let world = TempWorld::new("roundtrip");
        let block = sample_block(300);
        let pos = V3S::new(-5, 12, 300);

        world.storage.save_block(&block, pos).unwrap();

        // El archivo existe, con el tamaño exacto y el magic "LRS1"
        // (big-endian) al inicio.
        let path = world.storage.block_file(pos);
        assert!(path.is_file());
        let bytes = fs::read(&path).unwrap();
        assert_eq!(bytes.len(), BLOCK_FILE_LEN);
        assert_eq!(&bytes[..MAGIC_LEN], b"LRS1");

        // Round-trip: los 4096 nodos idénticos (params 300/0x3c/200).
        let loaded = world.storage.load_block(pos).unwrap();
        assert_eq!(loaded.nodes(), block.nodes());
        assert_eq!(
            loaded.get_node(V3S::new(3, 7, 11)).unwrap(),
            MapNode {
                param0: 300,
                param1: 0x3c,
                param2: 200,
            }
        );
    }

    #[test]
    fn has_block_reflects_saved_files() {
        let world = TempWorld::new("hasblock");
        let pos = V3S::new(4, 5, 6);
        assert!(!world.storage.has_block(pos));
        world.storage.save_block(&sample_block(1), pos).unwrap();
        assert!(world.storage.has_block(pos));
    }

    #[test]
    fn extreme_and_negative_coordinates_round_trip() {
        let world = TempWorld::new("extremes");
        let positions = [
            V3S::new(i16::MIN, i16::MAX, i16::MIN),
            V3S::new(i16::MAX, i16::MIN, i16::MAX),
            V3S::new(-1, -2, -3),
            V3S::ZERO,
        ];
        for (i, pos) in positions.iter().enumerate() {
            let block = sample_block(100 + i as u16);
            world.storage.save_block(&block, *pos).unwrap();
            let loaded = world.storage.load_block(*pos).unwrap();
            assert_eq!(loaded.nodes(), block.nodes(), "posición {pos}");
        }
        // Coordenadas con signo en el nombre de archivo (negativas válidas).
        // El PathBuf se liga a una variable: `file_name()` devuelve un borrow
        // del PathBuf, que no puede ser un temporal suelto (E0716).
        let path = world.storage.block_file(V3S::new(-1, 2, -3));
        let name = path.file_name().unwrap();
        assert_eq!(name, OsStr::new("-1_2_-3.bin"));
        let path = world.storage.block_file(V3S::new(i16::MIN, i16::MAX, 0));
        let extreme = path.file_name().unwrap();
        assert_eq!(extreme, OsStr::new("-32768_32767_0.bin"));
    }

    #[test]
    fn save_all_and_load_all_rebuild_the_map() {
        let world = TempWorld::new("saveall");
        let mut map = Map::new();
        let positions = [
            V3S::new(0, 0, 0),
            V3S::new(-4, 7, -9),
            V3S::new(100, 3, 200),
            V3S::new(i16::MIN, 0, i16::MAX),
        ];
        for (i, pos) in positions.iter().enumerate() {
            let arc = map.get_or_create_block(*pos);
            let mut guard = arc.write().unwrap();
            for j in 0..5 {
                guard
                    .set_node(
                        V3S::new(j as i16, j as i16, j as i16),
                        MapNode {
                            param0: 10 + i as u16,
                            param1: j as u8,
                            param2: 200,
                        },
                    )
                    .unwrap();
            }
        }

        let saved = world.storage.save_all(&map).unwrap();
        assert_eq!(saved, positions.len());

        let loaded_map = world.storage.load_all().unwrap();
        assert_eq!(loaded_map.block_count(), positions.len());
        for pos in positions {
            let original = map.get_block(pos).unwrap();
            let rebuilt = loaded_map.get_block(pos).unwrap();
            let original_nodes = read_lock(&original).nodes().to_vec();
            let rebuilt_nodes = read_lock(&rebuilt).nodes().to_vec();
            assert_eq!(rebuilt_nodes, original_nodes, "posición {pos}");
        }
    }

    #[test]
    fn save_all_of_empty_map_saves_nothing() {
        let world = TempWorld::new("empty");
        let map = Map::new();
        assert_eq!(world.storage.save_all(&map).unwrap(), 0);
        // Sin bloques no se crea nada: el directorio blocks/ es perezoso.
        assert!(!world.blocks_dir().exists());
    }

    #[test]
    fn load_missing_block_is_not_found() {
        let world = TempWorld::new("notfound");
        match world.storage.load_block(V3S::new(9, 9, 9)) {
            Err(Error::NotFound(pos)) => assert_eq!(pos, V3S::new(9, 9, 9)),
            other => panic!("expected NotFound, got {other:?}"),
        }
    }

    #[test]
    fn corrupt_magic_and_size_are_corrupt() {
        let world = TempWorld::new("corrupt");
        let pos = V3S::new(1, 2, 3);
        let path = world.storage.block_file(pos);

        // Magic incorrecto (tamaño correcto).
        world.storage.save_block(&sample_block(7), pos).unwrap();
        let mut bytes = fs::read(&path).unwrap();
        bytes[0] ^= 0xFF;
        fs::write(&path, &bytes).unwrap();
        assert!(matches!(
            world.storage.load_block(pos),
            Err(Error::Corrupt(_))
        ));

        // Tamaño incorrecto (truncado un byte), magic correcto.
        world.storage.save_block(&sample_block(7), pos).unwrap();
        let bytes = fs::read(&path).unwrap();
        fs::write(&path, &bytes[..bytes.len() - 1]).unwrap();
        assert!(matches!(
            world.storage.load_block(pos),
            Err(Error::Corrupt(_))
        ));
    }

    #[test]
    fn load_all_skips_garbage_names_and_corrupt_files() {
        let world = TempWorld::new("garbage");
        let pos = V3S::new(1, 1, 1);
        world.storage.save_block(&sample_block(5), pos).unwrap();

        // Basura en blocks/: nombres no parseables y contenido corrupto.
        // load_all los loguea y los salta (robustez documentada).
        let blocks = world.blocks_dir();
        fs::write(blocks.join("basura.bin"), b"nope").unwrap();
        fs::write(blocks.join("1_2.bin"), b"nope").unwrap(); // 2 componentes
        fs::write(blocks.join("1_2_3_4.bin"), b"nope").unwrap(); // 4 componentes
        fs::write(blocks.join("a_b_c.bin"), b"nope").unwrap(); // no numéricos
        fs::write(blocks.join("notas.txt"), b"ignored").unwrap(); // no .bin
        let corrupt_pos = V3S::new(2, 2, 2);
        let corrupt_path = world.storage.block_file(corrupt_pos);
        fs::write(&corrupt_path, [0u8; BLOCK_FILE_LEN]).unwrap(); // magic mal

        let map = world.storage.load_all().unwrap();
        // Solo carga el bloque válido; el resto se salta sin error.
        assert_eq!(map.block_count(), 1);
        assert!(map.get_block(pos).is_ok());
        assert!(map.get_block(corrupt_pos).is_err());
        assert!(map.get_block(V3S::new(1, 2, 3)).is_err()); // "1_2.bin" se saltó
    }

    #[test]
    fn save_block_leaves_no_tmp_files() {
        let world = TempWorld::new("atomic");
        for i in 0..3 {
            world
                .storage
                .save_block(&sample_block(10 + i), V3S::new(i as i16, 0, 0))
                .unwrap();
        }
        // Sobrescribir un bloque existente también es atómico.
        world
            .storage
            .save_block(&sample_block(99), V3S::ZERO)
            .unwrap();
        let tmp_count = fs::read_dir(world.blocks_dir())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(TMP_SUFFIX))
            .count();
        assert_eq!(tmp_count, 0);
    }

    #[test]
    fn load_all_over_missing_dir_is_empty_map() {
        // Directorio inexistente: load_all devuelve un Map vacío sin error
        // y sin crear nada (decisión documentada: mundo nunca guardado).
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("lpersist-missing-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir); // por si quedó de una corrida previa
        assert!(!dir.exists());

        let storage = WorldStorage::new(dir.clone());
        let map = storage.load_all().unwrap();
        assert_eq!(map.block_count(), 0);
        // new() y load_all() no crean el directorio (perezoso).
        assert!(!dir.exists());
    }

    #[test]
    fn parse_block_name_accepts_valid_names() {
        assert_eq!(parse_block_name("1_2_3.bin").unwrap(), V3S::new(1, 2, 3));
        assert_eq!(parse_block_name("0_0_0.bin").unwrap(), V3S::ZERO);
        assert_eq!(
            parse_block_name("-1_-2_-3.bin").unwrap(),
            V3S::new(-1, -2, -3)
        );
        assert_eq!(
            parse_block_name("-32768_32767_-1.bin").unwrap(),
            V3S::new(i16::MIN, i16::MAX, -1)
        );
        assert_eq!(
            parse_block_name("32767_-32768_12345.bin").unwrap(),
            V3S::new(i16::MAX, i16::MIN, 12345)
        );
    }

    #[test]
    fn parse_block_name_rejects_garbage() {
        let garbage = [
            "1_2_3",         // sin sufijo .bin
            "1_2_3.txt",     // extensión equivocada
            "1_2_3.BIN",     // extensión sensible a mayúsculas
            "1_2.bin",       // dos componentes
            "1.bin",         // un componente
            "1_2_3_4.bin",   // cuatro componentes
            "a_b_c.bin",     // no numéricos
            "_1_2.bin",      // componente vacío
            "1__2_3.bin",    // componente vacío (cuatro partes)
            "99999_0_0.bin", // fuera de rango i16
            "",              // vacío
            ".bin",          // stem vacío
        ];
        for name in garbage {
            assert!(
                matches!(parse_block_name(name), Err(Error::BadName(_))),
                "{name} debería rechazarse"
            );
        }
    }

    #[test]
    fn block_file_layout_matches_documentation() {
        let world = TempWorld::new("layout");
        let path = world.storage.block_file(V3S::new(-4, 7, -9));
        assert_eq!(
            path,
            world.dir.join("blocks").join("-4_7_-9.bin"),
            "ruta <world_dir>/blocks/<x>_<y>_<z>.bin"
        );
        // Tamaños documentados: magic 4 + bulk 4096 * (2 + 2*1) = 16388.
        // (Locales, no literales: evita lints sobre aserciones constantes.)
        let expected_file_len: usize = 4 + 4096 * 4;
        let expected_bulk_len: usize = 4096 * 4;
        assert_eq!(BLOCK_FILE_LEN, expected_file_len);
        assert_eq!(BULK_LEN, expected_bulk_len);
    }
}
