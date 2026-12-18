//! Logger de diagnóstico a archivo en el almacenamiento compartido
//! (`/sdcard/Download/luanti-log.txt`): la app se diagnostica a sí misma
//! cuando el propietario no tiene WiFi/PC para `adb logcat`.
//!
//! # Cómo funciona
//!
//! * [`FileLog`] acumula líneas en memoria (con tope: descarta las más
//!   antiguas si el archivo no se puede escribir) y las vuelca a disco en
//!   [`FileLog::flush`]: en cada milestone, en cada error y de forma
//!   periódica (~[`DEFAULT_FLUSH_INTERVAL`] desde el loop de update, sin
//!   timers externos).
//! * **Rotación simple**: al primer flush de la sesión, si el archivo
//!   existe se renombra a [`PREV_LOG_FILE`] (se conserva UN solo archivo
//!   previo).
//! * **Permisos**: la escritura a `/sdcard/Download` requiere
//!   `MANAGE_EXTERNAL_STORAGE` ("administrar todos los archivos", se
//!   concede una vez en Ajustes → Apps → Luanti → Permisos). Si la
//!   escritura falla, el error se acumula en memoria (campo
//!   `pending_error`) para el siguiente flush y se loguea a logcat (nunca
//!   se paniquea: la política de la app es loguear y degradar).
//! * **Formato** legible desde Termux: `[  1234ms] mensaje` (ms desde la
//!   creación del logger, alineado a 6 columnas).
//! * **Integración con tracing**: cada línea se espeja a logcat con
//!   `tracing::info!` (paranoid-android sigue como estaba; el archivo es
//!   ADICIONAL).
//!
//! # Testeo
//!
//! La lógica (formateo, rotación, retención ante fallos de IO, tope del
//! buffer, flush periódico) es pura y se testea en host con rutas
//! inyectables ([`FileLog::with_paths`]); los tests NUNCA escriben a
//! `/sdcard`.

use std::collections::VecDeque;
use std::fmt::Display;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// Directorio de destino del log (almacenamiento compartido del dispositivo;
/// requiere el permiso `MANAGE_EXTERNAL_STORAGE`).
pub const LOG_DIR: &str = "/sdcard/Download";

/// Archivo de log actual.
pub const LOG_FILE: &str = "/sdcard/Download/luanti-log.txt";

/// Archivo del log previo (rotación: se conserva UNO solo).
pub const PREV_LOG_FILE: &str = "/sdcard/Download/luanti-log-prev.txt";

/// Intervalo del flush periódico (el loop de update lo invoca con
/// [`FileLog::flush_if_due`]; sin timers externos: el flush lo dispara el
/// vsync/`request_redraw`).
pub const DEFAULT_FLUSH_INTERVAL: Duration = Duration::from_secs(2);

/// Tope del buffer en memoria cuando la escritura falla: líneas máximas.
const MAX_BUFFERED_LINES: usize = 4096;

/// Tope del buffer en memoria cuando la escritura falla: bytes máximos.
const MAX_BUFFERED_BYTES: usize = 512 * 1024;

/// Errores del logger de archivo (thiserror, AGENTS.md §3.7).
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Error de IO con el archivo de log (ruta concreta en `path`: permisos
    /// denegados, almacenamiento no disponible, etc.).
    #[error("log I/O error at {path}: {source}")]
    Io {
        /// Ruta que se intentaba escribir.
        path: PathBuf,
        /// Error de IO original.
        #[source]
        source: std::io::Error,
    },
}

/// Formatea una línea de diagnóstico: `[  1234ms] mensaje` (ms desde el
/// arranque del logger, alineado a 6 columnas para que el archivo se lea
/// bien en Termux).
#[must_use]
pub fn format_line(ms: u128, msg: &str) -> String {
    format!("[{ms:>6}ms] {msg}")
}

/// Logger de archivo con buffer en memoria: [`FileLog::log`] encola líneas
/// (espejadas a logcat con `tracing`) y [`FileLog::flush`] las vuelca al
/// archivo de destino (append). Ver el módulo.
pub struct FileLog {
    /// Archivo de destino (append; se crea si falta).
    log_path: PathBuf,
    /// Archivo del log previo (rotación de UN solo archivo).
    prev_path: PathBuf,
    /// Reloj de la sesión (base de los ms de cada línea).
    start: Instant,
    /// Líneas pendientes de escribir (tope: [`MAX_BUFFERED_LINES`] /
    /// [`MAX_BUFFERED_BYTES`]; se descartan las más antiguas).
    lines: VecDeque<String>,
    /// Bytes aproximados en `lines` (para el tope sin recorrer el buffer).
    bytes: usize,
    /// Error de IO del último flush fallido (se reporta en el siguiente
    /// flush exitoso y se loguea a logcat en el fallo).
    pending_error: Option<String>,
    /// Último flush (exitoso o no) — base del flush periódico.
    last_flush: Instant,
    /// Si la rotación ya se intentó en esta sesión (una vez por sesión).
    rotated: bool,
    /// Tope de líneas del buffer (inyactable para tests).
    max_lines: usize,
    /// Tope de bytes del buffer (inyactable para tests).
    max_bytes: usize,
}

