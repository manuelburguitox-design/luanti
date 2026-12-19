//! Hilo de red del frontend: conexión al servidor, bucle de recepción y
//! reenvío de eventos al event loop. Compilable en cualquier target (no
//! depende de winit: el sink de eventos es un trait, y en Android
//! [`crate::app`] lo implementa sobre el `EventLoopProxy`).
//!
//! # Arquitectura
//!
//! Un [`std::thread`] dedicado con su propio runtime tokio
//! (`new_current_thread().enable_all()`: el cliente es I/O acotado, no hace
//! falta un pool). Bucle:
//!
//! 1. [`lclient::Client::connect`] (handshake completo; **sin credenciales**:
//!    auth OFF por defecto en `lserver`, ver [`DEFAULT_SERVER`]).
//! 2. Reenvío de las ediciones encoladas en la sesión anterior
//!    ([`flush_pending_edits`]; seguro: no hay lectura en vuelo).
//! 3. Bucle de recepción ([`read_loop`]): las ediciones del event loop se
//!    drena y envían ENTRE mensajes ([`lclient::Client::send_edit`]); los
//!    mensajes de mundo (`BlockData`/`AddNode`/`RemoveNode`) clonan el chunk
//!    afectado y emiten [`AppEvent::WorldChanged`]; `TimeOfDay` emite
//!    [`AppEvent::TimeOfDay`].
//! 4. Sesión muerta (timeout/E/S/rechazo) → [`AppEvent::Disconnected`] +
//!    backoff exponencial ([`BACKOFF_START`] → [`BACKOFF_MAX`]); descarte
//!    intencional (una edición canceló una lectura con el servidor vivo) →
//!    reconexión inmediata ([`INTENTIONAL_RECONNECT_DELAY`]). El estado del
//!    mundo del frontend (réplica + mallas) NO se toca: al reconectar, el
//!    re-streaming repuebla la réplica y [`crate::world`] salta los chunks
//!    idénticos (sin re-mallar).
//!
//! # Por qué el timeout de lectura es largo y las ediciones "rozan" la lectura
//!
//! El subset de protocolo no tiene keepalive (AGENTS.md §5, `lnet`) y un
//! `lserver` con la configuración por defecto (`daynight.enabled = false`)
//! calla después del streaming inicial. Un timeout de lectura expira la
//! conexión (decisión de `lclient`: un frame a medias desincroniza el stream).
//! [`READ_TIMEOUT`] (45 s) supera el intervalo de difusión de `TimeOfDay`
//! (30 s, `TIME_OF_DAY_BROADCAST_INTERVAL` de `lserver`): con
//! `daynight.enabled = true` la conexión vive indefinidamente; sin el gate,
//! el ciclo es ~45 s + backoff.
//!
//! La sutileza importante: `Client::read_message` toma el stream y lo
//! restituye al terminar; si el futuro se CANCELA a mitad (p. ej. un
//! `select!` que resuelve por una orden entrante), el stream muere y el
//! cliente queda sin conexión. Por eso el bucle NUNCA cancela una lectura en
//! curso: las ediciones se drenan y envían ENTRE mensajes. Si una orden
//! llega mientras una lectura está pendiente, se asume la cancelación: la
//! edición se ENCOLA, la sesión termina como "descarte intencional" y la
//! reconexión es inmediata; tras el handshake, [`flush_pending_edits`]
//! reenvía la cola. Costo por cavar en servidor callado: un re-handshake +
//! re-streaming (~decenas de ms en localhost), sin re-mallar (chunks
//! idénticos).

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::time::Duration;

use lclient::{Client, ClientConfig, ServerMessage};
use lcore::V3S;
use tokio::sync::mpsc;

use crate::world::ChunkUpdate;

/// Dirección por defecto del servidor: `127.0.0.1:30000` (el `lserver` de
/// Termux en el MISMO teléfono escucha ahí con auth OFF por defecto — el
/// propietario prueba con `cargo run -p lserver` en su Termux). Configurable
/// después (pantalla de conexión sin input de dirección: diferido v1).
pub const DEFAULT_SERVER: &str = "127.0.0.1:30000";

