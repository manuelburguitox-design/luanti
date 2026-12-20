//! Catalogo versionado de paquetes (indice estilo ContentDB en JSON).
//!
//! Modelo de datos:
//! - [`Catalog`]: indice con `format_version` y lista de [`Package`].
//! - [`Package`]: metadatos (id, nombre, autor, licencia, categorias, etiquetas,
//!   capacidades, `api_version`, `engine_min`, descripcion, capturas) y sus
//!   [`Version`]es.
//! - [`Version`]: version, fecha, URL de descarga, SHA-256, tamano y
//!   dependencias ([`Dependency`]).
//!
//! Operaciones:
//! - [`Catalog::search`]: busqueda por texto sobre id, nombre, descripcion,
//!   categorias, etiquetas y capacidades.
//! - [`CatalogFilter`] + [`Catalog::filter`]: filtros por categoria, etiqueta,
//!   capacidad y version minima de API.
//! - [`SortBy`] + [`Catalog::sort`]: orden por id, nombre, autor o fecha de
//!   version mas reciente.
//! - [`Page`] + [`Catalog::paginate`]: paginacion con offset/limite.
//! - [`Catalog::resolve_version`]: resuelve la version mas reciente que satisface
//!   un rango SemVer.
//! - [`Catalog::resolve`]: resuelve un conjunto de paquetes y sus dependencias
//!   transitivas, detectando dependencias faltantes, insatisfacibles y ciclos.

use std::collections::HashMap;
use std::collections::HashSet;

use semver::{Version as SemverVersion, VersionReq};
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

/// Version del esquema del indice del catalogo. Se incrementa cuando cambia la
/// estructura JSON para permitir migraciones futuras.
pub const CATALOG_FORMAT_VERSION: u32 = 1;

/// Indice del catalogo versionado.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Catalog {
    /// Version del esquema del indice.
    pub format_version: u32,
    /// Momento de generacion del indice (ISO 8601, opcional).
    pub updated_at: Option<String>,
    /// Paquetes disponibles (orden no garantizado; usar [`Catalog::sort`]).
    pub packages: Vec<Package>,
}

impl Catalog {
    /// Crea un catalogo vacio con la version de esquema actual.
    #[must_use]
    pub fn new(format_version: u32) -> Self {
        Self {
            format_version,
            updated_at: None,
            packages: Vec::new(),
        }
    }

    /// Catalogo con la version de esquema canonica ([`CATALOG_FORMAT_VERSION`]).
    #[must_use]
    pub fn default_catalog() -> Self {
        Self::new(CATALOG_FORMAT_VERSION)
    }

    /// Devuelve el paquete con el `id` dado, si existe.
    #[must_use]
    pub fn find_package(&self, id: &str) -> Option<&Package> {
        self.packages.iter().find(|p| p.id == id)
    }

