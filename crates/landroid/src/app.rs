//! Estado de la app en el hilo del event loop de winit: ventana, surface
//! wgpu, renderer de [`lrender`], cámara, controles táctiles, réplica de
//! mundo y reloj del día/noche local. **Exclusivo de Android**.
//!
//! # Modo solo (arranque por defecto)
//!
//! En el primer [`ApplicationHandler::resumed`] la app genera el mundo
//! local ([`crate::solo`]: terreno [`lworldgen`] alrededor del spawn, SIN
//! servidor) con todos sus chunks mallados, antes del primer render. Los
//! taps de cavar/colocar se aplican como ediciones LOCALES
//! ([`WorldState::apply_local_edit`]: cavar = aire, colocar = piedra en la
//! cara adyacente) y re-mallan solo los chunks afectados. El día/noche lo
//! alimenta [`LocalClock`] (tiempo real transcurrido →
//! [`crate::sky::sun_ratio`]). El mundo es efímero: sin guardado (al cerrar
//! la app se pierden los edits).
//!
//! El hilo de red ([`crate::net`] + [`spawn_net`]) NO se lanza en el
//! arranque: el código queda en el crate, testeado, para el switch futuro
//! cuando exista infra de servidor (pantalla de conexión con dirección y
//! credenciales). El manejo de [`AppEvent`] en
//! [`ApplicationHandler::user_event`] ya está cableado.
//!
//! # Ciclo de vida (workarounds del ejemplo known-good, obligatorios)
//!
//! * `android_main` puede llamarse varias veces (Activity destruida y
//!   recreada): el estado global (tracing) se inicializa con `OnceLock` (ver
//!   [`crate`]).
//! * [`ApplicationHandler::resumed`]: crea la ventana si falta, el
//!   [`OwnedWindowHandle`] + la surface y hace
//!   `pollster::block_on(Renderer::bootstrap)`; después RE-SUBE todas las
//!   mallas del registro CPU del mundo (los buffers GPU murieron con el
//!   device anterior).
//! * [`ApplicationHandler::suspended`]: DROPA ventana + renderer (el
//!   `ANativeWindow` muere; winit exige soltar las surfaces antes de que el
//!   callback termine). El registro CPU sobrevive.
//! * `RedrawRequested`: update (cámara desde controles + dt) →
//!   `renderer.render(&camera)`; `Err(SurfaceOutdated)` → `resize` +
//!   reintentar; `Err(SurfaceLost/SurfaceValidation)` → recrear surface +
//!   renderer; frame exitoso → `window.request_redraw()` (bucle
//!   auto-sostenido vía Choreographer/vsync).
//!
//! # Errores
//!
//! [`Error`] (thiserror) tipifica los fallos de la ruta de render; la policy
//! de la app es **loguear y degradar, nunca paniquear** (`AGENTS.md` §3): un
//! fallo de surface deja la app en negro con logs en logcat, no un crash.
//!
//! # Diagnóstico en el dispositivo + fallback de backend GPU
//!
//! * Cada milestone/error se registra además en el archivo de diagnóstico
//!   ([`crate::diag`]: `/sdcard/Download/luanti-log.txt`), legible desde
//!   Termux sin adb: el propietario puede diagnosticar la pantalla negra él
//!   solo. El flush periódico (~2 s) lo dispara [`App::update`].
//! * **GLES primero** (decisión 2026-12-19, gate de verificación del APK):
//!   el instance primario es SOLO GLES — el cliente Android oficial de
//!   Luanti enlaza exclusivamente GLES (verificado en su APK arm64) y un
//!   SIGSEGV nativo del driver Vulkan (sospechoso #1: MTK mt6765) mataría el
//!   proceso antes de que el fallback por `Err` pueda correr. Si el bootstrap
//!   GLES falla se loguea el error exacto y se reintenta UNA vez con un
//!   instance wide Vulkan + GLES (ver `App::bootstrap_renderer` +
//!   [`crate::boot`]). Si ambos fallan: [`Error::BootstrapAll`] (loguear-y-
//!   degradar, cero pánico).
//! * **Gate 0 (perfil + sondeo)**: el perfil del dispositivo (modelo/SoC/
//!   Android/ABI, [`crate::device_info`]) y el sondeo del adapter (nombre/
//!   driver/límites clave) se loguean al archivo de diagnóstico antes de
//!   cualquier intento GPU; un hook de pánico (ver [`crate`]) escribe los
//!   pánicos de Rust con su ubicación. Cualquier crash queda localizado en
//!   una etapa exacta sin necesidad de adb.
//! * **Backoff REAL de reintentos** (fix del spin de GPU, log del
//!   propietario 2026-12-18): cuando todos los backends fallan, los
//!   reintentos usan backoff por TIEMPO ([`boot::boot_retry_delay`]:
//!   2 s, 3 s, 4 s, 5 s) y se rinden tras [`boot::BOOT_RETRY_MAX_ATTEMPTS`]
//!   fallos consecutivos hasta el próximo `Resumed` (log claro). El
//!   throttle viejo contaba frames y el bucle de redraw sin surface no lo
//!   pacea el vsync: reintentaba cada ~150 ms (CPU/batería).
//! * **Spawn sobre la superficie real** (fix del "no target within
//!   reach"): la cámara arranca en [`solo::spawn_position`] (surface +
//!   [`solo::SPAWN_ABOVE_SURFACE`], clamped al mundo), no en un `y` fijo
//!   ~10 bloques sobre el terreno que dejaba todo tap fuera del alcance
//!   del raycast.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use lcore::{V3F, V3S};
// Fase 17: engine hooks tipados (los despacha el propio event loop en sus
// puntos reales: render y día/noche; los demás viven en `solo_mods`).
use lengine_hooks::HookType;
use lmesh::BlockMesh;
use lphys::{Body, MoveInput, PhysicsConfig};
use lrender::{Camera, RenderSettings, Renderer};
use tokio::sync::mpsc;
use tracing::{error, info, warn};
use winit::application::ApplicationHandler;
use winit::event::{TouchPhase, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoopProxy};
use winit::window::{Window, WindowAttributes, WindowId};

use crate::boot;
use crate::controls::{ControlsConfig, TapAction, TouchControls};
use crate::diag;
use crate::hud;
use crate::mod_store::ModStore;
use crate::net::{self, AppEvent, EventSink, NetCommand};
use crate::ray::MAX_REACH;
use crate::secure_login::SecureLogin;
use crate::solo::{self, LocalClock};
use crate::solo_mods::{SoloMods, LOCAL_PLAYER, MODS_DIR};
use crate::window_handle::OwnedWindowHandle;
use crate::world::{ChunkUpdate, WorldState};

/// Mirada inicial de la cámara (el spawn la coloca
/// [`solo::spawn_position`]): levemente hacia abajo para que el tap alcance
/// el suelo. v1 sin gravedad: el jugador vuela desde aquí (diferido
/// documentado).
const SPAWN_YAW_DEG: f32 = 0.0;
const SPAWN_PITCH_DEG: f32 = -20.0;