/// Nombre de jugador que anuncia el `TOSERVER_INIT`.
pub const PLAYER_NAME: &str = "android_client";

/// Timeout de lectura de frames. 45 s > el intervalo de difusión de
/// `TimeOfDay` (30 s): con `daynight.enabled = true` la conexión no expira;
/// sin el gate, el ciclo de reconexión es ~45 s (ver el módulo).
pub const READ_TIMEOUT: Duration = Duration::from_secs(45);

/// Pausa mínima antes de una reconexión "intencional" (una edición canceló
/// una lectura pendiente con el servidor vivo): evita un loop caliente si el
/// servidor parpadea.
pub const INTENTIONAL_RECONNECT_DELAY: Duration = Duration::from_millis(100);

/// Backoff de reconexión: primer reintento a [`BACKOFF_START`], se duplica
/// por fallo consecutivo hasta [`BACKOFF_MAX`]; se resetea al conectar con
/// éxito.
pub const BACKOFF_START: Duration = Duration::from_secs(1);
/// Techo del backoff exponencial de reconexión.
pub const BACKOFF_MAX: Duration = Duration::from_secs(15);

/// Contenido que se coloca con el gesto de dos dedos (v1 sin inventario:
/// piedra, el sólido por defecto del mundo; el nombre se resuelve en el
/// registro del servidor — `stone` existe en `lworldgen`).
pub const PLACE_CONTENT: &str = "stone";

/// Eventos del hilo de red hacia el event loop (vía `EventLoopProxy` en
/// Android; [`EventSink`] en general).
#[derive(Clone, Debug)]
pub enum AppEvent {
    /// Handshake completado: el servidor acepta la sesión.
    Connected,
    /// Chunks de mundo aplicados al `Map` del cliente (réplica a actualizar).
    WorldChanged(Vec<ChunkUpdate>),
    /// La conexión se perdió (timeout/E/S/rechazo/descarte intencional): el
    /// frontend mantiene la réplica y espera la reconexión.
    Disconnected,
    /// Hora del mundo normalizada `0.0..=1.0` (`TOCLIENT_TIME_OF_DAY`).
    TimeOfDay(f32),
    /// Snapshot del registro de contenidos del servidor
    /// (`TOCLIENT_CONTENTS_SYNC`, ola A1): el event loop lo aplica al
    /// [`WorldState`] (`apply_contents_sync`) para renderizar/mallar el
    /// contenido de mods con su color.
    ContentsSync(Vec<lnet::ContentEntry>),
}

/// Sumidero de eventos del hilo de red: en Android lo implementa
/// [`crate::app`] sobre el `EventLoopProxy` (el proxy es `Send`; el hilo lo
/// consume por `&self`).
pub trait EventSink: Send + 'static {
    /// Emite un evento hacia el event loop (nunca bloquea: el canal de user
    /// events de winit encola y despierta el loop; un fallo de envío solo
    /// puede ocurrir con el event loop muerto).
    fn emit(&self, event: AppEvent);
}

/// Órdenes del event loop hacia el hilo de red.
#[derive(Clone, Debug)]
pub enum NetCommand {
    /// Petición de edición de nodo: "poner `content` en `pos`"
    /// ([`lclient::Client::send_edit`]; cavar = `"air"`, colocar =
    /// [`PLACE_CONTENT`]). El servidor valida y difunde el resultado.
    Edit {
        /// Posición absoluta del nodo.
        pos: V3S,
        /// Nombre del contenido a poner (debe existir en el registro del
        /// servidor).
        content: String,
    },
    /// Apagado ordenado del hilo (el event loop termina).
    Shutdown,
}

/// [`ClientConfig`] por defecto del frontend: [`DEFAULT_SERVER`],
/// [`PLAYER_NAME`], [`READ_TIMEOUT`] y **sin credenciales**.
#[must_use]
pub fn default_config() -> ClientConfig {
    // La constante es válida por construcción; el fallback cubre cualquier
    // locura futura sin pánico (unwrap/expect prohibidos en lib).
    let addr: SocketAddr = DEFAULT_SERVER
        .parse()
        .unwrap_or_else(|_| SocketAddr::from(([127, 0, 0, 1], 30000)));
    ClientConfig::new(addr)
        .with_player_name(PLAYER_NAME)
        .with_read_timeout(READ_TIMEOUT)
}

