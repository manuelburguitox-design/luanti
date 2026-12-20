//! Tipos de error del crate `lpkg`.

/// Alias de resultado con [`Error`].
pub type Result<T> = std::result::Result<T, Error>;

/// Errores del subsistema de tienda/descargador de mods.
///
/// Todos los errores son `Send + Sync` para poder cruzar hilos y devolverse
/// desde el fetcher o el instalador sin paniquear ante datos de red o paquetes
/// maliciosos.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// El indice del catalogo JSON no es valido.
    #[error("catalogo invalido: {0}")]
    Catalog(#[from] serde_json::Error),

    /// Error de E/S (red o sistema de archivos).
    #[error("error de E/S en '{path}': {source}")]
    Io {
        /// Ruta o URL que provoco el fallo.
        path: String,
        /// Error subyacente del sistema.
        #[source]
        source: std::io::Error,
    },

    /// Error de transporte HTTP(S).
    #[error("HTTP {url}: {message}")]
    Http {
        /// URL afectada.
        url: String,
        /// Motivo legible del fallo.
        message: String,
    },

    /// Respuesta HTTP con codigo de estado no exitoso.
    #[error("HTTP {url}: estado {status}")]
    HttpStatus { url: String, status: u16 },

    /// Tiempo de espera agotado.
    #[error("tiempo de espera agotado para {url}")]
    Timeout { url: String },

    /// La descarga supera el limite de tamano permitido.
    #[error("tamaño excedido para {url}: limite {limit} bytes")]
    TooLarge { url: String, limit: u64 },

    /// Demasiadas redirecciones HTTP.
    #[error("demasiadas redirecciones para {url}")]
    TooManyRedirects { url: String },

    /// La URL no usa HTTPS y no es localhost permitido para pruebas.
    #[error("solo se permite HTTPS (rechazado {url})")]
    NotHttps { url: String },

    /// El SHA-256 calculado no coincide con el declarado en el catalogo.
    #[error("SHA-256 no coincide para {url}: esperado {expected}, obtenido {got}")]
    ChecksumMismatch {
        /// URL del recurso.
        url: String,
        /// Hash esperado (hexadecimal).
        expected: String,
        /// Hash calculado (hexadecimal).
        got: String,
    },

    /// Error al leer o validar un archivo zip/lpak.
    #[error("zip invalido: {message}")]
    Zip { message: String },

    /// Entrada del zip que intentara escribir fuera del directorio de destino (zip-slip).
    #[error("entrada de zip insegura (zip-slip): '{path}'")]
    ZipSlip { path: String },

    /// Entrada del zip cifrada; se rechaza por seguridad.
    #[error("entrada de zip cifrada no permitida: '{path}'")]
    ZipEncrypted { path: String },

    /// Demasiadas entradas en el zip.
    #[error("demasiadas entradas en el zip: {actual} > {limit}")]
    ZipTooManyEntries { actual: usize, limit: usize },

    /// Tamanio comprimido total del zip excede el limite.
    #[error("tamanio comprimido del zip excede el limite: {compressed} > {limit} bytes")]
    ZipTooLarge { compressed: u64, limit: u64 },

    /// Bombas de descompression: ratio descomprimido/comprimido demasiado alto.
    #[error("ratio de descompresion del zip demasiado alto: {ratio:.1}x > {limit:.1}x")]
    ZipDecompressionBomb { ratio: f64, limit: f64 },

    /// Manifiesto `mod.toml` invalido dentro del paquete.
    #[error("manifiesto invalido para '{name}': {reason}")]
    InvalidManifest { name: String, reason: String },

    /// Paquete no presente en el catalogo.
    #[error("paquete no encontrado en el catalogo: '{id}'")]
    PackageNotFound { id: String },

    /// Version no encontrada para un paquete.
    #[error("version no encontrada para '{id}': '{version}'")]
    VersionNotFound { id: String, version: String },

    /// Dependencia declarada no satisfecha (paquete faltante o version fuera de rango).
    #[error("dependencia insatisfecha para '{id}': {required}")]
    DependencyUnsatisfiable { id: String, required: String },

    /// Dependencia faltante: el paquete requerido no existe en el catalogo.
    #[error("dependencia faltante para '{id}': '{required}'")]
    DependencyMissing { id: String, required: String },

    /// Ciclo detectado en el grafo de dependencias.
    #[error("ciclo de dependencias detectado: {path}")]
    DependencyCycle { path: String },

    /// Paquete no instalado en el directorio de mods.
    #[error("paquete no instalado: '{id}'")]
    NotInstalled { id: String },

    /// Paquete ya instalado (usar actualizacion en su lugar).
    #[error("paquete ya instalado: '{id}'")]
    AlreadyInstalled { id: String },

    /// Capacidad peligrosa sin consentimiento explicito.
    #[error("capacidad peligrosa sin consentimiento para '{id}': '{capability}'")]
    CapabilityDenied { id: String, capability: String },

    /// Error de la cache offline del indice.
    #[error("cache offline: {message}")]
    Cache { message: String },

    /// Error al parsear un rango de version SemVer.
    #[error("version invalida: {0}")]
    Semver(#[from] semver::Error),
}
