//! # lpkg — tienda y descargador de mods dentro del APK
//!
//! Nucleo de la tienda/descargador de mods (estilo ContentDB) integrado en la
//! app, sin UI de Android todavia. Proporciona:
//!
//! - [`Catalog`]: indice versionado (JSON) de paquetes, versiones, autor,
//!   licencia, categorias/etiquetas, capacidades, `api_version`/`engine_min`,
//!   dependencias, URL de descarga, SHA-256, tamano, capturas y descripcion.
//!   Incluye busqueda, filtros, orden, paginacion y resolucion de versiones
//!   y dependencias (deteccion de ciclos y faltantes).
//! - [`CatalogCache`]: cache offline del indice con caducidad (TTL) y tamano
//!   acotado.
//! - [`Fetcher`]: rasgo de transporte para descargar (mock para pruebas +
//!   [`HttpFetcher`] real con HTTPS obligatorio, timeouts, limites de tamano y
//!   redirecciones, descarga en streaming con SHA-256).
//! - [`Installer`]: validacion segura de zip/lpak (sin zip-slip, rutas
//!   absolutas, `..`, backslashes, symlinks, cifrado, bombas de tamano),
//!   extraccion a staging, validacion de `mod.toml` (reutilizando `lmods`),
//!   instalacion atomica, actualizacion conservando configuracion de usuario,
//!   desinstalacion, activar/desactivar y listado de instalados con hash y
//!   version. Nunca se escribe fuera del directorio de mods gestionado.
//! - [`capability`]: resumen de capacidades (normales/peligrosas) para que la
//!   UI pida consentimiento explícito antes de activar. `lpkg` nunca activa
//!   capacidades peligrosas por si solo.
//!
//! ## Seguridad
//!
//! Todo dato de red o paquete se trata como hostil: no hay `unwrap`/`expect` en
//! codigo de libreria, los errores son tipados (`thiserror`), las descargas
//! tienen limites de tamano y redirecciones, los zip se validan antes de
//! extraer y la instalacion es atomica (staging + renombrado).
//!
//! ## Ejemplo (mock, sin red)
//!
//! ```
//! use lpkg::catalog::{Catalog, Package, Version};
//! use lpkg::transport::{Fetcher, MockFetcher};
//! use std::collections::HashMap;
//!
//! let mut catalog = Catalog::new(1);
//! catalog.packages.push(Package {
//!     id: "demo".into(),
//!     name: "Demo".into(),
//!     author: "autor".into(),
//!     license: "MIT".into(),
//!     categories: vec!["juego".into()],
//!     tags: vec!["ejemplo".into()],
//!     capabilities: vec!["node_read".into()],
//!     api_version: "1".into(),
//!     engine_min: "0.1".into(),
//!     description: "Un paquete de prueba".into(),
//!     screenshots: vec![],
//!     versions: vec![Version {
//!         version: "1.0.0".into(),
//!         release: "2026-01-01".into(),
//!         download_url: "https://example.com/demo-1.0.0.lpak".into(),
//!         sha256: "0".repeat(64),
//!         size: 0,
//!         dependencies: vec![],
//!         description: None,
//!     }],
//! });
//!
//! let mut fetcher = MockFetcher::new();
//! fetcher.insert(
//!     "https://example.com/demo-1.0.0.lpak",
//!     b"fake-package-bytes".to_vec(),
//! );
//!
//! let _ = (catalog, fetcher);
//! ```

pub mod cache;
pub mod capability;
pub mod catalog;
pub mod error;
pub mod install;
pub mod package;
pub mod transport;

pub use error::{Error, Result};
