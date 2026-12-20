//! Transporte de descarga.
//!
//! Provee el rasgo [`Fetcher`] (implementable con mocks para pruebas sin red)
//! y [`HttpFetcher`], una implementacion real sobre `ureq` + `rustls` que:
//! - exige HTTPS (rechaza `http://` salvo `localhost` habilitado para pruebas),
//! - aplica tiempo de espera, limite de tamano y limite de redirecciones,
//! - descarga en streaming calculando SHA-256 y verificandolo contra el
//!   catalogo antes de instalar.

use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Arc, RwLock};
use std::time::Duration;

#[cfg(test)]
use std::collections::HashMap;

use sha2::{Digest, Sha256 as Sha256Engine};

use crate::error::{Error, Result};

/// Resumen SHA-256 de 32 bytes.
pub type Sha256 = [u8; 32];

/// Rasgo de transporte de descarga.
///
/// Las implementaciones son sincronicas (bloqueantes); los llamantes async
/// (landroid/lserver) las invocan desde un hilo de bloqueo
/// (`tokio::task::spawn_blocking` o similar), por lo que `lpkg` no impone un
/// runtime async.
///
/// # Seguridad
///
/// Toda URL se valida antes de usarla; no se siguen redirecciones sin limite y
/// no se leen mas de `max_size` bytes.
pub trait Fetcher: Send + Sync {
    /// Descarga `url` completa en memoria. Para indices pequenos (JSON del
    /// catalogo). Aplica los limites de tamano del fetcher.
    ///
    /// # Errors
    ///
    /// [`Error::NotHttps`], [`Error::Timeout`], [`Error::TooLarge`],
    /// [`Error::TooManyRedirects`], [`Error::Http`] / [`Error::HttpStatus`].
    fn fetch(&self, url: &str) -> Result<Vec<u8>>;

    /// Descarga `url` en `dest` (archivo) en streaming, calculando su SHA-256
    /// sobre la marcha sin mantener el contenido entero en memoria.
    ///
    /// Devuelve `(tamano_bytes, sha256)`. El llamante compara el hash con el
    /// declarado en el catalogo antes de instalar.
    ///
    /// # Errors
    ///
    /// Igual que [`Fetcher::fetch`] mas [`Error::ChecksumMismatch`] no aplica
    /// aqui (el llamante compara).
    fn download_hashed(&self, url: &str, dest: &Path) -> Result<(u64, Sha256)>;
}

/// Fetcher en memoria para pruebas offline. Almacena un mapa `URL -> bytes`.
#[derive(Clone, Debug, Default)]
pub struct MockFetcher {
    map: Arc<RwLock<std::collections::HashMap<String, Vec<u8>>>>,
    fallas: Arc<RwLock<std::collections::HashMap<String, String>>>,
}

impl MockFetcher {
    /// Crea un fetcher vacio.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Asocia `bytes` a `url` (sobrescribe).
    pub fn insert(&mut self, url: &str, bytes: Vec<u8>) {
        self.map
            .write()
            .expect("rwlock")
            .insert(url.to_string(), bytes);
    }

    /// Hace que `url` falle con `mensaje` al ser solicitada.
    pub fn set_failure(&mut self, url: &str, mensaje: &str) {
        self.fallas
            .write()
            .expect("rwlock")
            .insert(url.to_string(), mensaje.to_string());
    }

    /// Devuelve una copia de los bytes asociados a `url`, si los hay.
    #[must_use]
    pub fn get(&self, url: &str) -> Option<Vec<u8>> {
        self.map.read().expect("rwlock").get(url).cloned()
    }
}

impl Fetcher for MockFetcher {
    fn fetch(&self, url: &str) -> Result<Vec<u8>> {
        if let Some(msg) = self.fallas.read().expect("rwlock").get(url) {
            return Err(Error::Http {
                url: url.to_string(),
                message: msg.clone(),
            });
        }
        self.map
            .read()
            .expect("rwlock")
            .get(url)
            .cloned()
            .ok_or_else(|| Error::Http {
                url: url.to_string(),
                message: "url no registrada en el fetcher mock".into(),
            })
    }

