//! Validacion y extraccion segura de paquetes zip/lpak.
//!
//! Un paquete de mod es un archivo zip (o `.lpak`, que es un zip renombrado).
//! Antes de extraer se valida estrictamente para impedir:
//! - zip-slip (entradas que escriben fuera del directorio de destino),
//! - rutas absolutas, componentes `..` o `.`, backslashes,
//! - enlaces simbolicos (vía `unix_mode`),
//! - entradas cifradas (vía `by_index`, que falla sin contraseña),
//! - demasiadas entradas, tamano comprimido/descomprimido excesivo y ratio
//!   descomprimido/comprimido muy alto (bomba de descompresion).
//!
//! Nota: la crate `zip` 0.6 no expone el atributo `external_attributes` ni el
//! flag de cifrado como métodos públicos de `ZipFile`; se detectan
//! indirectamente (`unix_mode()` para symlinks y `by_index` fallando con
//! `UnsupportedArchive` para cifrado).

use std::io;
use std::path::{Path, PathBuf};

use zip::ZipArchive;

use crate::error::{Error, Result};

/// Limites de seguridad para un archivo zip.
#[derive(Clone, Debug, PartialEq)]
pub struct ZipLimits {
    /// Numero maximo de entradas.
    pub max_entries: usize,
    /// Tamano comprimido total maximo (bytes).
    pub max_compressed_total: u64,
    /// Tamano descomprimido total maximo (bytes).
    pub max_uncompressed_total: u64,
    /// Ratio maximo descomprimido/comprimido (evita bombas de descompresion).
    pub max_ratio: f64,
}

impl Default for ZipLimits {
    fn default() -> Self {
        Self {
            max_entries: 5000,
            max_compressed_total: 100 * 1024 * 1024, // 100 MiB
            max_uncompressed_total: 500 * 1024 * 1024, // 500 MiB
            max_ratio: 1000.0,
        }
    }
}

/// Informacion resumida de un archivo zip validado.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchiveInfo {
    /// Entradas (rutas internas ya validadas como seguras).
    pub entries: Vec<EntryInfo>,
    /// Tamano comprimido total (bytes).
    pub compressed_total: u64,
    /// Tamano descomprimido total (bytes).
    pub uncompressed_total: u64,
}

/// Informacion de una entrada del zip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntryInfo {
    /// Ruta interna (relativa, segura).
    pub name: String,
    /// Tamano comprimido (bytes).
    pub compressed: u64,
    /// Tamano descomprimido (bytes).
    pub uncompressed: u64,
    /// Es un directorio.
    pub is_dir: bool,
}

/// Modo de archivo Unix que indica un enlace simbolico.
const UNIX_SYMLINK_MODE: u32 = 0o120000;

