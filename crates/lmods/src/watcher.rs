//! Watcher de archivos para el hot reload de mods.
//!
//! Dos backends detrás de la misma struct [`ModWatcher`]:
//!
//! - [`ModWatcher::spawn`]: event-driven con notify 9 (backend recomendado:
//!   inotify en Android/Linux). Si el backend no puede inicializarse (por
//!   ejemplo, entornos sin inotify), usa el fallback.
//! - [`ModWatcher::spawn_polling`]: fallback portable con `std::thread` +
//!   `mpsc`: escanea el directorio comparando mtimes. Menos preciso (una
//!   ráfaga de escrituras puede producir varias notificaciones), pero
//!   funciona en cualquier plataforma.
//!
//! Ambos colapsan ráfagas en una notificación por mod (debounce), de modo
//! que un solo guardado no dispara una tormenta de reloads. El consumidor
//! (el servidor) decide llamar a [`ModRegistry::reload`](crate::registry::ModRegistry::reload).

use std::collections::{BTreeSet, HashMap};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use notify::event::{EventKind, ModifyKind};
use notify::{RecursiveMode, Watcher as _};

use crate::error::{Error, Result};

/// Ventana de debounce por defecto: un mod se reporta cuando sus archivos
/// llevan este tiempo en silencio.
pub const DEFAULT_DEBOUNCE: Duration = Duration::from_millis(200);

/// Intervalo de escaneo por defecto del watcher de polling.
pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_millis(250);