    fn download_hashed(&self, url: &str, dest: &Path) -> Result<(u64, Sha256)> {
        let bytes = self.fetch(url)?;
        let mut f = File::create(dest).map_err(|source| Error::Io {
            path: dest.display().to_string(),
            source,
        })?;
        f.write_all(&bytes).map_err(|source| Error::Io {
            path: dest.display().to_string(),
            source,
        })?;
        f.sync_all().map_err(|source| Error::Io {
            path: dest.display().to_string(),
            source,
        })?;
        let mut hasher = Sha256Engine::new();
        hasher.update(&bytes);
        let hash = hasher.finalize();
        let mut out = [0u8; 32];
        out.copy_from_slice(&hash);
        Ok((bytes.len() as u64, out))
    }
}

/// Fetcher HTTP(S) real con `ureq` + `rustls`.
pub struct HttpFetcher {
    client: ureq::Agent,
    max_size: u64,
    allow_localhost_http: bool,
}

impl HttpFetcher {
    /// Crea un fetcher HTTPS con los limites dados.
    ///
    /// `allow_localhost_http` permite `http://` solo para hosts
    /// `localhost`/`127.0.0.1`/`::1` (entornos de prueba locales). En produccion
    /// debe ser `false`.
    #[must_use]
    pub fn new(
        timeout_secs: u64,
        max_size: u64,
        max_redirects: u32,
        allow_localhost_http: bool,
    ) -> Self {
        let client = ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(timeout_secs))
            .redirects(max_redirects)
            .build();
        Self {
            client,
            max_size,
            allow_localhost_http,
        }
    }

    /// Valida el esquema de `url`. Solo HTTPS; HTTP permitido si es localhost y
    /// `allow_localhost_http`.
    fn validate_url(&self, url: &str) -> Result<()> {
        if url.starts_with("https://") {
            return Ok(());
        }
        if url.starts_with("http://") && self.allow_localhost_http {
            if let Some(host) = self.extract_host(url) {
                if is_localhost_host(&host) {
                    return Ok(());
                }
            }
            return Err(Error::NotHttps {
                url: url.to_string(),
            });
        }
        Err(Error::NotHttps {
            url: url.to_string(),
        })
    }

    /// Extrae el host de una URL `http(s)://host:port/path` (sin depender del
    /// crate `url`).
    fn extract_host(&self, url: &str) -> Option<String> {
        let rest = url
            .strip_prefix("https://")
            .or_else(|| url.strip_prefix("http://"))?;
        let host_port = rest.split('/').next().unwrap_or(rest);
        let host = if host_port.starts_with('[') {
            host_port
                .trim_start_matches('[')
                .trim_end_matches(']')
                .to_string()
        } else {
            host_port.split(':').next().unwrap_or(host_port).to_string()
        };
        Some(host)
    }

    /// Lee `reader` en un `Vec` limitado a `max_size` bytes.
    fn read_capped<R: Read>(&self, mut reader: R, max_size: u64) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            let n = reader.read(&mut buf).map_err(|source| Error::Io {
                path: "lectura de respuesta HTTP".into(),
                source,
            })?;
            if n == 0 {
                break;
            }
            let new_len = out.len() + n;
            if new_len as u64 > max_size {
                return Err(Error::TooLarge {
                    url: "respuesta HTTP".into(),
                    limit: max_size,
                });
            }
            out.extend_from_slice(&buf[..n]);
        }
        Ok(out)
    }

    /// Convierte un error de `ureq` en [`Error`] con contexto de URL.
    fn ureq_error(url: &str, err: ureq::Error) -> Error {
        match err {
            ureq::Error::Status(code, _response) => Error::HttpStatus {
                url: url.to_string(),
                status: code,
            },
            ureq::Error::Transport(transport) => {
                if transport.kind() == ureq::ErrorKind::TooManyRedirects {
                    return Error::TooManyRedirects {
                        url: url.to_string(),
                    };
                }
                let msg = transport.to_string();
                if msg.contains("timeout")
                    || msg.contains("timed out")
                    || msg.contains("connect timeout")
                {
                    Error::Timeout {
                        url: url.to_string(),
                    }
                } else {
                    Error::Http {
                        url: url.to_string(),
                        message: msg,
                    }
                }
            }
        }
    }

    /// Ejecuta una petición GET y devuelve el cuerpo leido con limite.
    fn get_capped(&self, url: &str) -> Result<Vec<u8>> {
        let response = match self.client.get(url).call() {
            Ok(r) => r,
            Err(e) => return Err(Self::ureq_error(url, e)),
        };
        let status = response.status();
        if !(200..=299).contains(&status) {
            return Err(Error::HttpStatus {
                url: url.to_string(),
                status,
            });
        }
        let reader = response.into_reader();
        self.read_capped(reader, self.max_size)
    }
}