    /// Devuelve la version `version_str` del paquete `id`, si existe.
    #[must_use]
    pub fn find_version<'a>(&'a self, id: &str, version_str: &str) -> Option<&'a Version> {
        self.find_package(id)?
            .versions
            .iter()
            .find(|v| v.version == version_str)
    }

    /// Resuelve la version mas reciente del paquete `id` que satisface el
    /// rango SemVer `req`. Un req vacio o `"*"` acepta cualquier version y
    /// devuelve la mas reciente.
    ///
    /// # Errors
    ///
    /// - [`Error::PackageNotFound`] si el paquete no existe.
    /// - [`Error::VersionNotFound`] si ninguna version satisface `req`.
    /// - [`Error::Semver`] si `req` no es un rango SemVer valido.
    pub fn resolve_version<'a>(&'a self, id: &str, req: &str) -> Result<&'a Version> {
        let pkg = self
            .find_package(id)
            .ok_or_else(|| Error::PackageNotFound { id: id.to_string() })?;
        if pkg.versions.is_empty() {
            return Err(Error::VersionNotFound {
                id: id.to_string(),
                version: req.to_string(),
            });
        }
        let trimmed = req.trim();
        let accept_all = trimmed.is_empty() || trimmed == "*";
        let mut best: Option<&Version> = None;
        let version_greater = |a: &str, b: &str| -> bool {
            match (SemverVersion::parse(a).ok(), SemverVersion::parse(b).ok()) {
                (Some(x), Some(y)) => x > y,
                (Some(_), None) => true,
                (None, _) => false,
            }
        };
        if accept_all {
            for v in &pkg.versions {
                let better = match &best {
                    None => true,
                    Some(b) => version_greater(&v.version, &b.version),
                };
                if better {
                    best = Some(v);
                }
            }
            return best.ok_or_else(|| Error::VersionNotFound {
                id: id.to_string(),
                version: req.to_string(),
            });
        }
        let range = VersionReq::parse(trimmed).map_err(Error::Semver)?;
        for v in &pkg.versions {
            let ok = SemverVersion::parse(&v.version)
                .map(|vv| range.matches(&vv))
                .unwrap_or(false);
            if ok {
                let better = match &best {
                    None => true,
                    Some(b) => version_greater(&v.version, &b.version),
                };
                if better {
                    best = Some(v);
                }
            }
        }
        best.ok_or_else(|| Error::VersionNotFound {
            id: id.to_string(),
            version: req.to_string(),
        })
    }

    /// Fecha de la version mas reciente de un paquete (para ordenar por
    /// antigüedad). Devuelve el string vacio si no hay versiones.
    fn latest_release<'a>(&'a self, id: &str) -> &'a str {
        self.find_package(id)
            .and_then(|p| p.versions.iter().max_by_key(|v| v.version.as_str()))
            .map(|v| v.release.as_str())
            .unwrap_or("")
    }
}

/// Paquete del catalogo.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Package {
    /// Identificador unico del paquete (nombre de directorio al instalar).
    pub id: String,
    /// Nombre legible para humanos.
    pub name: String,
    /// Autor / mantenedor.
    pub author: String,
    /// Licencia (SPDX o texto libre).
    pub license: String,
    /// Categorias (ej. "juego", "herramienta", "visuales").
    pub categories: Vec<String>,
    /// Etiquetas libres para busqueda.
    pub tags: Vec<String>,
    /// Capacidades que declara el paquete (ej. "node_read", "engine_hooks").
    pub capabilities: Vec<String>,
    /// Version minima de la API de mods requerida.
    pub api_version: String,
    /// Version minima del motor requerida.
    pub engine_min: String,
    /// Descripcion legible.
    pub description: String,
    /// URLs de capturas de pantalla.
    pub screenshots: Vec<Screenshot>,
    /// Versiones/releases disponibles, ordenadas como vienen del indice.
    pub versions: Vec<Version>,
}

/// Una version / release de un paquete.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Version {
    /// Version SemVer (ej. "1.2.3").
    pub version: String,
    /// Fecha de publicacion (ISO 8601).
    pub release: String,
    /// URL de descarga del paquete (zip/lpak). Debe ser HTTPS salvo localhost
    /// en entornos de prueba.
    pub download_url: String,
    /// SHA-256 del archivo (hexadecimal, 64 caracteres).
    pub sha256: String,
    /// Tamano en bytes del archivo.
    pub size: u64,
    /// Dependencias de este release.
    pub dependencies: Vec<Dependency>,
    /// Descripcion opcional de este release.
    pub description: Option<String>,
}

/// Dependencia de un release de paquete.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dependency {
    /// Identificador del paquete requerido.
    pub id: String,
    /// Rango SemVer aceptado (ej. ">=1.0.0", "^1.2", "*").
    pub version_req: String,
    /// Si la dependencia es opcional (no falla la resolucion si falta).
    pub optional: bool,
}

/// Captura de pantalla de un paquete.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Screenshot {
    /// URL de la imagen.
    pub url: String,
    /// Leyenda opcional.
    pub caption: Option<String>,
    /// Ancho en pixeles (opcional).
    pub width: Option<u32>,
    /// Alto en pixeles (opcional).
    pub height: Option<u32>,
}