/// Posición inicial de la cámara: el spawn del mundo solo
/// ([`solo::spawn_position`]: superficie REAL del terreno en
/// [`solo::SPAWN_XZ`] + [`solo::SPAWN_ABOVE_SURFACE`], clamped al mundo
/// generado).
///
/// Bug que arregla (log del propietario, 2026-12-18): el `y` fijo 48 viejo
/// dejaba la cámara ~10 bloques sobre el terreno real (surface ≈ 38 con la
/// semilla documentada) y el alcance del raycast es
/// [`crate::ray::MAX_REACH`] = 6 → todo tap caía en "no target within
/// reach" y el propietario no podía cavar desde el arranque. Se recalcula
/// (mismo valor determinista) al generar el mundo en
/// [`App::generate_solo_world`], que además lo loguea como hito de
/// diagnóstico.
fn initial_spawn_position() -> V3F {
    solo::spawn_position(&solo::generator())
}

/// Etiquetas de backends para los logs de diagnóstico.
const BACKENDS_PRIMARY_LABEL: &str = "gl";
const BACKENDS_FALLBACK_LABEL: &str = "vulkan+gl";

/// Errores tipados de la ruta de la app (ver el módulo: se loguean, no
/// paniquean).
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// winit no pudo crear la ventana.
    #[error("window creation failed")]
    Window(#[source] winit::error::OsError),
    /// wgpu no pudo crear la surface desde el handle de ventana.
    #[error("surface creation failed")]
    Surface(#[source] wgpu::CreateSurfaceError),
    /// El bootstrap de [`Renderer`] falló (adapter/device/formatos).
    #[error("renderer bootstrap failed")]
    Bootstrap(#[source] lrender::Error),
    /// Ambos intentos de bootstrap fallaron (GLES primario + fallback
    /// Vulkan+GLES). Los errores EXACTOS de cada intento se loguean al
    /// archivo de diagnóstico ([`crate::diag`]); la app degrada a pantalla
    /// negra con logs (nunca paniquea) y reintenta con backoff por tiempo
    /// ([`boot::boot_retry_delay`], rendición tras
    /// [`boot::BOOT_RETRY_MAX_ATTEMPTS`] fallos hasta el próximo
    /// `Resumed`).
    #[error("renderer bootstrap failed on every backend")]
    BootstrapAll,
    /// El handle de ventana no era un `ANativeWindow` de Android.
    #[error("window handle unavailable")]
    WindowHandle(#[source] raw_window_handle::HandleError),
}

/// Puente [`EventSink`] → `EventLoopProxy`: el proxy de winit 0.30 es `Send`
/// (el hilo de red lo emite desde otro hilo; [`EventLoopProxy::send_event`]
/// encola + despierta el loop).
pub struct ProxySink {
    proxy: EventLoopProxy<AppEvent>,
}

impl ProxySink {
    /// Sink nuevo sobre el proxy del event loop.
    #[must_use]
    pub fn new(proxy: EventLoopProxy<AppEvent>) -> Self {
        Self { proxy }
    }
}

impl EventSink for ProxySink {
    fn emit(&self, event: AppEvent) {
        // Con el event loop muerto (shutdown) el envío falla: loguear y
        // seguir (el hilo de red morirá con el proceso).
        if let Err(err) = self.proxy.send_event(event) {
            warn!(%err, "landroid: event loop cerrado; evento descartado");
        }
    }
}

/// Lanza el hilo de red con el sink sobre `proxy` y el receptor de órdenes
/// `cmd_rx`. **El arranque en modo solo NO lo usa** (no hay servidor):
/// queda como atajo del switch futuro cuando exista infra de red
/// (pantalla de conexión + [`crate::android_main`] volviendo a lanzarlo).
/// Devuelve el `JoinHandle` o `None` si el OS negó el hilo (loguear: sin
/// hilo no hay red, la app sigue viva).
#[must_use]
pub fn spawn_net(
    proxy: EventLoopProxy<AppEvent>,
    cmd_rx: mpsc::Receiver<NetCommand>,
) -> Option<std::thread::JoinHandle<()>> {
    net::spawn(ProxySink::new(proxy), cmd_rx)
}

/// App completa del event loop (ver el módulo).
/// `#[allow(dead_code)]`: varios campos solo se leen en target Android
/// (el módulo es cfg android); el build de host marca dead-code.
#[allow(dead_code)]
pub struct App {
    instance: wgpu::Instance,
    /// Backends del `instance` actual (etiqueta para los logs de
    /// diagnóstico: `vulkan+gl` al arrancar, `gl` tras el fallback).
    backend_label: &'static str,
    /// Ventana actual (sobrevive a fallos de bootstrap para poder pedir
    /// reintentos throttled; se descarta al suspender).
    window: Option<Arc<Window>>,
    renderer: Option<Renderer<'static>>,
    camera: Camera,
    /// Cuerpo físico del jugador (ola A3): gravedad, colisión, salto y daño
    /// por caída simulados con `lphys` contra el mapa del mundo solo. La
    /// cámara sigue al cuerpo (posición + `eye_height`).
    player_body: Body,
    /// Config de física del jugador (defaults de `lphys`; los mods pueden
    /// sobrescribirla vía `set_physics` con target `LOCAL_PLAYER` en una
    /// versión posterior).
    player_physics: PhysicsConfig,
    controls: TouchControls,
    world: WorldState,
    /// Mods del modo solo (ola A2c): registro Luau + contenido de mods +
    /// hooks on_generate/on_node_change/on_timer + hot reload. Vive en el
    /// hilo del event loop (ver [`crate::solo_mods`]).
    mods: SoloMods,
    settings: RenderSettings,
    /// Hora del mundo normalizada `0.0..=1.0` aplicada al render: en modo
    /// solo la alimenta [`LocalClock`] cada frame; en un futuro modo red la
    /// actualizaría [`AppEvent::TimeOfDay`]. `None` = cielo por defecto.
    daynight: Option<f32>,
    /// Reloj del día/noche local (modo solo: avanza con el tiempo real).
    clock: LocalClock,
    /// Reloj del último frame (dt del movimiento).
    last_frame: Instant,
    /// Fallos consecutivos de bootstrap desde el último `Resumed`
    /// (presupuesto de reintentos: [`boot::BOOT_RETRY_MAX_ATTEMPTS`]; el
    /// `Resumed` lo resetea — ver [`App::resumed`]).
    boot_retry_attempts: u32,
    /// Instant del próximo reintento de bootstrap pendiente (`None`: no
    /// hay reintento programmeado — o se rindió hasta el próximo
    /// `Resumed`). Backoff por TIEMPO ([`boot::boot_retry_delay`]): el
    /// conteo por frames viejo reintentaba cada ~150 ms en el dispositivo
    /// (el bucle de redraw sin surface no lo pacea el vsync).
    next_boot_retry: Option<Instant>,
    /// Sesión de red activa (siempre `false` en modo solo; la pone el
    /// [`AppEvent::Connected`]/[`AppEvent::Disconnected`] del futuro modo
    /// red).
    connected: bool,
    /// Si el PRIMER frame renderizado ya se logueó (hito de diagnóstico:
    /// prueba de que la ruta GPU completa funciona, aunque la pantalla se
    /// vea negra por otro motivo).
    first_frame_logged: bool,
    /// Si la info del adapter ya se logueó (best-effort, una vez).
    adapter_info_logged: bool,
    /// ¿La cámara del jugador tiene aplicada una cámara de mods (ola A4)?
    /// Al desaparecer la cámara del mod se restauran los planos/fov por
    /// defecto de la vista del jugador.
    mod_camera_active: bool,
    /// WGSL de post-proceso ya aplicado al renderer (Fase 11/17): el update
    /// solo llama a `set_postprocess_effect` cuando el WGSL del mod CAMBIA
    /// (el renderer cachea y valida con naga); `None` = passthrough aplicado.
    applied_postprocess: Option<String>,
    /// Hora entera (0..=23) del último [`App::update`] (Fase 17): al cambiar
    /// de hora se despacha el engine hook `DayNightCycle`.
    daynight_bucket: i32,
    /// Tienda de mods dentro del APK (Fase 11, capa 3): catalogo +
    /// instalacion de paquetes `.lpak` (solo Android).
    /// `#[allow(dead_code)]`: solo se usa en target Android; el build de host
    /// no compila este modulo (cfg android).
    #[allow(dead_code)]
    mod_store: Option<ModStore>,
    /// Sesion de login seguro SRP-6a del cliente (Fase 11, capa 3): fluye el
    /// handshake SRP con el servidor sin enviar la password en claro
    /// (solo Android).
    /// `#[allow(dead_code)]`: idem, solo Android.
    #[allow(dead_code)]
    secure_login: Option<SecureLogin>,
}

/// Instance con los backends PRIMARIOS: SOLO GLES. Decisión documentada
/// (2026-12-19, gate de verificación del APK): el cliente Android OFICIAL de
/// Luanti enlaza exclusivamente `libGLESv2`/`libGLESv1_CM` (verificado en
/// `luanti-5.18.1-arm64-v8a.apk`, DT_NEEDED de `libluanti.so`: sin Vulkan) —
/// el camino GLES es el madurado en la clase de dispositivo objetivo
/// (minSdk 26 = Android 8.0: GLES 3.2 es obligatorio ahí; Vulkan NO). Además,
/// un SIGSEGV nativo dentro del driver Vulkan (el de MTK mt6765 es el
/// sospechoso #1 desde el diagnóstico de la pantalla negra) MATA el proceso
/// antes de que el fallback por `Err` pueda correr: evitar Vulkan de entrada
/// es la única defensa real contra ese modo de fallo. El renderer es
/// conservador (un pipeline, uniform buffer, sin compute): dentro de las
/// capacidades de GLES 3.2. Decisión documentada del spike: sin `from_env`
/// (determinismo).
fn primary_instance() -> wgpu::Instance {
    wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::GL,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    })
}

/// Instance con el backend de FALLBACK (Vulkan + GLES): se usa SOLO si el
/// bootstrap GLES primario falla (dispositivo con GLES roto y Vulkan sano —
/// raro pero posible). El orden wide aquí da al fallback la mayor cobertura.
fn vulkan_fallback_instance() -> wgpu::Instance {
    wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::VULKAN | wgpu::Backends::GL,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    })
}