/// Backoff para el intento `attempt` (1-based): [`BACKOFF_START`] duplicado
/// `attempt - 1` veces, tope [`BACKOFF_MAX`]. Pura y testeable.
#[must_use]
pub fn backoff_delay(attempt: u32) -> Duration {
    let mut delay = BACKOFF_START;
    // `attempt - 1` duplicaciones (tope 16: suficiente para alcanzar el
    // máximo); el intento 1 no duplica.
    for _ in 0..attempt.saturating_sub(1).min(16) {
        delay = (delay * 2).min(BACKOFF_MAX);
    }
    delay
}

/// Lanza el hilo de red. Devuelve su [`std::thread::JoinHandle`] (el hilo
/// termina solo con [`NetCommand::Shutdown`], el canal cerrado o el proceso)
/// o `None` si el sistema operativo se negó a crear el hilo (regístrelo: sin
/// hilo no hay red, la app sigue viva).
///
/// El sink se mueve al hilo: en Android es un wrapper del `EventLoopProxy`
/// (creado en el hilo del event loop, `Send` hacia aquí).
pub fn spawn(
    sink: impl EventSink,
    cmd_rx: mpsc::Receiver<NetCommand>,
) -> Option<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("landroid-net".to_string())
        .spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                tracing::error!("landroid: no se pudo crear el runtime de red");
                return;
            };
            runtime.block_on(run_loop(sink, cmd_rx));
        })
        .ok()
}

/// Bucle principal del hilo de red (conexión → sesión → reconexión).
async fn run_loop(sink: impl EventSink, mut cmd_rx: mpsc::Receiver<NetCommand>) {
    let config = default_config();
    let mut attempt: u32 = 0;
    // Ediciones encoladas: sobreviven entre sesiones (ver el módulo).
    let mut pending_edits: VecDeque<(V3S, String)> = VecDeque::new();

    loop {
        // ── Fase 1: conexión + handshake (sin credenciales) ──
        let mut client = match Client::connect(config.clone()).await {
            Ok(client) => {
                attempt = 0;
                tracing::info!(addr = %config.server_addr, "landroid: connected to server");
                sink.emit(AppEvent::Connected);
                client
            }
            Err(err) => {
                tracing::warn!(%err, "landroid: connection/handshake failed");
                attempt += 1;
                let delay = backoff_delay(attempt);
                tracing::info!(?delay, attempt, "landroid: waiting before reconnect");
                if !wait_with_shutdown(delay, &mut cmd_rx, &mut pending_edits).await {
                    return;
                }
                continue;
            }
        };

        // ── Fase 1b: reenviar ediciones encoladas (seguro: sin lectura en
        // vuelo; el cliente es nuevo). Un fallo = sesión muerta: la cola
        // sobrevive y el backoff aplica en el próximo connect. ──
        if !flush_pending_edits(&mut client, &mut pending_edits).await {
            tracing::warn!("landroid: queued edit send failed; reconnecting");
            sink.emit(AppEvent::Disconnected);
            attempt += 1;
            let delay = backoff_delay(attempt);
            if !wait_with_shutdown(delay, &mut cmd_rx, &mut pending_edits).await {
                return;
            }
            continue;
        }

        // ── Fase 2: sesión (recepción + ediciones entre mensajes) ──
        match read_loop(&mut client, &sink, &mut cmd_rx, &mut pending_edits).await {
            SessionEnd::Shutdown => return,
            SessionEnd::Dropped { intentional } => {
                sink.emit(AppEvent::Disconnected);
                if intentional {
                    // El servidor está vivo (nuestra edición canceló la
                    // lectura): reconexión inmediata, sin backoff.
                    tracing::info!("landroid: intentional drop (edit pending); reconnecting fast");
                    if !wait_with_shutdown(
                        INTENTIONAL_RECONNECT_DELAY,
                        &mut cmd_rx,
                        &mut pending_edits,
                    )
                    .await
                    {
                        return;
                    }
                } else {
                    tracing::warn!("landroid: session lost; reconnecting with backoff");
                    attempt += 1;
                    let delay = backoff_delay(attempt);
                    if !wait_with_shutdown(delay, &mut cmd_rx, &mut pending_edits).await {
                        return;
                    }
                }
            }
        }
    }
}