impl Fetcher for HttpFetcher {
    fn fetch(&self, url: &str) -> Result<Vec<u8>> {
        self.validate_url(url)?;
        self.get_capped(url)
    }

    fn download_hashed(&self, url: &str, dest: &Path) -> Result<(u64, Sha256)> {
        self.validate_url(url)?;
        let response = match self.client.get(url).call() {
            Ok(r) => r,
            Err(e) => return Err(Self::ureq_error(url, e)),
        };
        let status = response.status();
        if !(200..=299).contains(&status) {
            return Err(Error::HttpStatus {
                url: url.to_string(),
                status,
            });
        }
        let mut reader = response.into_reader();
        let mut f = File::create(dest).map_err(|source| Error::Io {
            path: dest.display().to_string(),
            source,
        })?;
        let mut hasher = Sha256Engine::new();
        let mut total: u64 = 0;
        let mut buf = [0u8; 8192];
        loop {
            let n = reader.read(&mut buf).map_err(|source| Error::Io {
                path: descarga_destino(dest),
                source,
            })?;
            if n == 0 {
                break;
            }
            total += n as u64;
            if total > self.max_size {
                let _ = std::fs::remove_file(dest);
                return Err(Error::TooLarge {
                    url: url.to_string(),
                    limit: self.max_size,
                });
            }
            hasher.update(&buf[..n]);
            f.write_all(&buf[..n]).map_err(|source| Error::Io {
                path: dest.display().to_string(),
                source,
            })?;
        }
        f.sync_all().map_err(|source| Error::Io {
            path: dest.display().to_string(),
            source,
        })?;
        let hash = hasher.finalize();
        let mut out = [0u8; 32];
        out.copy_from_slice(&hash);
        Ok((total, out))
    }
}

/// Descripcion legible de un archivo de destino para mensajes de error.
fn descarga_destino(dest: &Path) -> String {
    dest.display().to_string()
}

/// Determina si `host` es una direccion local de prueba.
fn is_localhost_host(host: &str) -> bool {
    matches!(
        host,
        "localhost" | "127.0.0.1" | "::1" | "[::1]" | "localhost.localdomain"
    )
}

