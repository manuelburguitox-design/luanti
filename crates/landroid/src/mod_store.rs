//! Tienda de mods dentro del APK (Fase 11, capa 3).
//! Catalogo, descarga HTTPS verificada (SHA-256) e instalacion segura de
//! paquetes `.lpak` en el directorio de mods del telefono. Solo target
//! Android; se ejecuta en el hilo del event loop de `landroid`.

use lpkg::catalog::Catalog;
use lpkg::install::Installer;
use lpkg::transport::HttpFetcher;
use std::path::PathBuf;
use thiserror::Error;

/// Errores de la tienda de mods (sin secretos en los mensajes).
#[derive(Debug, Error)]
pub enum ModStoreError {
    #[error("error del catalogo: {0}")]
    Catalog(String),
    #[error("error de descarga/instalacion: {0}")]
    Install(#[from] lpkg::Error),
    #[error("paquete no encontrado en el catalogo: {0}")]
    NotFound(String),
}

/// Tienda de mods: catalogo predeterminado + instalador sobre
/// `/sdcard/Download/luanti-mods` (o el `mods_dir` dado).
pub struct ModStore {
    catalog: Catalog,
    installer: Installer,
}

impl ModStore {
    /// Crea la tienda con el catalogo predeterminado y un fetcher HTTPS
    /// seguro (solo HTTPS, sin localhost en produccion).
    pub fn new(mods_dir: PathBuf) -> Result<Self, ModStoreError> {
        let catalog = Catalog::default_catalog();
        let fetcher = Box::new(HttpFetcher::new(30, 50 * 1024 * 1024, 5, false));
        let installer = Installer::new(mods_dir, fetcher).map_err(ModStoreError::Install)?;
        Ok(Self { catalog, installer })
    }

    /// Busca un paquete por id en el catalogo.
    #[must_use]
    pub fn find(&self, id: &str) -> Option<&lpkg::catalog::Package> {
        self.catalog.find_package(id)
    }

    /// Lista los paquetes ya instalados en el telefono.
    pub fn list_installed(&self) -> Result<Vec<lpkg::install::InstalledPackage>, ModStoreError> {
        self.installer
            .list_installed()
            .map_err(ModStoreError::Install)
    }

    /// Instala `id` (version `req`, ej. `"1.2"` o `">=1.0 <2"`) desde el
    /// catalogo: descarga con hash SHA-256, valida, extrae e instala.
    pub fn install(
        &mut self,
        id: &str,
        version_req: &str,
    ) -> Result<lpkg::install::InstalledPackage, ModStoreError> {
        self.installer
            .install_from_catalog(&self.catalog, id, version_req)
            .map_err(ModStoreError::Install)
    }

    /// Habilita o deshabilita un paquete instalado.
    pub fn set_enabled(&mut self, id: &str, enabled: bool) -> Result<(), ModStoreError> {
        self.installer
            .set_enabled(id, enabled)
            .map_err(ModStoreError::Install)
    }
}