impl Default for App {
    /// [`App::new`].
    fn default() -> Self {
        Self::new()
    }
}

impl App {
    /// App nueva: instance wgpu (Vulkan + GLES, el subset móvil), cámara en
    /// el spawn del mundo solo ([`initial_spawn_position`]: surface real +
    /// offset, no un `y` fijo), controles, mundo vacío (el mundo solo se
    /// genera en el primer `Resumed`, ver [`App::resume`]) y reloj del
    /// día/noche local arrancando en [`crate::solo::SOLO_START_TIME`].
    ///
    /// Ola A2c: los mods se cargan de [`MODS_DIR`] (`/sdcard/Download/luanti-mods`
    /// en el dispositivo; ausente = sin mods, nunca falla el arranque) y el
    /// `controls.toml` opcional de ese directorio ajusta los controles
    /// (inválido = defaults + log). El contenido declarado por los mods se
    /// registra en el mundo AHORA (antes de generar) para que los hooks
    /// `on_generate` puedan usarlo.
    #[must_use]
    pub fn new() -> Self {
        let mods_dir = Path::new(MODS_DIR);
        // Ola A2c: primer arranque (directorio de mods ausente) → se siembra
        // un mod de ejemplo (log + marcador magenta sobre el spawn): la
        // integración de mods queda verificable en el teléfono sin escribir
        // nada. Un directorio existente NUNCA se pisa.
        if crate::solo_mods::seed_example_mod(mods_dir) {
            diag::log("mods: mod de ejemplo escrito en /sdcard/Download/luanti-mods/example");
        }
        let mut world = WorldState::new();
        // Fase 17: consentimiento de capacidades peligrosas (post-proceso
        // WGSL, engine hooks, paquetes de texturas/modelos). Se lee de
        // `[mods].dangerous_capabilities` en `luanti.toml` del directorio de
        // mods; ausente el archivo, el modo solo local lo concede (el
        // propietario es el único origen de mods y el radio de impacto es su
        // propio juego — decisión documentada en NOTES.md).
        let consent_path = mods_dir.join(lsettings::DEFAULT_CONFIG_PATH);
        let dangerous_consent = if consent_path.exists() {
            lsettings::Settings::load_or_default(&consent_path)
                .mods
                .dangerous_capabilities
        } else {
            true
        };
        let mods = SoloMods::new_with_consent(mods_dir, &mut world, dangerous_consent);
        let (controls_config, controls_err) =
            ControlsConfig::load_or_default(&mods_dir.join("controls.toml"));
        if let Some(err) = controls_err {
            diag::log(format!("controls: {err}"));
        }
        let mut controls = TouchControls::default();
        controls.apply_config(&controls_config);
        let spawn = initial_spawn_position();
        let mut player_body = Body::new(V3F::new(spawn.x, spawn.y + 1.62, spawn.z));
        player_body.health = PhysicsConfig::default().max_health;
        let player_physics = PhysicsConfig::default();
        Self {
            instance: primary_instance(),
            backend_label: BACKENDS_PRIMARY_LABEL,
            window: None,
            renderer: None,
            camera: Camera::new(spawn, SPAWN_YAW_DEG, SPAWN_PITCH_DEG),
            player_body,
            player_physics,
            controls,
            world,
            mods,
            settings: RenderSettings::default(),
            daynight: None,
            clock: LocalClock::new(now_ms()),
            last_frame: Instant::now(),
            boot_retry_attempts: 0,
            next_boot_retry: None,
            connected: false,
            first_frame_logged: false,
            adapter_info_logged: false,
            mod_camera_active: false,
            applied_postprocess: None,
            daynight_bucket: -1,
            // Fase 11 (capa 3): tienda de mods lista para instalar paquetes
            // .lpak desde el catalogo. No falla el arranque si algo falla.
            mod_store: ModStore::new(mods_dir.to_path_buf()).ok(),
            // Fase 11 (capa 3): sesion SRP-6a lista para activarse al
            // conectar a un servidor (login seguro sin password en claro).
            // None = sin sesion activa.
            secure_login: None,
        }
    }