// `HttpFetcher` no implementa `Serialize` ni necesita comparacion; se testa
// con un servidor local HTTP (ver tests).

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mock_insert_and_fetch() {
        let mut fetcher = MockFetcher::new();
        fetcher.insert("https://example.com/a.json", b"{\"ok\":true}".to_vec());
        let data = fetcher.fetch("https://example.com/a.json").expect("fetch");
        assert_eq!(data, b"{\"ok\":true}");
        assert!(fetcher.fetch("https://example.com/nope").is_err());
    }

    #[test]
    fn mock_download_hashed_matches_sha256() {
        let mut fetcher = MockFetcher::new();
        let bytes = b"contenido de prueba para hash";
        fetcher.insert("https://example.com/file.bin", bytes.to_vec());
        let dest = std::env::temp_dir().join(format!("lpkg-mock-{}.bin", std::process::id()));
        let (size, hash) = fetcher
            .download_hashed("https://example.com/file.bin", &dest)
            .expect("download_hashed");
        assert_eq!(size, bytes.len() as u64);
        let mut hasher = Sha256Engine::new();
        hasher.update(bytes);
        let expected = hasher.finalize();
        assert_eq!(&hash[..], &expected[..]);
        let _ = std::fs::remove_file(&dest);
    }

    #[test]
    fn mock_failure_is_propagated() {
        let mut fetcher = MockFetcher::new();
        fetcher.set_failure("https://example.com/fail", "servidor caido");
        let err = fetcher.fetch("https://example.com/fail").unwrap_err();
        assert!(matches!(err, Error::Http { .. }));
    }

    #[test]
    fn http_fetcher_rejects_non_https() {
        let fetcher = HttpFetcher::new(10, 1024, 5, false);
        for url in [
            "http://example.com/file",
            "ftp://example.com/file",
            "http://localhost/file", // localhost no permitido cuando allow_localhost_http=false
        ] {
            let err = fetcher.fetch(url).unwrap_err();
            assert!(matches!(err, Error::NotHttps { .. }), "{url}");
        }
    }

    #[test]
    fn http_fetcher_allows_localhost_when_enabled() {
        let fetcher = HttpFetcher::new(10, 1024, 5, true);
        for url in [
            "http://localhost/file",
            "http://127.0.0.1/file",
            "http://[::1]/file",
        ] {
            assert!(fetcher.validate_url(url).is_ok(), "{url}");
        }
        // https siempre permitido
        assert!(fetcher.validate_url("https://example.com/file").is_ok());
        // host remoto por http sigue rechazado
        assert!(fetcher
            .validate_url("http://remote.example.com/file")
            .is_err());
    }

    #[test]
    fn extract_host_parses_host() {
        let f = HttpFetcher::new(10, 1024, 5, false);
        assert_eq!(
            f.extract_host("https://example.com:443/path"),
            Some("example.com".to_string())
        );
        assert_eq!(
            f.extract_host("http://127.0.0.1:8080/"),
            Some("127.0.0.1".to_string())
        );
        assert_eq!(f.extract_host("ftp://x"), None);
        assert_eq!(f.extract_host("notaurl"), None);
    }

    #[test]
    fn sha256_deterministic() {
        let data = b"determinismo";
        let mut h1 = Sha256Engine::new();
        h1.update(data);
        let mut h2 = Sha256Engine::new();
        h2.update(data);
        assert_eq!(h1.finalize(), h2.finalize());
    }

    #[test]
    fn sha256_hex_round_trip() {
        let data = b"hola";
        let mut hasher = Sha256Engine::new();
        hasher.update(data);
        let hash = hasher.finalize();
        let hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex.len(), 64);
        assert!(hex.bytes().all(|b| b.is_ascii_hexdigit()));
    }

    #[test]
    fn read_capped_respects_limit() {
        let fetcher = HttpFetcher::new(10, 5, 5, false);
        let data: Vec<u8> = vec![0u8; 100];
        let err = fetcher.read_capped(&data[..], 5).unwrap_err();
        assert!(matches!(err, Error::TooLarge { .. }));
        let ok = fetcher.read_capped(&data[..3], 5).expect("leer <= limite");
        assert_eq!(ok.len(), 3);
    }
}

/// Respuesta de servidor de prueba HTTP minimal (usada en pruebas de
/// integracion del fetcher real contra localhost). No forma parte de la API
/// publica; solo `mod tests` la usa.
#[cfg(test)]
struct TestHttpServer {
    listener: std::net::TcpListener,
    responses: HashMap<String, (u16, Vec<u8>)>,
}