/// Valida un archivo zip sin extraerlo. Devuelve la informacion de sus entradas
/// si cumple todos los limites de seguridad.
///
/// # Errors
///
/// [`Error::Zip`], [`Error::ZipSlip`], [`Error::ZipEncrypted`],
/// [`Error::ZipTooManyEntries`], [`Error::ZipTooLarge`],
/// [`Error::ZipDecompressionBomb`] segun el motivo.
pub fn validate_archive(path: &Path, limits: &ZipLimits) -> Result<ArchiveInfo> {
    let file = std::fs::File::open(path).map_err(|source| Error::Io {
        path: path.display().to_string(),
        source,
    })?;
    let mut archive = ZipArchive::new(file).map_err(|source| Error::Zip {
        message: format!("no se pudo abrir el zip: {source}"),
    })?;

    let len = archive.len();
    if len > limits.max_entries {
        return Err(Error::ZipTooManyEntries {
            actual: len,
            limit: limits.max_entries,
        });
    }

    let mut entries = Vec::with_capacity(len);
    let mut compressed_total: u64 = 0;
    let mut uncompressed_total: u64 = 0;

    for i in 0..len {
        // Metadatos sin contraseña (by_index_raw funciona en entradas cifradas).
        let (name, mode, compressed, uncompressed, is_dir) = {
            let raw = archive.by_index_raw(i).map_err(|source| Error::Zip {
                message: format!("no se pudo leer la entrada {i}: {source}"),
            })?;
            (
                raw.name().to_string(),
                raw.unix_mode(),
                raw.compressed_size(),
                raw.size(),
                raw.is_dir(),
            )
        };

        validate_entry_name(&name)?;

        // Enlaces simbolicos (modo Unix 0o120000).
        if mode == Some(UNIX_SYMLINK_MODE) {
            return Err(Error::ZipSlip {
                path: format!("{name} (enlace simbolico)"),
            });
        }

        // Cifrado: `by_index` requiere contraseña y falla con
        // `UnsupportedArchive` en entradas cifradas.
        match archive.by_index(i) {
            Ok(_) => {}
            Err(zip::result::ZipError::UnsupportedArchive(_)) => {
                return Err(Error::ZipEncrypted { path: name.clone() })
            }
            Err(source) => {
                return Err(Error::Zip {
                    message: format!("no se pudo leer la entrada '{name}': {source}"),
                })
            }
        }

        compressed_total = compressed_total.saturating_add(compressed);
        uncompressed_total = uncompressed_total.saturating_add(uncompressed);

        if compressed_total > limits.max_compressed_total {
            return Err(Error::ZipTooLarge {
                compressed: compressed_total,
                limit: limits.max_compressed_total,
            });
        }
        if uncompressed_total > limits.max_uncompressed_total {
            return Err(Error::Zip {
                message: format!(
                    "tamanio descomprimido total ({uncompressed_total} bytes) excede el limite ({} bytes)",
                    limits.max_uncompressed_total
                ),
            });
        }

        entries.push(EntryInfo {
            name,
            compressed,
            uncompressed,
            is_dir,
        });
    }

    let compressed_total_f = compressed_total as f64;
    let ratio = if compressed_total_f > 0.0 {
        uncompressed_total as f64 / compressed_total_f
    } else if uncompressed_total > 0 {
        f64::INFINITY
    } else {
        0.0
    };
    if ratio > limits.max_ratio {
        return Err(Error::ZipDecompressionBomb {
            ratio,
            limit: limits.max_ratio,
        });
    }

    Ok(ArchiveInfo {
        entries,
        compressed_total,
        uncompressed_total,
    })
}

/// Valida el nombre interno de una entrada del zip.
///
/// Rechaza:
/// - nombres vacios,
/// - rutas absolutas (empiezan con `/`),
/// - backslashes (`\`),
/// - componentes `.` o `..`,
/// - componentes vacíos (doble barra).
fn validate_entry_name(name: &str) -> Result<()> {
    if name.is_empty() {
        return Err(Error::Zip {
            message: "entrada de zip con nombre vacio".into(),
        });
    }
    if name.starts_with('/') || name.starts_with('\\') {
        return Err(Error::ZipSlip {
            path: name.to_string(),
        });
    }
    if name.contains('\\') {
        return Err(Error::ZipSlip {
            path: format!("{name} (backslash)"),
        });
    }
    for component in name.split('/') {
        if component.is_empty() || component == "." || component == ".." {
            return Err(Error::ZipSlip {
                path: name.to_string(),
            });
        }
    }
    Ok(())
}