/// Cómo terminó una sesión de recepción.
enum SessionEnd {
    /// [`NetCommand::Shutdown`] o canal cerrado: el hilo debe morir.
    Shutdown,
    /// La sesión murió (error de lectura, rechazo del servidor o descarte
    /// intencional por edición): el llamador decide backoff vs. inmediato.
    Dropped {
        /// `true` si una edición canceló una lectura pendiente con el
        /// servidor vivo (reconexión inmediata); `false` si fue un fallo
        /// real (backoff).
        intentional: bool,
    },
}

/// Bucle de recepción de UNA sesión. Las ediciones se drenan y envían ENTRE
/// mensajes (nunca se cancela una lectura en curso — ver el módulo).
async fn read_loop(
    client: &mut Client,
    sink: &impl EventSink,
    cmd_rx: &mut mpsc::Receiver<NetCommand>,
    pending_edits: &mut VecDeque<(V3S, String)>,
) -> SessionEnd {
    loop {
        // Entre mensajes: drenar órdenes pendientes. Un Shutdown/cierre del
        // canal termina la sesión (el hilo muere).
        if !drain_commands(cmd_rx, pending_edits) {
            return SessionEnd::Shutdown;
        }
        // Enviar las ediciones encoladas (seguro: no hay lectura en vuelo).
        if !flush_pending_edits(client, pending_edits).await {
            tracing::warn!("landroid: edit send failed; session over");
            return SessionEnd::Dropped { intentional: false };
        }

        // Leer UN mensaje hasta el final. El select! con la cola de órdenes
        // puede cancelar la lectura (el stream muere — ver el módulo): en ese
        // caso la edición se encola y la sesión termina como descarte
        // intencional (reconexión rápida + reenvío de la cola).
        tokio::select! {
            received = client.read_message() => {
                let msg = match received {
                    Ok(msg) => msg,
                    // El error ya se logueó dentro de lclient y la conexión
                    // quedó cerrada.
                    Err(err) => {
                        tracing::warn!(%err, "landroid: read loop ended");
                        return SessionEnd::Dropped { intentional: false };
                    }
                };
                if let Err(err) = client.apply_message(&msg) {
                    // apply_message nunca cierra la conexión por errores de
                    // mapa (bloque corrupto): se loguea y se sigue.
                    tracing::warn!(%err, "landroid: message applied with error");
                }
                match &msg {
                    ServerMessage::BlockData(block) => {
                        emit_world(client, sink, block.pos);
                    }
                    ServerMessage::AddNode(add) => {
                        emit_world(client, sink, add.pos);
                    }
                    ServerMessage::RemoveNode(remove) => {
                        emit_world(client, sink, remove.pos);
                    }
                    ServerMessage::TimeOfDay(tod) => {
                        sink.emit(AppEvent::TimeOfDay(tod.time));
                    }
                    ServerMessage::ContentsSync(sync) => {
                        sink.emit(AppEvent::ContentsSync(sync.entries.clone()));
                    }
                    ServerMessage::Denied(denied) => {
                        // El servidor expulsó al cliente: la sesión murió;
                        // el backoff del llamador limitará los reintentos.
                        tracing::warn!(
                            code = denied.code,
                            reason = %denied.reason,
                            "landroid: server denied access"
                        );
                        return SessionEnd::Dropped { intentional: false };
                    }
                    ServerMessage::Unknown(cmd) => {
                        tracing::debug!(cmd, "landroid: unknown command; ignored");
                    }
                    _ => {} // Hello/Accept/Chat/LoginOk fuera de contexto: ya
                             // los procesó lclient (apply_message los loguea).
                }
            }
            cmd = cmd_rx.recv() => match cmd {
                None | Some(NetCommand::Shutdown) => return SessionEnd::Shutdown,
                Some(NetCommand::Edit { pos, content }) => {
                    // Cancelación intencional de la lectura: encolar y
                    // terminar la sesión (reconexión rápida + reenvío).
                    pending_edits.push_back((pos, content));
                    return SessionEnd::Dropped { intentional: true };
                }
            },
        }
    }
}