/// Filtros para consultar el catalogo. Todos los campos son opcionales; un
/// campo vacio o `None` no filtra.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CatalogFilter {
    /// Texto buscado sobre id, nombre, descripcion, categorias, etiquetas y
    /// capacidades (coincidencia de subcadena, sin distincion de mayusculas).
    pub query: Option<String>,
    /// Categoria requerida.
    pub category: Option<String>,
    /// Etiqueta requerida.
    pub tag: Option<String>,
    /// Capacidad requerida.
    pub capability: Option<String>,
    /// Version minima de api_version del paquete (coincidencia exacta de prefijo).
    pub api_version: Option<String>,
}

impl Catalog {
    /// Devuelve los paquetes que coinciden con `filter`, sin ordenar.
    #[must_use]
    pub fn filter(&self, filter: &CatalogFilter) -> Vec<&Package> {
        let q = filter.query.as_deref().unwrap_or("").to_lowercase();
        self.packages
            .iter()
            .filter(|p| {
                if let Some(cat) = &filter.category {
                    if !p.categories.iter().any(|c| c == cat) {
                        return false;
                    }
                }
                if let Some(tag) = &filter.tag {
                    if !p.tags.iter().any(|t| t == tag) {
                        return false;
                    }
                }
                if let (Some(cap), _) = (filter.capability.as_deref(), &p.capabilities) {
                    if !p.capabilities.iter().any(|c| c == cap) {
                        return false;
                    }
                }
                if let Some(api) = &filter.api_version {
                    if !p.api_version.starts_with(api) {
                        return false;
                    }
                }
                if q.is_empty() {
                    return true;
                }
                let hay = format!(
                    "{} {} {} {} {} {} {}",
                    p.id,
                    p.name,
                    p.author,
                    p.description,
                    p.categories.join(" "),
                    p.tags.join(" "),
                    p.capabilities.join(" ")
                )
                .to_lowercase();
                hay.contains(&q)
            })
            .collect()
    }

    /// Busqueda de texto libre: equivalencia a `filter` con solo `query`.
    #[must_use]
    pub fn search(&self, query: &str) -> Vec<&Package> {
        self.filter(&CatalogFilter {
            query: Some(query.to_string()),
            ..Default::default()
        })
    }
}

/// Campo por el que ordenar los paquetes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SortBy {
    /// Por identificador (alfabetico).
    #[default]
    Id,
    /// Por nombre legible (alfabetico).
    Name,
    /// Por autor (alfabetico).
    Author,
    /// Por fecha de la version mas reciente (descendente).
    Release,
}

impl Catalog {
    /// Ordena `packages` (una lista ya filtrada) segun `sort_by`. Devuelve un
    /// nuevo vector ordenado (no modifica el catalogo).
    #[must_use]
    pub fn sort<'a>(&'a self, mut packages: Vec<&'a Package>, sort_by: SortBy) -> Vec<&'a Package> {
        match sort_by {
            SortBy::Id => packages.sort_by(|a, b| a.id.cmp(&b.id)),
            SortBy::Name => packages.sort_by(|a, b| a.name.cmp(&b.name)),
            SortBy::Author => packages.sort_by(|a, b| a.author.cmp(&b.author)),
            SortBy::Release => {
                packages.sort_by(|a, b| self.latest_release(&b.id).cmp(self.latest_release(&a.id)));
            }
        }
        packages
    }
}

/// Pagina de resultados.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page<'a> {
    /// Elementos de esta pagina.
    pub items: Vec<&'a Package>,
    /// Total de elementos (antes de paginar).
    pub total: usize,
    /// Indice de inicio (offset) aplicado.
    pub offset: usize,
    /// Tamano maximo de pagina solicitado.
    pub limit: usize,
}

impl Catalog {
    /// Pagina una lista ya filtrada/ordenada. `offset` y `limit` se saturan
    /// sin error: un offset mayor al total devuelve una pagina vacia.
    #[must_use]
    pub fn paginate<'a>(&'a self, items: &[&'a Package], offset: usize, limit: usize) -> Page<'a> {
        let total = items.len();
        let start = offset.min(total);
        let end = (start + limit).min(total);
        let items = items[start..end].to_vec();
        Page {
            items,
            total,
            offset: start,
            limit,
        }
    }
}

/// Solicitud de resolucion de un paquete concreto.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageRequest {
    /// Identificador del paquete.
    pub id: String,
    /// Rango SemVer aceptado (vacío o "*" = mas reciente).
    pub version_req: String,
}