/// Vigila el directorio de mods y reporta los nombres de los mods que
/// cambiaron.
///
/// Al descartarse, detiene su hilo y espera a que termine (rápido: los
/// hilos duermen en cortes pequeños y consultan el flag de parada).
pub struct ModWatcher {
    rx: Receiver<String>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl ModWatcher {
    /// Watcher event-driven (notify 9: inotify en Android/Linux).
    ///
    /// # Errors
    ///
    /// [`Error::Watcher`] si el backend no puede inicializarse o no puede
    /// vigilar el directorio; en ese caso usa [`ModWatcher::spawn_polling`]
    /// (fallback documentado para entornos sin inotify).
    pub fn spawn(dir: PathBuf) -> Result<Self> {
        let (tx, rx) = mpsc::channel();
        let (notify_tx, notify_rx) = mpsc::channel();
        let mut watcher =
            notify::recommended_watcher(notify_tx).map_err(|error| Error::Watcher {
                path: dir.clone(),
                reason: error.to_string(),
            })?;
        watcher
            .watch(&dir, RecursiveMode::Recursive)
            .map_err(|error| Error::Watcher {
                path: dir.clone(),
                reason: error.to_string(),
            })?;

        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let watch_dir = dir.clone();
        let thread = thread::Builder::new()
            .name("lmods-watcher".into())
            .spawn(move || {
                // El watcher se destruye al salir el hilo (cierra el canal).
                let _watcher = watcher;
                let mut debouncer = Debouncer::new(DEFAULT_DEBOUNCE);
                let mut consumer_gone = false;
                while !consumer_gone {
                    if stop_flag.load(Ordering::Relaxed) {
                        break;
                    }
                    match notify_rx.recv_timeout(Duration::from_millis(50)) {
                        Ok(Ok(event)) => {
                            if is_relevant(&event.kind) {
                                let now = Instant::now();
                                for path in &event.paths {
                                    if let Some(name) = mod_name_for_change(&watch_dir, path) {
                                        debouncer.note(&name, now);
                                    }
                                }
                            }
                        }
                        Ok(Err(error)) => {
                            tracing::warn!(%error, "file watch error");
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                    for name in debouncer.due(Instant::now()) {
                        if tx.send(name).is_err() {
                            consumer_gone = true;
                            break;
                        }
                    }
                }
            })
            .map_err(|error| Error::Io {
                path: dir,
                source: error,
            })?;

        Ok(Self {
            rx,
            stop,
            thread: Some(thread),
        })
    }

    /// Watcher por polling (fallback portable: `std::thread` + `mpsc`).
    ///
    /// Escanea `dir` cada `interval` comparando mtimes de todos los
    /// archivos (ignorando symlinks, a prueba de ciclos). Reporta un mod
    /// cuando alguno de sus archivos cambia, se crea o se borra.
    ///
    /// # Errors
    ///
    /// [`Error::Watcher`] si `dir` no es un directorio; [`Error::Io`] si el
    /// hilo no puede crearse.
    pub fn spawn_polling(dir: PathBuf, interval: Duration) -> Result<Self> {
        if !dir.is_dir() {
            return Err(Error::Watcher {
                path: dir.clone(),
                reason: "not a directory".into(),
            });
        }
        let baseline = scan_mtimes(&dir);

        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let poll_dir = dir.clone();
        let thread = thread::Builder::new()
            .name("lmods-poll".into())
            .spawn(move || {
                let mut snapshot = baseline;
                loop {
                    if sleep_interruptibly(&stop_flag, interval) {
                        break;
                    }
                    let next = scan_mtimes(&poll_dir);
                    let mut changed = BTreeSet::new();
                    for (path, mtime) in &next {
                        if snapshot.get(path) != Some(mtime) {
                            if let Some(name) = mod_name_for_change(&poll_dir, path) {
                                changed.insert(name);
                            }
                        }
                    }
                    for path in snapshot.keys() {
                        if !next.contains_key(path) {
                            if let Some(name) = mod_name_for_change(&poll_dir, path) {
                                changed.insert(name);
                            }
                        }
                    }
                    snapshot = next;
                    for name in changed {
                        if tx.send(name).is_err() {
                            return; // Consumidor desaparecido.
                        }
                    }
                }
            })
            .map_err(|error| Error::Io {
                path: dir,
                source: error,
            })?;

        Ok(Self {
            rx,
            stop,
            thread: Some(thread),
        })
    }

    /// Recepción sin bloqueo: `Some(nombre)` si hay un mod reportado,
    /// `None` si no hay nada pendiente (o el hilo murió).
    pub fn try_recv(&self) -> Option<String> {
        self.rx.try_recv().ok()
    }

    /// Recepción con plazo: `None` si expira el plazo o el hilo murió.
    pub fn recv_timeout(&self, timeout: Duration) -> Option<String> {
        self.rx.recv_timeout(timeout).ok()
    }

    /// Recepción bloqueante hasta el siguiente cambio (o `None` si el hilo
    /// murió).
    pub fn recv(&self) -> Option<String> {
        self.rx.recv().ok()
    }
}

impl Drop for ModWatcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Nombre del mod afectado por un cambio: el primer componente de ruta
/// bajo `dir`. `None` si el cambio es el propio `dir` o algo fuera.
fn mod_name_for_change(dir: &Path, changed: &Path) -> Option<String> {
    let relative = changed.strip_prefix(dir).ok()?;
    match relative.components().next() {
        Some(Component::Normal(name)) => Some(name.to_string_lossy().into_owned()),
        _ => None,
    }
}

/// Si un evento debe disparar un reload: cambios de contenido/estructura.
/// Se ignoran accesos puros y cambios solo de metadatos (`touch`).
fn is_relevant(kind: &EventKind) -> bool {
    matches!(
        kind,
        EventKind::Create(_)
            | EventKind::Remove(_)
            | EventKind::Modify(ModifyKind::Data(_))
            | EventKind::Modify(ModifyKind::Name(_))
            | EventKind::Modify(ModifyKind::Any)
    )
}

/// Snapshot `(ruta, mtime)` de todos los archivos bajo `dir` (recursivo).
///
/// Las symlinks se ignoran (a prueba de ciclos); las entradas ilegibles se
/// saltan con un log (el watcher nunca panifica).
fn scan_mtimes(dir: &Path) -> HashMap<PathBuf, SystemTime> {
    let mut snapshot = HashMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let entries = match std::fs::read_dir(&current) {
            Ok(entries) => entries,
            Err(error) => {
                tracing::debug!(path = %current.display(), %error, "cannot scan directory");
                continue;
            }
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if file_type.is_dir() {
                stack.push(path);
            } else if file_type.is_file() {
                if let Ok(mtime) = entry.metadata().and_then(|m| m.modified()) {
                    snapshot.insert(path, mtime);
                }
            }
        }
    }
    snapshot
}

/// Duerme `interval` en cortes pequeños, abortando antes si `stop` se
/// activa. Devuelve `true` si se fue por parada (el hilo debe terminar).
fn sleep_interruptibly(stop: &AtomicBool, interval: Duration) -> bool {
    const SLICE: Duration = Duration::from_millis(25);
    let mut remaining = interval;
    while remaining > Duration::ZERO {
        if stop.load(Ordering::Relaxed) {
            return true;
        }
        let slice = SLICE.min(remaining);
        thread::sleep(slice);
        remaining = remaining.saturating_sub(slice);
    }
    stop.load(Ordering::Relaxed)
}

/// Colapsa ráfagas de eventos de archivo en una notificación por mod.
///
/// Un mod se reporta cuando sus archivos llevan `window` en silencio y la
/// ráfaga actual aún no se ha reportado. Probable con [`Instant`]
/// sintéticos (ver tests).
#[derive(Debug)]
struct Debouncer {
    window: Duration,
    last_seen: HashMap<String, Instant>,
    last_sent: HashMap<String, Instant>,
}

impl Debouncer {
    fn new(window: Duration) -> Self {
        Self {
            window,
            last_seen: HashMap::new(),
            last_sent: HashMap::new(),
        }
    }

    /// Registra un evento del mod `name` en el instante `now`.
    fn note(&mut self, name: &str, now: Instant) {
        self.last_seen.insert(name.to_string(), now);
    }

    /// Devuelve (ordenado) los mods cuya ráfaga quedó en silencio y aún no
    /// se ha reportado, marcándolos como reportados.
    fn due(&mut self, now: Instant) -> Vec<String> {
        let mut due = Vec::new();
        for (name, seen) in &self.last_seen {
            let quiet = now.saturating_duration_since(*seen) >= self.window;
            let reported = self.last_sent.get(name) == Some(seen);
            if quiet && !reported {
                due.push(name.clone());
                self.last_sent.insert(name.clone(), *seen);
            }
        }
        due.sort();
        due
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mod_name_extraction() {
        let dir = Path::new("/mods");
        assert_eq!(
            mod_name_for_change(dir, Path::new("/mods/demo/init.luau")).as_deref(),
            Some("demo")
        );
        assert_eq!(
            mod_name_for_change(dir, Path::new("/mods/demo/scripts/a/b.luau")).as_deref(),
            Some("demo")
        );
        // El propio directorio vigilado no es un mod.
        assert_eq!(mod_name_for_change(dir, Path::new("/mods")), None);
        // Fora del directorio vigilado.
        assert_eq!(mod_name_for_change(dir, Path::new("/other/x.luau")), None);
    }

    #[test]
    fn debouncer_collapses_bursts() {
        let base = Instant::now();
        let mut debouncer = Debouncer::new(Duration::from_millis(100));

        debouncer.note("m", base);
        assert!(debouncer.due(base).is_empty()); // aún no hay silencio
        assert!(debouncer.due(base + Duration::from_millis(50)).is_empty());
        assert_eq!(
            debouncer.due(base + Duration::from_millis(100)),
            vec!["m".to_string()]
        ); // silencio → se reporta
        assert!(debouncer.due(base + Duration::from_millis(500)).is_empty()); // ráfaga ya reportada

        debouncer.note("m", base + Duration::from_millis(150)); // nueva ráfaga
        assert!(debouncer.due(base + Duration::from_millis(200)).is_empty());
        assert_eq!(
            debouncer.due(base + Duration::from_millis(260)),
            vec!["m".to_string()]
        );
    }

    #[test]
    fn debouncer_orders_mods_deterministically() {
        let base = Instant::now();
        let mut debouncer = Debouncer::new(Duration::ZERO);
        debouncer.note("zeta", base);
        debouncer.note("alpha", base);
        assert_eq!(
            debouncer.due(base),
            vec!["alpha".to_string(), "zeta".to_string()]
        );
    }

    #[test]
    fn relevance_filter() {
        use notify::event::{CreateKind, DataChange, RemoveKind};
        assert!(is_relevant(&EventKind::Create(CreateKind::File)));
        assert!(is_relevant(&EventKind::Remove(RemoveKind::File)));
        assert!(is_relevant(&EventKind::Modify(ModifyKind::Data(
            DataChange::Content
        ))));
        assert!(is_relevant(&EventKind::Modify(ModifyKind::Any)));
        // Accesos y metadatos puros: no interesan.
        use notify::event::{AccessKind, AccessMode, MetadataKind};
        assert!(!is_relevant(&EventKind::Access(AccessKind::Open(
            AccessMode::Read
        ))));
        assert!(!is_relevant(&EventKind::Modify(ModifyKind::Metadata(
            MetadataKind::AccessTime
        ))));
    }

    #[test]
    fn scan_skips_missing_directory() {
        let snapshot = scan_mtimes(Path::new("/nonexistent-lmods-dir"));
        assert!(snapshot.is_empty());
    }
}