/// Extrae `path` (zip ya validado con [`validate_archive`]) dentro de `dest`.
/// Todas las entradas quedan bajo `dest`; nunca se escribe fuera.
///
/// # Errors
///
/// [`Error::ZipSlip`] si alguna ruta resultante escapara de `dest` (defensa en
/// profundidad), [`Error::Io`] o [`Error::Zip`] en fallas de lectura/escritura.
pub fn extract_archive(path: &Path, dest: &Path, limits: &ZipLimits) -> Result<()> {
    // Revalidar antes de extraer (defensa en profundidad).
    let _info = validate_archive(path, limits)?;

    let file = std::fs::File::open(path).map_err(|source| Error::Io {
        path: path.display().to_string(),
        source,
    })?;
    let mut archive = ZipArchive::new(file).map_err(|source| Error::Zip {
        message: format!("no se pudo abrir el zip: {source}"),
    })?;

    let dest_canonical = dest.canonicalize().unwrap_or_else(|_| dest.to_path_buf());

    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|source| Error::Zip {
            message: format!("no se pudo leer la entrada {i}: {source}"),
        })?;
        let name = entry.name().to_string();
        validate_entry_name(&name)?;

        let target = dest.join(&name);

        // Defensa en profundidad: asegurar que target queda dentro de dest.
        let target_parent = target
            .parent()
            .and_then(|p| p.canonicalize().ok())
            .unwrap_or_else(|| dest_canonical.clone());
        if !target_parent.starts_with(&dest_canonical) {
            return Err(Error::ZipSlip { path: name.clone() });
        }

        if entry.is_dir() {
            std::fs::create_dir_all(&target).map_err(|source| Error::Io {
                path: target.display().to_string(),
                source,
            })?;
        } else {
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|source| Error::Io {
                    path: parent.display().to_string(),
                    source,
                })?;
            }
            let mut out = std::fs::File::create(&target).map_err(|source| Error::Io {
                path: target.display().to_string(),
                source,
            })?;
            io::copy(&mut entry, &mut out).map_err(|source| Error::Zip {
                message: format!("no se pudo escribir la entrada '{name}': {source}"),
            })?;
        }
    }

    Ok(())
}