    /// ¿Hay sesión de red activa? (último [`AppEvent::Connected`] sin
    /// [`AppEvent::Disconnected`] intermedio). En modo solo siempre `false`
    /// (no hay hilo de red); existe para el switch futuro.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.connected
    }

    /// Genera el mundo solo (terreno local + mallado inicial en el registro
    /// CPU; la subida GPU ocurre más abajo en [`App::resume`]). Se loguea
    /// con su duración: es el costo de "mundo instantáneo" del arranque
    /// (hito de diagnóstico en [`crate::diag`]).
    fn generate_solo_world(&mut self) {
        let started = Instant::now();
        diag::log("solo world: generating (lworldgen + rayon)");
        // Generación por fases (ola A2c): terreno → hooks `on_generate` de
        // los mods → luz + mallado. Las decoraciones que encolen sus scripts
        // quedan DENTRO de los datos del bloque (igual que el streaming de
        // `lserver`, que espera el ack de los hooks antes de enviar bloques).
        let positions = solo::chunk_positions(solo::SOLO_RADIUS);
        solo::apply_chunks(&mut self.world, &positions);
        self.mods.on_blocks_generated(&mut self.world, &positions);
        solo::light_and_mesh(&mut self.world);
        let elapsed_ms = started.elapsed().as_millis();
        let (chunk_count, mesh_count) = (self.world.chunk_count(), self.world.mesh_count());
        info!(
            chunk_count,
            mesh_count, elapsed_ms, "landroid: solo world generated"
        );
        diag::log(format!(
            "solo world: done in {elapsed_ms}ms ({chunk_count} chunks, {mesh_count} meshes)"
        ));
        // Spawn sobre la superficie REAL del terreno generado (fix del "no
        // target within reach"): la cámara se coloca en el spawn del mundo
        // (surface + offset, clamped) y el hito queda en el archivo de
        // diagnóstico (surface ≈ 38 con la semilla documentada; el y fijo
        // 48 viejo dejaba el tap fuera del alcance del raycast).
        let spawn = initial_spawn_position();
        self.camera.set_position(spawn);
        info!(
            x = spawn.x,
            y = spawn.y,
            z = spawn.z,
            "landroid: spawn placed on the generated surface"
        );
        diag::log(format!(
            "spawn: ({:.1}, {:.1}, {:.1}) = surface+{} (mundo generado)",
            spawn.x,
            spawn.y,
            spawn.z,
            solo::SPAWN_ABOVE_SURFACE
        ));
        diag::flush();
    }

    /// La réplica del mundo (solo lectura; tests y diagnóstico).
    #[must_use]
    pub fn world(&self) -> &WorldState {
        &self.world
    }

    /// Crea la ventana (si falta) + surface + renderer y re-sube el registro
    /// CPU. Idempotente por `renderer` (Resumed puede llegar dos veces
    /// seguidas: winit lo documenta como posible).
    ///
    /// Modo solo: en el PRIMER resume genera el mundo local (terreno +
    /// mallado CPU) antes del bootstrap del renderer — el registro CPU
    /// queda listo para la subida. La generación es idempotente por
    /// `chunk_count == 0`: el mundo sobrevive a los ciclos
    /// Suspended/Resumed y a los reintentos de bootstrap.
    fn resume(&mut self, event_loop: &ActiveEventLoop) -> Result<(), Error> {
        if self.world.chunk_count() == 0 {
            self.generate_solo_world();
        }
        if self.renderer.is_some() {
            // Ya reanudados: solo pedir un frame (Resumed redundante).
            diag::log("resume: renderer already up (redundant Resumed)");
            if let Some(window) = &self.window {
                window.request_redraw();
            }
            return Ok(());
        }
        // take() + reasignación: sin conflicto de borrow con `self.window`.
        let window = match self.window.take() {
            Some(window) => {
                self.window = Some(Arc::clone(&window));
                window
            }
            None => {
                diag::log("window: creating");
                let attributes = WindowAttributes::default().with_title("Luanti");
                let created = event_loop
                    .create_window(attributes)
                    .map_err(Error::Window)?;
                let window = Arc::new(created);
                self.window = Some(Arc::clone(&window));
                window
            }
        };
        let size = window.inner_size();
        let (width, height) = (size.width.max(1), size.height.max(1));
        self.controls
            .set_screen_size(f64::from(size.width), f64::from(size.height));

        let mut renderer = self.bootstrap_renderer(&window, width, height)?;
        info!(width, height, "landroid: renderer bootstrap complete");

        // Re-subida del registro CPU (post-Suspended los buffers GPU
        // murieron con el device anterior).
        let registry: Vec<(V3S, BlockMesh)> = self
            .world
            .meshes()
            .map(|(pos, mesh)| (pos, mesh.clone()))
            .collect();
        let chunk_count = registry.len();
        diag::log(format!("chunks: uploading {chunk_count} meshes to GPU"));
        for (pos, mesh) in &registry {
            renderer.upload_chunk(*pos, mesh);
        }
        info!(
            chunk_count,
            "landroid: CPU mesh registry re-uploaded to GPU"
        );
        diag::log(format!(
            "chunks: initial upload done ({chunk_count} chunks)"
        ));

        self.renderer = Some(renderer);
        self.apply_daynight_settings();
        // Hito: el arranque completo quedó en disco (aunque el proceso
        // muriera justo después).
        diag::flush();
        window.request_redraw();
        Ok(())
    }

    /// Un intento de bootstrap: handle de ventana → surface →
    /// [`Renderer::bootstrap`]. Función asociada (NO presta `self`) para
    /// que la política de fallback ([`boot::bootstrap_with_fallback`]) la
    /// llame desde closures sin conflictos de borrow.
    fn try_bootstrap(
        instance: &wgpu::Instance,
        window: &Window,
        width: u32,
        height: u32,
    ) -> Result<Renderer<'static>, Error> {
        let handle = OwnedWindowHandle::new(window).map_err(Error::WindowHandle)?;
        let surface = instance.create_surface(handle).map_err(Error::Surface)?;
        // block_on del bootstrap async: en Android el event loop NO está
        // corriendo otro futuro que compita (pollster es seguro aquí; es el
        // patrón del ejemplo known-good).
        pollster::block_on(Renderer::bootstrap(instance, surface, width, height))
            .map_err(Error::Bootstrap)
    }

    /// Gate 0: sondeo del adapter SOLO para diagnóstico — nombre, driver,
    /// backend y los límites clave (los que ya causaron un
    /// `LimitsExceeded` real en el mt6765) se loguean al archivo de
    /// diagnóstico ANTES de cualquier `request_device`. Si el driver muere
    /// (SIGSEGV nativo) durante el sondeo, el log deja escrita la etapa
    /// exacta ("requesting" sin "ok"/"FAILED"). Best-effort: un error de
    /// sondeo se loguea y el bootstrap continúa (el sondeo real de
    /// [`Renderer::bootstrap`] es el que decide).
    fn log_adapter_probe(instance: &wgpu::Instance, label: &str) {
        diag::log(format!("adapter probe ({label}): requesting"));
        let options = wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: None,
            ..Default::default()
        };
        match pollster::block_on(instance.request_adapter(&options)) {
            Ok(adapter) => {
                let info = adapter.get_info();
                let limits = adapter.limits();
                diag::log(format!(
                    "adapter probe ({label}): name={} driver={} device_type={:?} backend={:?} limits: inter_stage_vars={} max_bind_groups={} max_texture_2d={} max_compute_storage={} max_buffer_size={}",
                    info.name,
                    info.driver,
                    info.device_type,
                    info.backend,
                    limits.max_inter_stage_shader_variables,
                    limits.max_bind_groups,
                    limits.max_texture_dimension_2d,
                    limits.max_compute_workgroup_storage_size,
                    limits.max_buffer_size,
                ));
            }
            Err(err) => {
                diag::log(format!(
                    "adapter probe ({label}): request_adapter FAILED: {err}"
                ));
            }
        }
    }

    /// Bootstrap con fallback de backends (ver [`crate::boot`]): intenta con
    /// el instance actual (etiqueta `BACKENDS_PRIMARY_LABEL`: GLES primero —
    /// ver [`primary_instance`]); si falla, loguea el error exacto y
    /// reintenta UNA vez con un instance nuevo wide (Vulkan + GLES,
    /// [`vulkan_fallback_instance`]; handle + surface recreate limpios entre
    /// intentos: el surface del intento fallido murió con el bootstrap que
    /// lo consumió). Si el segundo intento gana (o corre), ese instance queda
    /// como el actual: los reintentos throttled NO repiten el intento
    /// perdedor. Antes de cada intento hay un sondeo de adapter con log
    /// (Gate 0). Ambos errores se loguean al archivo de diagnóstico; el
    /// fallo total degrada a [`Error::BootstrapAll`] (pantalla negra + logs,
    /// cero pánico).
    fn bootstrap_renderer(
        &mut self,
        window: &Window,
        width: u32,
        height: u32,
    ) -> Result<Renderer<'static>, Error> {
        let primary_label = self.backend_label;
        diag::log(format!(
            "bootstrap attempt 1: backends={primary_label} {width}x{height}"
        ));
        Self::log_adapter_probe(&self.instance, primary_label);
        let mut fallback_instance: Option<wgpu::Instance> = None;
        let outcome = boot::bootstrap_with_fallback(
            || Self::try_bootstrap(&self.instance, window, width, height),
            |err| {
                // Error exacto del intento primario (variante + mensaje).
                diag::log(format!(
                    "bootstrap attempt 1 FAILED ({primary_label}): {err:?} / {err}"
                ));
            },
            || {
                diag::log(format!(
                    "bootstrap attempt 2: backends={BACKENDS_FALLBACK_LABEL} (Vulkan+GLES fallback instance)"
                ));
                let wide = vulkan_fallback_instance();
                Self::log_adapter_probe(&wide, BACKENDS_FALLBACK_LABEL);
                let result = Self::try_bootstrap(&wide, window, width, height);
                fallback_instance = Some(wide);
                result
            },
        );
        match outcome {
            Ok(renderer) => {
                if let Some(instance) = fallback_instance {
                    // Ganó el fallback GLES: de aquí en adelante el
                    // instance actual es el GL.
                    self.instance = instance;
                    self.backend_label = BACKENDS_FALLBACK_LABEL;
                    diag::log("bootstrap ok (gl fallback)");
                } else {
                    diag::log(format!("bootstrap ok ({primary_label})"));
                }
                self.log_adapter_info();
                Ok(renderer)
            }
            Err(err) => {
                // Ambos fallaron: conservar el instance GL para los
                // reintentos throttled y loguear los DOS errores exactos.
                if let Some(instance) = fallback_instance {
                    self.instance = instance;
                    self.backend_label = BACKENDS_FALLBACK_LABEL;
                }
                // Variante + mensaje exactos de ambos intentos.
                let (primary_err, fallback_err) = (err.primary, err.fallback);
                diag::log(format!(
                    "bootstrap FAILED on all backends: primary {primary_err:#?} / fallback {fallback_err:#?}"
                ));
                diag::flush();
                Err(Error::BootstrapAll)
            }
        }
    }

    /// Diagnóstico best-effort (una vez tras un bootstrap exitoso): nombre,
    /// driver y tipo del adapter del instance actual en el archivo de
    /// diagnóstico. Nunca falla la app: el error se loguea y se ignora.
    fn log_adapter_info(&mut self) {
        if self.adapter_info_logged {
            return;
        }
        self.adapter_info_logged = true;
        let options = wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: None,
            ..Default::default()
        };
        match pollster::block_on(self.instance.request_adapter(&options)) {
            Ok(adapter) => {
                let info = adapter.get_info();
                let (name, driver) = (info.name.as_str(), info.driver.as_str());
                let (device_type, backend) = (&info.device_type, &info.backend);
                diag::log(format!(
                    "adapter info: name={name} driver={driver} device_type={device_type:?} backend={backend:?}"
                ));
            }
            Err(err) => {
                diag::log(format!("adapter info unavailable: {err}"));
            }
        }
    }

    /// Recrea surface + renderer tras `SurfaceLost`/`SurfaceValidation`
    /// (reusa la ventana existente).
    fn recreate_surface(&mut self, event_loop: &ActiveEventLoop) {
        self.renderer = None;
        if let Err(err) = self.resume(event_loop) {
            error!(%err, "landroid: surface recreation failed");
        }
    }

    /// Registra un fallo de bootstrap y programmea el próximo reintento con
    /// backoff REAL por tiempo (o se rinde hasta el próximo `Resumed` tras
    /// [`boot::BOOT_RETRY_MAX_ATTEMPTS`] fallos consecutivos: log claro de
    /// cierre + cero spin).
    ///
    /// ¿Por qué backoff por tiempo? El throttle viejo contaba frames y en
    /// el dispositivo real (log del propietario, 2026-12-18) el bucle de
    /// redraw sin surface configurada NO lo pacea el vsync: los reintentos
    /// salían cada ~150 ms — un spin de GPU fallando que quema
    /// CPU/batería. Ver [`boot::boot_retry_delay`].
    fn note_boot_failure(&mut self, now: Instant) {
        self.boot_retry_attempts = self.boot_retry_attempts.saturating_add(1);
        if boot::boot_retry_exhausted(self.boot_retry_attempts) {
            self.next_boot_retry = None;
            diag::log(format!(
                "boot retry: giving up after {} failed attempts until the next Resumed (black screen persists; see the exact errors above)",
                self.boot_retry_attempts
            ));
            diag::flush();
            return;
        }
        let delay = boot::boot_retry_delay(self.boot_retry_attempts + 1);
        self.next_boot_retry = Some(now + delay);
        diag::log(format!(
            "boot retry: attempt {}/{} failed; next attempt in {}s",
            self.boot_retry_attempts,
            boot::BOOT_RETRY_MAX_ATTEMPTS,
            delay.as_secs()
        ));
    }

    /// Aplica `daynight` (si se recibió) a los settings de render: sol +
    /// cielo interpolado (ver [`crate::sky`]).
    fn apply_daynight_settings(&mut self) {
        if let Some(time) = self.daynight {
            let sun = crate::sky::sun_ratio(time);
            self.settings = self
                .settings
                .with_sun_ratio(sun)
                .with_fog_color(crate::sky::sky_color(sun));
        }
        if let Some(renderer) = &mut self.renderer {
            renderer.set_settings(self.settings);
        }
    }

    /// Malla del HUD visible (fase 7a): joystick (activo o en reposo) +
    /// botones ROMPER/PONER con su estado pisado, construida desde el estado
    /// de los controles ([`crate::hud::build_overlay`], pura). Se convierte a
    /// [`lrender::OverlayMesh`] (tipos GPU, solo-Android) y
    /// [`Renderer::render`](lrender::Renderer) la dibuja encima de los
    /// chunks. `None` si la pantalla no tiene tamaño conocido (layout
    /// degenerado: sin HUD, sin NaN).
    fn hud_overlay(&self) -> Option<lrender::OverlayMesh> {
        let layout = self.controls.hud_layout();
        let joystick = self
            .controls
            .joystick_visual()
            .unwrap_or_else(|| layout.home_joystick());
        let mut mesh = hud::build_overlay(layout, &joystick, self.controls.button_pressed());
        // Ola A4: partículas de mods (detrás de formularios y controles) +
        // formularios abiertos del jugador local (encima de todo). Fase 17:
        // junto a las partículas vinculadas (lparticles_linked: fuego de
        // lava, burbujas de agua, chispas de daño).
        let mut particles = self.mods.live_particles();
        particles.extend(self.mods.linked_particles_view());
        if !particles.is_empty() && layout.screen_w > 0.0 && layout.screen_h > 0.0 {
            let position = self.camera.position();
            let particle_camera = hud::ParticleCamera {
                position: [position.x, position.y, position.z],
                yaw_deg: self.camera.yaw_deg(),
                pitch_deg: self.camera.pitch_deg(),
                fov_y_deg: self.camera.fov_y_deg(),
                aspect: (layout.screen_w / layout.screen_h) as f32,
            };
            hud::append_mesh(
                &mut mesh,
                hud::build_particles_overlay(layout, &particles, &particle_camera),
            );
        }
        let forms = self.mods.active_forms();
        if !forms.is_empty() {
            hud::append_mesh(&mut mesh, hud::build_forms_overlay(layout, &forms));
        }
        if mesh.vertices.is_empty() {
            return None;
        }
        Some(lrender::OverlayMesh {
            vertices: mesh
                .vertices
                .iter()
                .map(|v| lrender::OverlayVertex {
                    pos: v.pos,
                    color: v.color,
                })
                .collect(),
            indices: mesh.indices.clone(),
        })
    }

    /// Update del frame: dt + día/noche local + cámara desde los controles
    /// (mirada + vuelo) + flush periódico del log de diagnóstico (sin
    /// timers externos: este update lo dispara el vsync/`request_redraw`).
    fn update(&mut self) {
        let now = Instant::now();
        // dt acotado: tras un suspend o un stall, un dt gigante no tele-
        // porta al jugador a través del mapa.
        let dt = now
            .duration_since(self.last_frame)
            .min(Duration::from_millis(100));
        self.last_frame = now;

        // Flush periódico del archivo de diagnóstico (~2 s): así el log
        // crece en disco aunque la pantalla siga negra.
        diag::flush_if_due(diag::DEFAULT_FLUSH_INTERVAL);

        // Día/noche local (modo solo): el reloj avanza con el tiempo real
        // transcurrido (no se pausa al suspender — ver [`LocalClock`]).
        // Aplicar sun_ratio + cielo cada frame es barato (settings = un
        // struct copia; el renderer los consume en el próximo render).
        self.daynight = Some(self.clock.time_at(now_ms()));
        self.apply_daynight_settings();
        // Fase 17: engine hook DayNightCycle al cambiar de hora entera
        // (no-op sin hooks registrados; lo que encolen los handlers lo drena
        // `mods::tick` más abajo en este mismo frame).
        let bucket = (self.daynight.unwrap_or(0.0) * 24.0) as i32;
        if bucket != self.daynight_bucket {
            self.daynight_bucket = bucket;
            if bucket >= 0 {
                self.mods.dispatch_engine_hook(HookType::DayNightCycle);
            }
        }

        // Mirada: delta acumulado → yaw/pitch (Camera sanitiza el pitch a
        // ±90°).
        let [d_yaw, d_pitch] = self.controls.take_look_delta();
        let yaw = self.camera.yaw_deg() + d_yaw;
        let pitch = self.camera.pitch_deg() + d_pitch;
        self.camera.set_yaw_pitch(yaw, pitch);

        // Física del jugador (ola A3): gravedad, colisión, salto y daño por
        // caída con `lphys` contra el mapa del mundo solo. El eje del joystick
        // se convierte en un vector de deseo en espacio mundial; el cuerpo se
        // simula y la cámara lo sigue (posición + eye_height).
        // Un mod con capacidad `physics` puede sobrescribir la física del
        // jugador vía `SetPhysics` target `LOCAL_PLAYER`; el override se
        // aplica aquí cada frame.
        if let Some(override_physics) = self.mods.player_physics_override() {
            self.player_physics = override_physics.apply_to(self.player_physics);
        }
        let [forward_axis, strafe_axis] = self.controls.move_axis();
        let forward = self.camera.forward();
        let right = self.camera.right();
        let wish = V3F::new(
            forward[0] * forward_axis + right[0] * strafe_axis,
            0.0,
            forward[2] * forward_axis + right[2] * strafe_axis,
        );
        let input = MoveInput::walk(wish);
        let solid = crate::solo_mods::WorldSolid { world: &self.world };
        let result =
            self.player_body
                .simulate(&input, &self.player_physics, &solid, dt.as_secs_f32());
        let eye = V3F::new(0.0, self.player_physics.eye_height, 0.0);
        self.camera.set_position(self.player_body.position + eye);
        // Ola A4: posición de los pies del jugador local para que la
        // simulación visual de mods (cámaras vinculadas, emisores anclados)
        // lo siga antes del tick.
        self.mods.set_local_player_feet([
            self.player_body.position.x,
            self.player_body.position.y,
            self.player_body.position.z,
        ]);
        // Fase 17: engine hook RenderFrame por frame (no-op sin hooks
        // registrados; los comandos que encolen los handlers los drena
        // `mods::tick` más abajo).
        self.mods.dispatch_engine_hook(HookType::RenderFrame);

        // Daño por caída del jugador: se loguea (el HUD de vida llega con el
        // juego por defecto).
        if result.damage > 0 {
            tracing::warn!(
                damage = result.damage,
                health = self.player_body.health,
                "landroid: jugador sufrió daño por caída"
            );
        }

        // Ola A2c: tick de mods — hot reload del watcher, reloj de los node
        // timers (on_timer) y drenaje de los comandos encolados por los
        // handlers. Los SetNode de mods marcan chunks sucios: se re-mallan
        // en el acto (flush sin sucios = no-op barato).
        self.mods.tick(&mut self.world, dt.as_secs_f32());
        self.flush_dirty_meshes();
        // Fase 17: daño por fluidos (lava/magma) en la posición de los pies
        // del jugador local: el tick de fluidos lo calcula a ritmo fijo y
        // aquí se aplica al cuerpo (se loguea; el HUD de vida llega con el
        // juego por defecto).
        let fluid_damage = self.mods.take_fluid_damage();
        if fluid_damage > 0 {
            self.player_body.hurt(fluid_damage);
            diag::log(format!(
                "fluids: daño por fluido {fluid_damage} (vida {})",
                self.player_body.health
            ));
        }
        // Ola A4: la cámara activa de mods (si hay) manda sobre la vista del
        // jugador en este frame; al desaparecer se restauran los valores por
        // defecto de la cámara del jugador.
        self.apply_mod_camera();
        // Fase 11/17: post-proceso (shader de mod). Se reaplica SOLO cuando
        // el WGSL del mod cambia (el renderer cachea el último aplicado y lo
        // valida con naga vía lshader); limpiar el efecto (None) restaura el
        // passthrough. Sin renderer (bootstrap fallido) se reintenta el
        // próximo frame.
        if let Some(renderer) = &mut self.renderer {
            let desired = self.mods.visual().postprocess_wgsl();
            if desired != self.applied_postprocess.as_deref() {
                self.applied_postprocess = desired.map(str::to_string);
                renderer.set_postprocess_effect(desired);
            }
        }
    }

    /// Aplica la cámara activa de mods (ola A4) sobre `self.camera`:
    /// posición, rotación (cuaternión → yaw/pitch con la convención de
    /// `lrender`), fov vertical y planos near/far. Sin cámara de mod
    /// activa restaura los valores por defecto si antes había una aplicada.
    fn apply_mod_camera(&mut self) {
        if let Some(view) = self.mods.active_camera_view() {
            if !view.position.iter().all(|value| value.is_finite()) {
                return;
            }
            let [mut qx, mut qy, mut qz, mut qw] = view.rotation;
            let length = (qx * qx + qy * qy + qz * qz + qw * qw).sqrt();
            if !length.is_finite() || length <= 1e-6 {
                return;
            }
            qx /= length;
            qy /= length;
            qz /= length;
            qw /= length;
            // Vector `forward = rotation * (0, 0, -1)` (misma convención que
            // `lrender::Camera::forward`).
            let fx = -2.0 * (qw * qy + qx * qz);
            let fy = 2.0 * (qw * qx - qy * qz);
            let fz = 2.0 * (qx * qx + qy * qy) - 1.0;
            let pitch = fy.clamp(-1.0, 1.0).asin().to_degrees();
            let yaw = (-fx).atan2(-fz).to_degrees();
            self.camera.set_position(V3F::new(
                view.position[0],
                view.position[1],
                view.position[2],
            ));
            self.camera.set_yaw_pitch(yaw, pitch);
            self.camera.set_fov_y_deg(view.fov_deg);
            self.camera.set_near(view.near);
            self.camera.set_far(view.far);
            self.mod_camera_active = true;
        } else if self.mod_camera_active {
            self.camera
                .set_fov_y_deg(lrender::camera::DEFAULT_FOV_Y_DEG);
            self.camera.set_near(lrender::camera::DEFAULT_NEAR);
            self.camera.set_far(lrender::camera::DEFAULT_FAR);
            self.mod_camera_active = false;
        }
    }

    /// Resuelve las acciones de tap (cavar/colocar) con raycast DDA contra
    /// la réplica y las aplica como ediciones LOCALES (modo solo): cavar →
    /// aire en el objetivo; colocar → piedra en la cara adyacente. Los
    /// chunks afectados (y sus vecinos cargados) se re-mallan en el acto
    /// ([`App::flush_dirty_meshes`]).
    ///
    /// Las denegaciones (bedrock no cavable, celda sólida, chunk sin
    /// cargar —ver [`WorldState::apply_local_edit`]—) no tienen HUD: se
    /// registran en el log de diagnóstico ([`crate::diag`]) y listo. Cada
    /// tap (acierto/denegación/sin objetivo) también se loguea: prueba de
    /// que el input llega aunque la pantalla esté negra.
    fn handle_tap_actions(&mut self) {
        let mut edited = false;
        let layout = *self.controls.hud_layout();
        for (action, tap_position) in self.controls.take_action_hits() {
            // Ola A4: si el tap cae sobre un formulario abierto del jugador
            // local, se consume: elemento interactivo → `FormEvent` a los
            // handlers del mod; panel → nada (no cava/coloca detrás).
            if let Some((x, y)) = tap_position {
                let form_hit = {
                    let forms = self.mods.active_forms();
                    hud::hit_test_forms(&layout, &forms, x, y)
                };
                match form_hit {
                    Some(hud::FormHit::Element { form_id, element }) => {
                        diag::log(format!("tap: form {} element {}", form_id.0, element.0));
                        self.mods
                            .on_form_event(&mut self.world, &form_id.0, &element.0);
                        // El handler pudo encolar SetNode: re-mallar al final.
                        edited = true;
                        continue;
                    }
                    Some(hud::FormHit::Panel) => {
                        diag::log("tap: form panel (consumed)");
                        continue;
                    }
                    None => {}
                }
            }
            let hit = self
                .world
                .raycast(self.camera.position(), self.camera.forward(), MAX_REACH);
            let edit = match action {
                TapAction::Dig => {
                    // Cavado: el bloque objetivo directamente.
                    hit.map(|hit| (hit.pos, solo::DIG_CONTENT))
                }
                TapAction::Place => {
                    // Colocación: la celda adyacente a la cara golpeada (con
                    // normal nula —celda de origen— no hay cara: se ignora).
                    hit.filter(|hit| hit.normal != [0, 0, 0])
                        .map(|hit| (hit.adjacent(), solo::PLACE_CONTENT))
                }
            };
            let Some((pos, content)) = edit else {
                // Nada a distancia: el tap se ignora (sin HUD). Se loguea:
                // confirma que el input táctil llega aunque la pantalla
                // esté negra.
                diag::log("tap: no target within reach (ignored)");
                continue;
            };
            // Ola A2c: el contenido ANTERIOR se lee antes de editar (los
            // mods con capacidad `node_events` reaccionan a
            // `on_node_change(x, y, z, old, new, player)` — drops,
            // trampas, marcadores—; sus SetNode se aplican en el drenaje
            // y marcan sucios los chunks que el flush final re-malla).
            let old = self.world.node_content_at(pos).map_or(0, |id| id.0);
            let applied = self.world.apply_local_edit(pos, content);
            let content_id = content.0;
            if applied {
                diag::log(format!("tap: edit {pos:?} content={content_id}"));
                self.mods
                    .on_node_changed(&mut self.world, pos, old, content_id, LOCAL_PLAYER);
            } else {
                diag::log(format!("tap: edit DENIED {pos:?}"));
            }
            edited |= applied;
        }
        if edited {
            self.flush_dirty_meshes();
        }
    }

    /// Aplica los chunks recibidos (futuro modo red) y re-malla los sucios.
    fn apply_world_changes(&mut self, chunks: Vec<ChunkUpdate>) {
        for update in &chunks {
            self.world.apply_chunk(update);
        }
        self.flush_dirty_meshes();
    }

    /// Re-malla los chunks sucios (deduplicados) y sube/borra sus mallas
    /// GPU. El registro CPU siempre se actualiza: es la fuente de la
    /// re-subida post-Resumed.
    fn flush_dirty_meshes(&mut self) {
        let dirty = self.world.drain_dirty();
        for pos in dirty {
            match self.world.mesh_chunk(pos) {
                Some(mesh) => {
                    if let Some(renderer) = self.renderer.as_mut() {
                        renderer.upload_chunk(pos, &mesh);
                    }
                    self.world.set_mesh(pos, mesh);
                }
                None => {
                    // El chunk desapareció de la réplica: fuera de GPU y CPU.
                    if let Some(renderer) = self.renderer.as_mut() {
                        renderer.remove_chunk(pos);
                    }
                    self.world.remove_mesh(pos);
                }
            }
        }
    }

    /// Un frame completo: update → render → request_redraw (bucle
    /// auto-sostenido). Los errores de surface se recuperan según el tipo
    /// (ver el módulo).
    fn render_frame(&mut self, event_loop: &ActiveEventLoop) {
        self.update();
        self.handle_tap_actions();

        let Some(window) = self.window.clone() else {
            // Sin ventana (suspend o fallo fatal de creación): el loop muere
            // hasta el próximo Resumed. No hay nada que redibujar.
            return;
        };

        // HUD del frame (fase 7a): construido ANTES del préstamo mutable del
        // renderer (`hud_overlay` presta `&self` y `renderer.as_mut()` lo
        // reclama mutable — E0502 si se calcula dentro del `match`).
        let overlay = self.hud_overlay();

        let Some(renderer) = self.renderer.as_mut() else {
            // Bootstrap fallido (o renderer descartado por un error de
            // render): reintento con backoff REAL por tiempo (la ventana
            // sigue viva para pedir frames). Sin surface configurada el
            // bucle de redraw NO lo pacea el vsync, así que el throttle
            // debe ser por tiempo (ver boot::boot_retry_delay; el conteo
            // por frames viejo reintentaba cada ~150 ms en el dispositivo).
            // Tras boot::BOOT_RETRY_MAX_ATTEMPTS fallos consecutivos se
            // rinde hasta el próximo Resumed (log claro).
            let now = Instant::now();
            if self.next_boot_retry.is_none()
                && !boot::boot_retry_exhausted(self.boot_retry_attempts)
            {
                // Renderer descartado fuera de la ruta de fallo de
                // bootstrap (p. ej. error de render o surface lost):
                // programme el primer reintento ya.
                self.note_boot_failure(now);
            } else if let Some(due) = self.next_boot_retry {
                if now >= due {
                    self.next_boot_retry = None;
                    diag::log(format!(
                        "boot retry {}/{}: reintentando bootstrap",
                        self.boot_retry_attempts + 1,
                        boot::BOOT_RETRY_MAX_ATTEMPTS
                    ));
                    match self.resume(event_loop) {
                        Ok(()) => self.boot_retry_attempts = 0,
                        Err(err) => {
                            error!(%err, "landroid: boot retry failed");
                            diag::log(format!("boot retry failed: {err:?} / {err}"));
                            self.note_boot_failure(Instant::now());
                        }
                    }
                }
            }
            window.request_redraw();
            return;
        };

        match renderer.render(&self.camera, overlay.as_ref()) {
            Ok(()) => {
                // Hito de diagnóstico: la ruta GPU completa (bootstrap +
                // render) funciona, aunque la pantalla se vea negra por
                // otro motivo (orientación, superficie, etc.).
                if !self.first_frame_logged {
                    self.first_frame_logged = true;
                    diag::log(format!("first frame rendered ({}ms since start)", now_ms()));
                    diag::flush();
                }
                // Frame exitoso: el bucle se sostiene solo (vsync del
                // Choreographer en Android).
                window.request_redraw();
            }
            Err(lrender::Error::SurfaceOutdated) => {
                // La configuración quedó obsoleta: resize + reintentar.
                diag::log("render: SurfaceOutdated -> resize + retry");
                let size = window.inner_size();
                if let Some(renderer) = self.renderer.as_mut() {
                    renderer.resize(size.width.max(1), size.height.max(1));
                }
                window.request_redraw();
            }
            Err(err @ (lrender::Error::SurfaceLost | lrender::Error::SurfaceValidation)) => {
                warn!("landroid: surface lost/invalidated; recreating");
                diag::log(format!("render: {err:?} / {err}; recreating surface"));
                self.recreate_surface(event_loop);
                if let Some(window) = &self.window {
                    window.request_redraw();
                }
            }
            Err(err) => {
                // NoAdapter/NoDevice/ZeroSurfaceSize/NoSurfaceFormats: el
                // device no existe; loguear, soltar y reintentar throttled.
                error!(%err, "landroid: render failed");
                diag::log(format!("render failed: {err:?} / {err}"));
                self.renderer = None;
                window.request_redraw();
            }
        }
    }
}