impl FileLog {
    /// Logger con las rutas por defecto del dispositivo
    /// ([`LOG_FILE`] / [`PREV_LOG_FILE`]).
    #[must_use]
    pub fn new() -> Self {
        Self::with_paths(LOG_FILE, PREV_LOG_FILE)
    }

    /// Logger con rutas inyectables (tests: NUNCA se escribe a `/sdcard`
    /// desde ahí).
    #[must_use]
    pub fn with_paths(log_path: impl Into<PathBuf>, prev_path: impl Into<PathBuf>) -> Self {
        Self {
            log_path: log_path.into(),
            prev_path: prev_path.into(),
            start: Instant::now(),
            lines: VecDeque::new(),
            bytes: 0,
            pending_error: None,
            last_flush: Instant::now(),
            rotated: false,
            max_lines: MAX_BUFFERED_LINES,
            max_bytes: MAX_BUFFERED_BYTES,
        }
    }

    /// Fija el tope del buffer en memoria (por defecto
    /// [`MAX_BUFFERED_LINES`]/[`MAX_BUFFERED_BYTES`]; los tests usan
    /// topes pequeños para verificar el descarte).
    pub fn with_capacity(&mut self, max_lines: usize, max_bytes: usize) {
        self.max_lines = max_lines.max(1);
        self.max_bytes = max_bytes.max(1);
        self.trim();
    }

    /// Ms transcurridos desde la creación del logger (base del timestamp
    /// de cada línea).
    #[must_use]
    pub fn elapsed_ms(&self) -> u128 {
        self.start.elapsed().as_millis()
    }

    /// Líneas en el buffer pendiente de escribir.
    #[must_use]
    pub fn buffered(&self) -> usize {
        self.lines.len()
    }

    /// Error de IO del último flush fallido (si lo hay), ya formateado con
    /// la ruta.
    #[must_use]
    pub fn pending_error(&self) -> Option<&str> {
        self.pending_error.as_deref()
    }

    /// Registra una línea de diagnóstico: la encola (con timestamp, tope de
    /// buffer) Y la espeja a logcat (`tracing::info!`; paranoid-android
    /// sigue como estaba — el archivo es adicional).
    pub fn log(&mut self, msg: impl Display) {
        let line = format_line(self.elapsed_ms(), &msg.to_string());
        tracing::info!("{line}");
        self.push_line(line);
    }

    /// Vuelca el buffer al archivo (append). En el PRIMER flush de la
    /// sesión rota el archivo existente a `prev_path` (un solo previo). Si
    /// la escritura falla: conserva las líneas para el siguiente flush,
    /// acumula el error en `pending_error` y lo loguea a logcat (nunca
    /// paniquea).
    ///
    /// # Errors
    ///
    /// [`Error::Io`] si abrir/escribir el archivo falla (permisos,
    /// almacenamiento ausente); el buffer sobrevive para reintentar.
    pub fn flush(&mut self) -> Result<(), Error> {
        if !self.rotated {
            self.rotated = true;
            self.rotate();
        }
        if self.lines.is_empty() && self.pending_error.is_none() {
            self.last_flush = Instant::now();
            return Ok(());
        }
        let mut content = String::new();
        if let Some(err) = self.pending_error.take() {
            content.push_str(&format_line(
                self.elapsed_ms(),
                &format!("note: el flush anterior falló: {err}"),
            ));
            content.push('\n');
        }
        for line in &self.lines {
            content.push_str(line);
            content.push('\n');
        }
        self.write_file(&content)
    }

    /// Flush periódico sin timers externos: vuelca el buffer si desde el
    /// último flush pasó al menos `interval` (lo invoca el loop de update
    /// con [`DEFAULT_FLUSH_INTERVAL`]). El error de un flush fallido no se
    /// propaga (ya quedó logueado y el buffer intacto para reintentar).
    pub fn flush_if_due(&mut self, interval: Duration) {
        if self.last_flush.elapsed() >= interval {
            // Marcar el intento ANTES: si falla, el siguiente reintento
            // espera el intervalo completo (no martilla IO cada frame).
            self.last_flush = Instant::now();
            let _ = self.flush();
        }
    }