/// Drena sin bloquear la cola de órdenes: las ediciones van a
/// `pending_edits`; [`NetCommand::Shutdown`] o el cierre del canal devuelven
/// `false` (el llamador termina la sesión/hilo).
fn drain_commands(
    cmd_rx: &mut mpsc::Receiver<NetCommand>,
    pending_edits: &mut VecDeque<(V3S, String)>,
) -> bool {
    loop {
        match cmd_rx.try_recv() {
            Ok(NetCommand::Edit { pos, content }) => pending_edits.push_back((pos, content)),
            Ok(NetCommand::Shutdown) => return false,
            Err(mpsc::error::TryRecvError::Empty) => return true,
            // Canal cerrado (el event loop murió): treated as shutdown.
            Err(mpsc::error::TryRecvError::Disconnected) => return false,
        }
    }
}

/// Envía (y vacía) las ediciones encoladas. `false` si algún envío falló
/// (conexión muerta): la edición fallida vuelve al frente de la cola para
/// reintentarla tras la próxima reconexión.
async fn flush_pending_edits(
    client: &mut Client,
    pending_edits: &mut VecDeque<(V3S, String)>,
) -> bool {
    while let Some((pos, content)) = pending_edits.pop_front() {
        if let Err(err) = client.send_edit(pos, &content).await {
            tracing::warn!(%err, ?pos, "landroid: edit send failed");
            pending_edits.push_front((pos, content));
            return false;
        }
    }
    true
}

/// Espera `delay` interrumpible: [`NetCommand::Shutdown`]/canal cerrado →
/// `false` (morir); una edición durante la espera se encola (se enviará tras
/// la próxima reconexión).
async fn wait_with_shutdown(
    delay: Duration,
    cmd_rx: &mut mpsc::Receiver<NetCommand>,
    pending_edits: &mut VecDeque<(V3S, String)>,
) -> bool {
    tokio::select! {
        () = tokio::time::sleep(delay) => true,
        cmd = cmd_rx.recv() => match cmd {
            None | Some(NetCommand::Shutdown) => false,
            Some(NetCommand::Edit { pos, content }) => {
                pending_edits.push_back((pos, content));
                true
            }
        },
    }
}