impl ApplicationHandler<AppEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        info!("landroid: resumed");
        diag::log("event: resumed");
        // Resumed nuevo: presupuesto fresco de reintentos (el backoff se
        // rinde hasta aquí — ver boot::boot_retry_exhausted).
        self.boot_retry_attempts = 0;
        self.next_boot_retry = None;
        if let Err(err) = self.resume(event_loop) {
            error!(%err, "landroid: resume failed");
            diag::log(format!("resume failed: {err:?} / {err}"));
            // Fallo #1: programme el primer reintento con backoff (o la
            // rendición si ya estuviera agotado — no puede: attempts=0).
            self.note_boot_failure(Instant::now());
            diag::flush();
        }
    }

    fn suspended(&mut self, _event_loop: &ActiveEventLoop) {
        // El ANativeWindow muere: DROPAR ventana + renderer antes de que el
        // callback termine (exigencia de winit en Android). El registro CPU
        // (world.meshes) sobrevive para la re-subida del próximo Resumed.
        info!("landroid: suspended; dropping window and renderer");
        diag::log("event: suspended; dropping window and renderer");
        // El OS puede matar el proceso en cualquier momento: dejar el log
        // en disco YA.
        diag::flush();
        self.renderer = None;
        self.window = None;
        self.controls.cancel_all();
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: AppEvent) {
        match event {
            AppEvent::Connected => {
                info!("landroid: session established");
                diag::log("net: session established");
                self.connected = true;
            }
            AppEvent::WorldChanged(chunks) => {
                self.apply_world_changes(chunks);
            }
            AppEvent::Disconnected => {
                warn!("landroid: session lost (reconnecting in background)");
                diag::log("net: session lost (reconnecting in background)");
                self.connected = false;
            }
            AppEvent::TimeOfDay(time) => {
                self.daynight = Some(time);
                self.apply_daynight_settings();
            }
            AppEvent::ContentsSync(entries) => {
                let added = self.world.apply_contents_sync(&entries);
                if added > 0 {
                    self.flush_dirty_meshes();
                }
                diag::log(format!(
                    "contents sync: {} entries, {added} new, total {}",
                    entries.len(),
                    self.world.contents().len()
                ));
            }
        }
        // Cualquier evento pide un frame (el bucle ya se auto-sostiene, pero
        // tras un suspend el primer frame debe llegar sí o sí).
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        match event {
            WindowEvent::RedrawRequested => self.render_frame(event_loop),
            WindowEvent::Resized(size) => {
                let (width, height) = (size.width, size.height);
                diag::log(format!("window resized: {width}x{height}"));
                if let Some(renderer) = &mut self.renderer {
                    renderer.resize(size.width.max(1), size.height.max(1));
                }
                self.controls
                    .set_screen_size(f64::from(size.width), f64::from(size.height));
                if let Some(window) = &self.window {
                    window.request_redraw();
                }
            }
            WindowEvent::Touch(touch) => {
                let now_ms = now_ms();
                let (x, y) = (touch.location.x, touch.location.y);
                match touch.phase {
                    TouchPhase::Started => self.controls.on_start(touch.id, x, y, now_ms),
                    TouchPhase::Moved => self.controls.on_move(touch.id, x, y),
                    TouchPhase::Ended | TouchPhase::Cancelled => {
                        self.controls.on_end(touch.id, now_ms)
                    }
                }
                // Las acciones de tap se resuelven en el siguiente frame
                // (render_frame → handle_tap_actions), con la cámara ya
                // actualizada.
                if let Some(window) = &self.window {
                    window.request_redraw();
                }
            }
            WindowEvent::CloseRequested => {
                // Modo solo: no hay hilo de red que apagar; solo salir (en
                // Android el proceso suele morir aquí de todos modos).
                diag::log("close requested; exiting");
                diag::flush();
                event_loop.exit();
            }
            _ => {}
        }
    }
}

/// Milisegundos desde el primer toque de reloj de la app (monotónico: los
/// controles solo necesitan DURACIÓN, no valores absolutos).
fn now_ms() -> u128 {
    use std::sync::OnceLock;
    static BOOT: OnceLock<Instant> = OnceLock::new();
    let boot = *BOOT.get_or_init(Instant::now);
    Instant::now().duration_since(boot).as_millis()
}