/// Resultado de la resolucion de dependencias.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolution {
    /// Paquetes resueltos con la version concreta elegida.
    pub packages: Vec<ResolvedPackage>,
    /// Identificadores en orden topologico (dependencias antes que dependientes).
    pub order: Vec<String>,
}

/// Paquete ya resuelto a una version concreta.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedPackage {
    /// Identificador del paquete.
    pub id: String,
    /// Version resuelta (string SemVer).
    pub version: String,
    /// Datos completos del release.
    pub version_obj: Version,
}

impl Catalog {
    /// Resuelve los paquetes solicitados y todas sus dependencias transitivas.
    ///
    /// Detecta:
    /// - paquetes faltantes en el catalogo ([`Error::DependencyMissing`]),
    /// - versiones que no satisfacen el rango requerido
    ///   ([`Error::DependencyUnsatisfiable`]),
    /// - ciclos en el grafo de dependencias ([`Error::DependencyCycle`]).
    ///
    /// Las dependencias marcadas `optional` se omiten si no se pueden resolver.
    ///
    /// # Errors
    ///
    /// Cualquier error de resolucion descrito arriba, o [`Error::Semver`] si un
    /// rango de version es invalido.
    pub fn resolve(&self, requests: &[PackageRequest]) -> Result<Resolution> {
        let mut resolved: HashMap<String, String> = HashMap::new();
        let mut visiting: HashSet<String> = HashSet::new();
        let mut order: Vec<String> = Vec::new();
        let mut stack: Vec<String> = Vec::new();

        for req in requests {
            self.resolve_one(
                &req.id,
                &req.version_req,
                &mut resolved,
                &mut visiting,
                &mut order,
                &mut stack,
            )?;
        }

        // Orden topologico: `order` se rellena en post-orden (dependencias
        // primero). Invertir para obtener dependientes primero no es necesario;
        // lo dejamos como esta (dependencias primero) y lo documentamos.
        let packages = resolved
            .iter()
            .map(|(id, version)| {
                let pkg = self
                    .find_package(id)
                    .ok_or_else(|| Error::PackageNotFound { id: id.clone() })?;
                let _ = pkg;
                let version_obj =
                    self.find_version(id, version)
                        .ok_or_else(|| Error::VersionNotFound {
                            id: id.clone(),
                            version: version.clone(),
                        })?;
                Ok(ResolvedPackage {
                    id: id.clone(),
                    version: version.clone(),
                    version_obj: version_obj.clone(),
                })
            })
            .collect::<Result<Vec<_>>>()?;

        Ok(Resolution { packages, order })
    }

    /// Resuelve un paquete individual y sus dependencias de forma recursiva.
    #[allow(clippy::too_many_arguments)]
    fn resolve_one(
        &self,
        id: &str,
        version_req: &str,
        resolved: &mut HashMap<String, String>,
        visiting: &mut HashSet<String>,
        order: &mut Vec<String>,
        stack: &mut Vec<String>,
    ) -> Result<()> {
        if let Some(existing) = resolved.get(id) {
            // Ya resuelto: verificar que satisface el rango solicitado.
            let existing_ver = SemverVersion::parse(existing).map_err(Error::Semver)?;
            let sat = self.version_satisfies(id, &existing_ver, version_req);
            if !sat {
                return Err(Error::DependencyUnsatisfiable {
                    id: id.to_string(),
                    required: format!("{} @ {}", id, version_req),
                });
            }
            return Ok(());
        }
        if visiting.contains(id) {
            let mut path = stack.clone();
            path.push(id.to_string());
            return Err(Error::DependencyCycle {
                path: path.join(" -> "),
            });
        }

        let pkg = self
            .find_package(id)
            .ok_or_else(|| Error::DependencyMissing {
                id: id.to_string(),
                required: format!("{} @ {}", id, version_req),
            })?;
        let _ = pkg;

        let chosen = self.resolve_version(id, version_req)?;
        visiting.insert(id.to_string());
        stack.push(id.to_string());

        for dep in &chosen.dependencies {
            if dep.optional {
                // Dependencias opcionales: ignorar si faltan o no satisfacen.
                let _ =
                    self.resolve_one(&dep.id, &dep.version_req, resolved, visiting, order, stack);
                continue;
            }
            self.resolve_one(&dep.id, &dep.version_req, resolved, visiting, order, stack)?;
        }

        stack.pop();
        visiting.remove(id);
        resolved.insert(id.to_string(), chosen.version.clone());
        order.push(id.to_string());
        Ok(())
    }