#[cfg(test)]
impl TestHttpServer {
    /// Monta un servidor HTTP/1.1 minimo en un puerto efímero de localhost.
    /// `responses` mapea ruta -> (estado, cuerpo). Atiende UNA peticion y se
    /// detiene al soltarse.
    fn new(responses: HashMap<String, (u16, Vec<u8>)>) -> (Self, u16) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("local_addr").port();
        (
            Self {
                listener,
                responses,
            },
            port,
        )
    }

    /// Atiende una peticion HTTP y devuelve la URL completa solicitada.
    fn handle_one(&self) -> Option<String> {
        let (mut stream, _) = self.listener.accept().ok()?;
        let mut buf = [0u8; 4096];
        let n = stream.read(&mut buf).ok()?;
        let request = String::from_utf8_lossy(&buf[..n]);
        let mut lines = request.lines();
        let first = lines.next()?;
        let parts: Vec<&str> = first.split_whitespace().collect();
        if parts.len() < 2 {
            return None;
        }
        let path = parts[1];
        let (status, body) = self
            .responses
            .get(path)
            .cloned()
            .unwrap_or((404, b"not found".to_vec()));
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let mut out = response.into_bytes();
        out.extend_from_slice(&body);
        let _ = stream.write_all(&out);
        let _ = stream.flush();
        Some(path.to_string())
    }
}

#[cfg(test)]
mod http_integration_tests {
    use super::*;

    #[test]
    fn http_fetcher_against_local_server_success() {
        let mut responses = HashMap::new();
        responses.insert("/data.json".to_string(), (200, b"{\"valor\":42}".to_vec()));
        let (server, port) = TestHttpServer::new(responses);
        let fetcher = HttpFetcher::new(10, 10_000, 5, true);
        let url = format!("http://127.0.0.1:{port}/data.json");
        let _handle = std::thread::spawn(move || {
            server.handle_one();
        });
        let data = fetcher.fetch(&url).expect("fetch localhost");
        assert_eq!(data, b"{\"valor\":42}");
    }

    #[test]
    fn http_fetcher_against_local_server_404() {
        let mut responses = HashMap::new();
        responses.insert("/notfound".to_string(), (404, b"nope".to_vec()));
        let (server, port) = TestHttpServer::new(responses);
        let fetcher = HttpFetcher::new(10, 10_000, 5, true);
        let url = format!("http://127.0.0.1:{port}/notfound");
        let _handle = std::thread::spawn(move || {
            server.handle_one();
        });
        let err = fetcher.fetch(&url).unwrap_err();
        assert!(matches!(err, Error::HttpStatus { status: 404, .. }));
    }

    #[test]
    fn http_fetcher_download_hashed_local() {
        let mut responses = HashMap::new();
        responses.insert("/file.bin".to_string(), (200, b"contenido stream".to_vec()));
        let (server, port) = TestHttpServer::new(responses);
        let fetcher = HttpFetcher::new(10, 10_000, 5, true);
        let url = format!("http://127.0.0.1:{port}/file.bin");
        let dest = std::env::temp_dir().join(format!("lpkg-http-{}.bin", std::process::id()));
        let _h = std::thread::spawn(move || {
            server.handle_one();
        });
        let (size, hash) = fetcher
            .download_hashed(&url, &dest)
            .expect("download_hashed");
        assert_eq!(size, 16);
        let mut expected = Sha256Engine::new();
        expected.update(b"contenido stream");
        assert_eq!(&hash[..], &expected.finalize()[..]);
        let _ = std::fs::remove_file(&dest);
    }

    #[test]
    fn http_fetcher_enforces_max_size() {
        let mut responses = HashMap::new();
        responses.insert("/big.bin".to_string(), (200, vec![9u8; 5000]));
        let (server, port) = TestHttpServer::new(responses);
        let fetcher = HttpFetcher::new(10, 100, 5, true); // limite 100 bytes
        let url = format!("http://127.0.0.1:{port}/big.bin");
        let _h = std::thread::spawn(move || {
            server.handle_one();
        });
        let err = fetcher.fetch(&url).unwrap_err();
        assert!(matches!(err, Error::TooLarge { .. }));
    }
}