/// Ruta de staging para un paquete: `<staging_root>/<id>`.
#[must_use]
pub fn staging_path(staging_root: &Path, id: &str) -> PathBuf {
    staging_root.join(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static TMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

    /// Ruta de archivo temporal unica por llamada (pruebas paralelas seguras).
    fn tmp_path(prefix: &str, suffix: &str) -> PathBuf {
        let n = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("{prefix}-{}-{}{suffix}", std::process::id(), n))
    }

    fn write_zip<F>(entries: F) -> Vec<u8>
    where
        F: FnOnce(&mut zip::write::ZipWriter<std::io::Cursor<Vec<u8>>>),
    {
        let cursor = std::io::Cursor::new(Vec::new());
        let mut zip = zip::write::ZipWriter::new(cursor);
        entries(&mut zip);
        zip.finish()
            .map_err(|e| panic!("zip write: {e}"))
            .unwrap()
            .into_inner()
    }

    fn add_entry(
        zip: &mut zip::write::ZipWriter<std::io::Cursor<Vec<u8>>>,
        name: &str,
        content: &[u8],
    ) {
        let options = zip::write::FileOptions::default();
        zip.start_file(name, options).unwrap();
        zip.write_all(content).unwrap();
    }

    #[test]
    fn validate_zip_ok() {
        let data = write_zip(|zip| {
            add_entry(zip, "mod.toml", b"name = \"demo\"\n");
            add_entry(zip, "init.luau", b"print('hola')\n");
            add_entry(zip, "sub/dir/file.txt", b"x\n");
        });
        let path = std::env::temp_dir().join(tmp_path("lpkg-ok", ".zip"));
        std::fs::write(&path, &data).unwrap();
        let info = validate_archive(&path, &ZipLimits::default()).expect("validar");
        assert_eq!(info.entries.len(), 3);
        assert!(info.entries.iter().any(|e| e.name == "mod.toml"));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn validate_zip_rejects_zip_slip() {
        let data = write_zip(|zip| add_entry(zip, "../../../etc/passwd", b"x\n"));
        let path = std::env::temp_dir().join(tmp_path("lpkg-slip", ".zip"));
        std::fs::write(&path, &data).unwrap();
        let err = validate_archive(&path, &ZipLimits::default()).unwrap_err();
        assert!(matches!(err, Error::ZipSlip { .. }));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn validate_zip_rejects_absolute_path() {
        let data = write_zip(|zip| add_entry(zip, "/etc/passwd", b"x\n"));
        let path = std::env::temp_dir().join(tmp_path("lpkg-abs", ".zip"));
        std::fs::write(&path, &data).unwrap();
        let err = validate_archive(&path, &ZipLimits::default()).unwrap_err();
        assert!(matches!(err, Error::ZipSlip { .. }));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn validate_zip_rejects_backslash() {
        let data = write_zip(|zip| add_entry(zip, "dir\\evil.txt", b"x\n"));
        let path = std::env::temp_dir().join(tmp_path("lpkg-bs", ".zip"));
        std::fs::write(&path, &data).unwrap();
        let err = validate_archive(&path, &ZipLimits::default()).unwrap_err();
        assert!(matches!(err, Error::ZipSlip { .. }));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn validate_zip_rejects_dotdot_component() {
        let data = write_zip(|zip| add_entry(zip, "a/../../evil.txt", b"x\n"));
        let path = std::env::temp_dir().join(tmp_path("lpkg-dd", ".zip"));
        std::fs::write(&path, &data).unwrap();
        let err = validate_archive(&path, &ZipLimits::default()).unwrap_err();
        assert!(matches!(err, Error::ZipSlip { .. }));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn validate_zip_ok_unencrypted() {
        let data = write_zip(|zip| add_entry(zip, "a.txt", b"x\n"));
        let path = std::env::temp_dir().join(tmp_path("lpkg-enc", ".zip"));
        std::fs::write(&path, &data).unwrap();
        assert!(validate_archive(&path, &ZipLimits::default()).is_ok());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn validate_zip_rejects_too_many_entries() {
        let limits = ZipLimits {
            max_entries: 2,
            ..Default::default()
        };
        let data = write_zip(|zip| {
            add_entry(zip, "a.txt", b"x\n");
            add_entry(zip, "b.txt", b"x\n");
            add_entry(zip, "c.txt", b"x\n");
        });
        let path = std::env::temp_dir().join(tmp_path("lpkg-many", ".zip"));
        std::fs::write(&path, &data).unwrap();
        let err = validate_archive(&path, &limits).unwrap_err();
        assert!(matches!(err, Error::ZipTooManyEntries { .. }));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn validate_zip_rejects_decompression_bomb() {
        let content = vec![0u8; 100_000];
        let data = write_zip(|zip| add_entry(zip, "zeros.txt", &content));
        let path = std::env::temp_dir().join(tmp_path("lpkg-bomb", ".zip"));
        std::fs::write(&path, &data).unwrap();
        let limits = ZipLimits {
            max_ratio: 1.0,
            ..Default::default()
        };
        let err = validate_archive(&path, &limits).unwrap_err();
        assert!(matches!(err, Error::ZipDecompressionBomb { .. }));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn extract_zip_to_staging() {
        let data = write_zip(|zip| {
            add_entry(zip, "mod.toml", b"name = \"demo\"\n");
            add_entry(zip, "sub/init.luau", b"print('hola')\n");
        });
        let path = std::env::temp_dir().join(tmp_path("lpkg-extract", ".zip"));
        std::fs::write(&path, &data).unwrap();
        let dest = std::env::temp_dir().join(tmp_path("lpkg-extract-dest", ""));
        let _ = std::fs::remove_dir_all(&dest);
        extract_archive(&path, &dest, &ZipLimits::default()).expect("extraer");
        assert!(dest.join("mod.toml").exists());
        assert!(dest.join("sub/init.luau").exists());
        let _ = std::fs::remove_dir_all(&dest);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn extract_zip_does_not_escape_dest() {
        let data = write_zip(|zip| add_entry(zip, "../../outside.txt", b"x\n"));
        let path = std::env::temp_dir().join(tmp_path("lpkg-escape", ".zip"));
        std::fs::write(&path, &data).unwrap();
        let dest = std::env::temp_dir().join(tmp_path("lpkg-escape-dest", ""));
        let _ = std::fs::remove_dir_all(&dest);
        let err = extract_archive(&path, &dest, &ZipLimits::default()).unwrap_err();
        assert!(matches!(err, Error::ZipSlip { .. }));
        let _ = std::fs::remove_dir_all(&dest);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn default_limits_are_reasonable() {
        let l = ZipLimits::default();
        assert!(l.max_entries > 0);
        assert!(l.max_compressed_total > 0);
        assert!(l.max_uncompressed_total > l.max_compressed_total);
        assert!(l.max_ratio > 1.0);
    }
}