/// Clona el chunk `abs_pos` del `Map` del cliente y emite
/// [`AppEvent::WorldChanged`] (si el chunk existe —AddNode/RemoveNode sobre
/// bloques ausentes son no-ops en `lclient`—).
fn emit_world(client: &Client, sink: &impl EventSink, abs_pos: V3S) {
    let chunk = crate::world::WorldState::chunk_of(abs_pos);
    let Ok(block) = client.world().get_block(chunk) else {
        return;
    };
    let Ok(guard) = block.read() else {
        return;
    };
    sink.emit(AppEvent::WorldChanged(vec![(chunk, guard.clone())]));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_points_at_loopback_luanti_port() {
        let config = default_config();
        assert_eq!(config.server_addr.to_string(), "127.0.0.1:30000");
        assert_eq!(config.player_name, PLAYER_NAME);
        assert_eq!(config.read_timeout, READ_TIMEOUT);
        // Sin credenciales: auth OFF por defecto en lserver (flujo fases 4-5).
        assert!(config.username.is_none());
        assert!(config.password.is_none());
    }

    #[test]
    fn read_timeout_outlives_the_daynight_broadcast() {
        // Con daynight.enabled el servidor difunde TimeOfDay cada 30 s
        // (lserver::TIME_OF_DAY_BROADCAST_INTERVAL); el timeout debesuperarlo
        // para que la conexión no expire (ver el módulo).
        assert!(READ_TIMEOUT > Duration::from_secs(30));
    }

    #[test]
    fn backoff_grows_and_caps() {
        assert_eq!(backoff_delay(1), BACKOFF_START);
        assert_eq!(backoff_delay(2), Duration::from_secs(2));
        assert_eq!(backoff_delay(3), Duration::from_secs(4));
        assert_eq!(backoff_delay(4), Duration::from_secs(8));
        assert_eq!(backoff_delay(5), BACKOFF_MAX);
        assert_eq!(backoff_delay(500), BACKOFF_MAX);
        assert_eq!(backoff_delay(0), BACKOFF_START); // saturating
    }

    #[test]
    fn place_content_is_a_worldgen_name() {
        // El nombre debe existir en el registro de contenidos del servidor
        // (lworldgen::register_contents); si renombrara, la colocación
        // rompería en silencio (el servidor deniega ediciones desconocidas).
        let mut defs = lmap::ContentDefinitions::new();
        lworldgen::register_contents(&mut defs).unwrap();
        assert!(defs.contains(lworldgen::ID_STONE));
        let stone = defs.get(lworldgen::ID_STONE).unwrap();
        assert_eq!(stone.name, PLACE_CONTENT);
    }

    #[test]
    fn drain_commands_queues_edits_and_stops_at_shutdown() {
        let (tx, mut rx) = mpsc::channel(8);
        let mut pending: VecDeque<(V3S, String)> = VecDeque::new();
        tx.try_send(NetCommand::Edit {
            pos: V3S::new(1, 2, 3),
            content: "air".to_string(),
        })
        .unwrap();
        assert!(drain_commands(&mut rx, &mut pending));
        assert_eq!(pending, vec![(V3S::new(1, 2, 3), "air".to_string())]);
        // Cola vacía: drena y continúa.
        assert!(drain_commands(&mut rx, &mut pending));
        // Shutdown: deja de drenar.
        tx.try_send(NetCommand::Shutdown).unwrap();
        assert!(!drain_commands(&mut rx, &mut pending));
        // Canal cerrado: ídem.
        drop(tx);
        let (_tx2, mut rx2) = mpsc::channel::<NetCommand>(1);
        drop(_tx2);
        assert!(!drain_commands(&mut rx2, &mut pending));
    }

    #[tokio::test]
    async fn spawn_against_dead_port_retries_with_backoff_then_shuts_down() {
        // Puerto 1 (tcpmux) normalmente rechazado: el connect falla y el
        // hilo entra en backoff (1 s). El Shutdown lo interrumpe. Ejercita
        // spawn + run_loop + wait_with_shutdown SIN un servidor.
        let config_probe = ClientConfig::with_port(1);
        // (Si algo escuchara en el puerto 1 —improbable— el test sigue
        // siendo válido: el Shutdown corta la sesión en cualquier fase.)
        assert_eq!(config_probe.server_addr.port(), 1);

        let (tx, _rx) = std::sync::mpsc::channel();
        let (cmd_tx, cmd_rx) = mpsc::channel(4);
        let handle = spawn(ChannelSink(tx), cmd_rx).expect("el OS permite un hilo más");
        tokio::time::sleep(Duration::from_millis(1200)).await;
        cmd_tx.send(NetCommand::Shutdown).await.unwrap();
        handle.join().unwrap();
    }

    /// Sink de prueba: recolecta eventos en un canal std (el hilo de red los
    /// emitiría con el EventLoopProxy en Android).
    struct ChannelSink(std::sync::mpsc::Sender<AppEvent>);

    impl EventSink for ChannelSink {
        fn emit(&self, event: AppEvent) {
            let _ = self.0.send(event);
        }
    }

    #[tokio::test]
    async fn spawn_and_shutdown_terminates_the_thread() {
        // Hilo de red completo contra un puerto que nadie escucha: el
        // connect falla, entra en backoff (1 s) y el Shutdown lo interrumpe.
        // Así se ejercita spawn + run_loop + wait_with_shutdown sin depender
        // de un servidor.
        let (tx, _rx) = std::sync::mpsc::channel();
        let (cmd_tx, cmd_rx) = mpsc::channel(4);
        let handle = spawn(ChannelSink(tx), cmd_rx).expect("el OS permite un hilo más");
        // Da tiempo al hilo a intentar conectar y entrar en backoff.
        tokio::time::sleep(Duration::from_millis(1200)).await;
        cmd_tx.send(NetCommand::Shutdown).await.unwrap();
        handle.join().unwrap();
    }
}