    /// Encola una línea ya formateada respetando el tope del buffer
    /// (descarta las más antiguas: si el archivo no se puede escribir, la
    /// memoria no crece sin cota).
    fn push_line(&mut self, line: String) {
        self.bytes = self.bytes.saturating_add(line.len());
        self.lines.push_back(line);
        self.trim();
    }

    /// Descarta líneas antiguas hasta respetar `max_lines`/`max_bytes`.
    fn trim(&mut self) {
        while self.lines.len() > self.max_lines || self.bytes > self.max_bytes {
            match self.lines.pop_front() {
                Some(dropped) => self.bytes = self.bytes.saturating_sub(dropped.len()),
                None => break,
            }
        }
    }

    /// Rota el archivo existente a `prev_path` (se conserva UN solo
    /// previo). Un fallo de rename NO bloquea la escritura: se anota como
    /// error pendiente y se continua con append al archivo actual.
    fn rotate(&mut self) {
        if !Path::new(&self.log_path).exists() {
            return;
        }
        if let Err(err) = fs::rename(&self.log_path, &self.prev_path) {
            let detail = format!(
                "no se pudo rotar {} -> {}: {err}",
                self.log_path.display(),
                self.prev_path.display()
            );
            self.pending_error = Some(detail.clone());
            tracing::error!("{detail}");
        }
    }

    /// Escribe `content` (append) en el archivo; al éxito limpia el buffer.
    fn write_file(&mut self, content: &str) -> Result<(), Error> {
        let mut file = match OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.log_path)
        {
            Ok(file) => file,
            Err(err) => return self.record_error(err),
        };
        match file.write_all(content.as_bytes()) {
            Ok(()) => {
                self.lines.clear();
                self.bytes = 0;
                self.last_flush = Instant::now();
                Ok(())
            }
            Err(err) => self.record_error(err),
        }
    }

    /// Registra un fallo de IO: error pendiente + logcat + `Err` devuelto.
    fn record_error(&mut self, err: std::io::Error) -> Result<(), Error> {
        let detail = format!("{}: {err}", self.log_path.display());
        self.pending_error = Some(detail.clone());
        tracing::error!("file log write failed: {detail}");
        Err(Error::Io {
            path: self.log_path.clone(),
            source: err,
        })
    }
}