    /// Verifica que una version ya resuelta satisface un rango requerido.
    fn version_satisfies(&self, _id: &str, version: &SemverVersion, req: &str) -> bool {
        let trimmed = req.trim();
        if trimmed.is_empty() || trimmed == "*" {
            return true;
        }
        match VersionReq::parse(trimmed) {
            Ok(range) => range.matches(version),
            Err(_) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dep(id: &str, req: &str, optional: bool) -> Dependency {
        Dependency {
            id: id.to_string(),
            version_req: req.to_string(),
            optional,
        }
    }

    fn version(version: &str, release: &str, deps: Vec<Dependency>) -> Version {
        Version {
            version: version.to_string(),
            release: release.to_string(),
            download_url: format!("https://example.com/p-{version}.lpak"),
            sha256: "0".repeat(64),
            size: 100,
            dependencies: deps,
            description: None,
        }
    }

    fn pkg(id: &str, name: &str, versions: Vec<Version>) -> Package {
        Package {
            id: id.to_string(),
            name: name.to_string(),
            author: "autor".into(),
            license: "MIT".into(),
            categories: vec!["juego".into()],
            tags: vec!["ejemplo".into()],
            capabilities: vec!["node_read".into()],
            api_version: "1".into(),
            engine_min: "0.1".into(),
            description: format!("desc de {name}"),
            screenshots: vec![],
            versions,
        }
    }

    fn cat() -> Catalog {
        let mut c = Catalog::default_catalog();
        c.packages.push(pkg(
            "base",
            "Base",
            vec![
                version("1.0.0", "2026-01-01", vec![]),
                version("0.9.0", "2025-01-01", vec![]),
            ],
        ));
        c.packages.push(pkg(
            "web",
            "Web",
            vec![version(
                "2.0.0",
                "2026-02-01",
                vec![dep("base", ">=1.0.0", false)],
            )],
        ));
        c.packages.push(pkg(
            "cyc_a",
            "CicloA",
            vec![version(
                "1.0.0",
                "2026-01-01",
                vec![dep("cyc_b", "*", false)],
            )],
        ));
        c.packages.push(pkg(
            "cyc_b",
            "CicloB",
            vec![version(
                "1.0.0",
                "2026-01-01",
                vec![dep("cyc_a", "*", false)],
            )],
        ));
        c
    }

    #[test]
    fn resolve_version_picks_latest() {
        let c = cat();
        let v = c.resolve_version("base", "*").expect("base *");
        assert_eq!(v.version, "1.0.0");
        let v = c.resolve_version("base", ">=0.9.0").expect("base >=0.9.0");
        assert_eq!(v.version, "1.0.0");
        let v = c.resolve_version("base", "=0.9.0").expect("base =0.9.0");
        assert_eq!(v.version, "0.9.0");
        assert!(c.resolve_version("base", ">=2.0.0").is_err());
        assert!(c.resolve_version("nope", "*").is_err());
    }

    #[test]
    fn resolve_empty_req_means_latest() {
        let c = cat();
        let v = c.resolve_version("base", "").expect("base empty");
        assert_eq!(v.version, "1.0.0");
    }

    #[test]
    fn resolve_dependencies_transitive() {
        let c = cat();
        let res = c
            .resolve(&[PackageRequest {
                id: "web".into(),
                version_req: "*".into(),
            }])
            .expect("web + base");
        let ids: Vec<&str> = res.packages.iter().map(|p| p.id.as_str()).collect();
        assert!(ids.contains(&"web"));
        assert!(ids.contains(&"base"));
        // Dependencias primero en el orden.
        let base_pos = res.order.iter().position(|x| x == "base").unwrap();
        let web_pos = res.order.iter().position(|x| x == "web").unwrap();
        assert!(base_pos < web_pos);
    }

    #[test]
    fn resolve_detects_missing_dependency() {
        // Un paquete que depende de algo inexistente.
        let mut c = cat();
        c.packages.push(pkg(
            "ghost",
            "Ghost",
            vec![version(
                "1.0.0",
                "2026-01-01",
                vec![dep("inexistente", "*", false)],
            )],
        ));
        let err = c
            .resolve(&[PackageRequest {
                id: "ghost".into(),
                version_req: "*".into(),
            }])
            .unwrap_err();
        assert!(matches!(err, Error::DependencyMissing { .. }));
    }

    #[test]
    fn resolve_detects_cycle() {
        let c = cat();
        let err = c
            .resolve(&[PackageRequest {
                id: "cyc_a".into(),
                version_req: "*".into(),
            }])
            .unwrap_err();
        assert!(matches!(err, Error::DependencyCycle { .. }));
        if let Error::DependencyCycle { path } = err {
            assert!(path.contains(&"cyc_a".to_string()));
            assert!(path.contains(&"cyc_b".to_string()));
        }
    }

    #[test]
    fn resolve_optional_missing_dependency_is_ok() {
        let mut c = cat();
        c.packages.push(pkg(
            "opt",
            "Opt",
            vec![version("1.0.0", "2026-01-01", vec![dep("nope", "*", true)])],
        ));
        let res = c
            .resolve(&[PackageRequest {
                id: "opt".into(),
                version_req: "*".into(),
            }])
            .expect("opt with optional missing dep");
        assert_eq!(res.packages.len(), 1);
        assert_eq!(res.packages[0].id, "opt");
    }

    #[test]
    fn filter_and_search() {
        let c = cat();
        let f = CatalogFilter {
            query: Some("web".into()),
            ..Default::default()
        };
        let res = c.filter(&f);
        assert_eq!(res.len(), 1);
        assert_eq!(res[0].id, "web");

        let f = CatalogFilter {
            category: Some("juego".into()),
            ..Default::default()
        };
        assert_eq!(c.filter(&f).len(), 4);

        let f = CatalogFilter {
            capability: Some("node_read".into()),
            ..Default::default()
        };
        assert_eq!(c.filter(&f).len(), 4);
    }

    #[test]
    fn sort_and_paginate() {
        let c = cat();
        let all: Vec<&Package> = c.packages.iter().collect();
        let by_name = c.sort(all.clone(), SortBy::Name);
        let ids: Vec<&str> = by_name.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, vec!["base", "cyc_a", "cyc_b", "web"]);

        let page = c.paginate(&by_name, 0, 2);
        assert_eq!(page.total, 4);
        assert_eq!(page.items.len(), 2);
        assert_eq!(page.items[0].id, "base");

        let page2 = c.paginate(&by_name, 2, 2);
        assert_eq!(page2.items.len(), 2);
        assert_eq!(page2.items[0].id, "cyc_b");

        let empty = c.paginate(&by_name, 100, 2);
        assert!(empty.items.is_empty());
        assert_eq!(empty.total, 4);

        // Orden por release: "web" (2026-02-01) va primero; el resto empata.
        let by_release = c.sort(all, SortBy::Release);
        assert_eq!(by_release.first().map(|p| p.id.as_str()), Some("web"));
    }

    #[test]
    fn catalog_round_trip_json() {
        let mut c = Catalog::default_catalog();
        c.packages
            .push(pkg("x", "X", vec![version("1.0.0", "2026-01-01", vec![])]));
        let json = serde_json::to_string(&c).expect("serialize");
        let back: Catalog = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back, c);
        assert_eq!(back.format_version, CATALOG_FORMAT_VERSION);
    }
}