impl Default for FileLog {
    /// [`FileLog::new`].
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// Logger global del proceso (singleton)
// ---------------------------------------------------------------------------

static GLOBAL: OnceLock<Mutex<FileLog>> = OnceLock::new();

/// Bloquea el logger global (inicializándolo con las rutas del dispositivo
/// la primera vez). Recupera el poisoning: el logger nunca paniquea a
/// propósito; si otro código paniqueó con el lock tomado, se continúa con el
/// estado tal cual en vez de propagar el pánico.
fn lock() -> MutexGuard<'static, FileLog> {
    GLOBAL
        .get_or_init(|| Mutex::new(FileLog::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Registra una línea de diagnóstico en el archivo del dispositivo (y la
/// espeja a logcat). Inicializa el logger global bajo demanda.
pub fn log(msg: impl Display) {
    lock().log(msg);
}

/// Vuelca YA el buffer del logger global al archivo (milestones y errores).
pub fn flush() {
    let _ = lock().flush();
}

/// Flush periódico del logger global (lo invoca el loop de update; ver
/// [`FileLog::flush_if_due`]).
pub fn flush_if_due(interval: Duration) {
    lock().flush_if_due(interval);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Directorio temporal único por test (`std::env::temp_dir()` + id de
    /// proceso + contador; sin crate `tempfile`, mismo patrón que
    /// `lpersist`). Se limpia al soltar.
    struct TempDir {
        dir: PathBuf,
    }

    impl TempDir {
        fn new(tag: &str) -> Self {
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir()
                .join(format!("landroid-diag-{tag}-{}-{n}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("crear dir temporal");
            Self { dir }
        }

        fn path(&self, name: &str) -> PathBuf {
            self.dir.join(name)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn read(path: &Path) -> String {
        fs::read_to_string(path).unwrap_or_default()
    }

    #[test]
    fn format_line_pads_milliseconds() {
        assert_eq!(format_line(1234, "bootstrap ok"), "[  1234ms] bootstrap ok");
        assert_eq!(format_line(0, "x"), "[     0ms] x");
        // Ms grandes: el ancho crece (no se trunca).
        assert_eq!(format_line(123_456, "x"), "[123456ms] x");
    }

    #[test]
    fn flush_writes_timestamped_lines_in_order() {
        let tmp = TempDir::new("write");
        let log_path = tmp.path("luanti-log.txt");
        let mut log = FileLog::with_paths(&log_path, tmp.path("prev.txt"));
        log.log("primera");
        log.log("segunda");
        assert_eq!(log.buffered(), 2);
        log.flush().unwrap();
        assert_eq!(log.buffered(), 0);
        let content = read(&log_path);
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].ends_with("ms] primera"), "{}", lines[0]);
        assert!(lines[0].starts_with('['), "{}", lines[0]);
        assert!(lines[1].ends_with("ms] segunda"), "{}", lines[1]);
    }

    #[test]
    fn flush_rotates_previous_file_once() {
        let tmp = TempDir::new("rotate");
        let log_path = tmp.path("luanti-log.txt");
        let prev_path = tmp.path("luanti-log-prev.txt");
        // Sesión 1: archivo viejo que debe rotar.
        fs::write(&log_path, "old session\n").unwrap();
        let mut first = FileLog::with_paths(&log_path, &prev_path);
        first.log("session one");
        first.flush().unwrap();
        assert_eq!(read(&prev_path), "old session\n");
        assert!(read(&log_path).ends_with("ms] session one\n"));
        // Sesión 2: el log de la sesión 1 pasa a prev (se sobrescribe el
        // único archivo previo).
        let mut second = FileLog::with_paths(&log_path, &prev_path);
        second.log("session two");
        second.flush().unwrap();
        assert!(read(&prev_path).ends_with("ms] session one\n"));
        assert!(read(&log_path).ends_with("ms] session two\n"));
    }

    #[test]
    fn flush_failure_keeps_lines_and_records_error() {
        let tmp = TempDir::new("fail");
        // Ruta con el directorio PADRE ausente: abrir en append falla con
        // ENOENT (determinista, sin depender de permisos del runner).
        let log_path = tmp.path("no-dir").join("luanti-log.txt");
        let mut log = FileLog::with_paths(&log_path, tmp.path("prev.txt"));
        log.log("linea retenida");
        let err = log.flush().unwrap_err();
        assert!(matches!(err, Error::Io { .. }), "{err:?}");
        // Las líneas sobreviven para reintentar y el error queda acumulado.
        assert_eq!(log.buffered(), 1);
        assert!(log.pending_error().is_some());
    }

    #[test]
    fn failed_flush_is_reported_in_next_successful_one() {
        let tmp = TempDir::new("recover");
        let log_path = tmp.path("no-dir").join("luanti-log.txt");
        let mut log = FileLog::with_paths(&log_path, tmp.path("prev.txt"));
        log.log("a");
        assert!(log.flush().is_err());
        // Se repara la ruta (aparece el directorio padre) y se reintenta.
        fs::create_dir_all(log_path.parent().expect("ruta con padre")).unwrap();
        log.flush().unwrap();
        let content = read(&log_path);
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 2, "{content}");
        assert!(lines[0].contains("el flush anterior falló"), "{content}");
        assert!(lines[1].ends_with("ms] a"), "{content}");
        assert!(log.pending_error().is_none());
    }

    #[test]
    fn buffer_evicts_oldest_lines_beyond_capacity() {
        let tmp = TempDir::new("cap");
        let log_path = tmp.path("luanti-log.txt");
        let mut log = FileLog::with_paths(&log_path, tmp.path("prev.txt"));
        log.with_capacity(2, 1024);
        log.log("uno");
        log.log("dos");
        log.log("tres");
        assert_eq!(log.buffered(), 2);
        log.flush().unwrap();
        let content = read(&log_path);
        assert!(!content.contains("uno"), "{content}");
        assert!(
            content.contains("dos") && content.contains("tres"),
            "{content}"
        );
    }

    #[test]
    fn flush_if_due_respects_interval() {
        let tmp = TempDir::new("due");
        let log_path = tmp.path("luanti-log.txt");
        // Intervalo cubierto: vuelca.
        let mut log = FileLog::with_paths(&log_path, tmp.path("prev.txt"));
        log.log("x");
        log.flush_if_due(Duration::ZERO);
        assert!(log_path.exists());
        // Intervalo enorme: no vuelca (el archivo no se crea).
        let other = tmp.path("other.txt");
        let mut log = FileLog::with_paths(&other, tmp.path("prev2.txt"));
        log.log("y");
        log.flush_if_due(Duration::from_secs(3600));
        assert!(!other.exists());
        assert_eq!(log.buffered(), 1);
    }

    #[test]
    fn empty_flush_creates_no_file() {
        let tmp = TempDir::new("empty");
        let log_path = tmp.path("luanti-log.txt");
        let mut log = FileLog::with_paths(&log_path, tmp.path("prev.txt"));
        log.flush().unwrap();
        assert!(!log_path.exists());
    }
}
