//! # landroid — frontend Android jugable del motor Luanti en Rust
//!
//! La app Android (fases 7→17): **modo solo** — mundo local instantáneo SIN
//! servidor — con HUD táctil visible (joystick + botones ROMPER/PONER),
//! colores por bloque, día/noche local, física del jugador ([`lphys`]),
//! mods sandboxed en Luau con hot reload ([`solo_mods`]), partículas,
//! formularios y cámaras de mods, y edición local; empaquetada como APK
//! arm64. El cliente de red ([`net`]) queda en el crate (testeado) para el
//! switch futuro cuando exista infra de servidor; el arranque ya no lo
//! necesita.
//!
//! ## Arquitectura
//!
//! ```text
//! +================== hilo del event loop (winit/AGDK) ====================+
//! |  MainActivity (GameActivity, Java) -> android_main(app)                |
//! |    +-- EventLoop<AppEvent> + ApplicationHandler (app::App)             |
//! |         |-- winit 0.30 (feature android-game-activity):                |
//! |         |   ventana + touches                                          |
//! |         |-- window_handle::OwnedWindowHandle: ANativeWindow            |
//! |         |   acquire/release RAII (obligatorio: sin él la app rompe     |
//! |         |   al suspender)                                              |
//! |         |-- wgpu 31 (vulkan+gles) + lrender::Renderer (bootstrap       |
//! |         |   async con pollster en Resumed; se DROPA en Suspended)      |
//! |         |-- solo: en el PRIMER Resumed genera el mundo local           |
//! |         |   (lworldgen, rayon) + mallado inicial completo              |
//! |         |-- solo_mods::SoloMods: mods Luau (capacidades, hooks, hot    |
//! |         |   reload, entidades/física y estado visual de mods)          |
//! |         |-- controls::TouchControls: máquina de estados táctil (pura)  |
//! |         |-- hud: HUD 2D (joystick, botones, formularios, partículas)   |
//! |         |-- ray::raycast: DDA voxel cámara->objetivo (pura)            |
//! |         |-- solo::LocalClock: día/noche local -> sky::sun_ratio        |
//! |         |-- lphys: cuerpo del jugador (gravedad, colisión, daño)       |
//! |         +-- world::WorldState: réplica del Map + registro CPU de       |
//! |             mallas (re-subida tras Suspended/Resumed) + diffs->mallado |
//! |             + ediciones locales (apply_local_edit: cavar/colocar)      |
//! +------------------------------------------------------------------------+
//!
//!   [futuro, cable listo]  hilo "landroid-net" (net): runtime tokio
//!     current_thread + lclient::Client (127.0.0.1:30000) + reconexión con
//!     backoff; AppEvent vía EventLoopProxy. NO se lanza en el arranque.
//! ```
//!
//! ## Mapeo de controles táctiles (elección documentada, ver [`controls`])
//!
//! * **Mitad izquierda**: joystick virtual → movimiento en el plano
//!   horizontal relativo a la cámara (`adelante`/`strafe`); la gravedad y
//!   las colisiones las aplica [`lphys`] contra el mundo solo.
//! * **Mitad derecha**: swipe = mirar (yaw/pitch).
//! * **Tap** (mitad derecha): cavar el bloque objetivo (raycast DDA →
//!   [`world::WorldState::apply_local_edit`] con [`solo::DIG_CONTENT`]).
//! * **Segundo dedo** (mitad derecha): colocar piedra en la cara adyacente
//!   ([`solo::PLACE_CONTENT`]; v1 sin inventario).
//! * **Botones del HUD** (ROMPER/PONER): misma acción que tap/segundo dedo,
//!   con prioridad sobre las zonas de toque y feedback visual.
//!
//! ## Día/noche (local)
//!
//! [`solo::LocalClock`]: hora del mundo normalizada que avanza con el tiempo
//! real (un día completo = [`solo::DAY_DURATION_SECS`] = 1200 s, el default
//! de Luanti; arranque en [`solo::SOLO_START_TIME`] = madrugada) →
//! [`sky::sun_ratio`] (la curva suave upstream de `daynightratio.h`, port de
//! `llight`) → `RenderSettings::with_sun_ratio` + [`sky::sky_color`] (cielo
//! interpolado) cada frame. El reloj no se pausa al suspender. En un futuro
//! modo red, `TOCLIENT_TIME_OF_DAY` del servidor actualizaría la misma hora
//! (gate `daynight.enabled = true` en `luanti.toml`).
//!
//! ## Límites (documentados, no son bugs)
//!
//! * **Modo solo efímero**: sin guardado/carga (al cerrar la app se
//!   pierden los edits), sin multijugador.
//! * **Mundo acotado**: [`solo::SOLO_RADIUS`] chunks alrededor del spawn;
//!   editar fuera del mundo cargado se rechaza (no hay bloques flotantes).
//! * Sin botón de salto ni vuelo libre: el joystick mueve en horizontal y
//!   [`lphys`] aplica gravedad/colisión/daño por caída; un mod con capacidad
//!   `physics` puede sobrescribir la física (`SetPhysics`).
//! * Sin texturas/modelos 3D en el render: [`lrender`] usa color base sólido
//!   por contenido (los comandos visuales de texturas/modelos se registran en
//!   `VisualState` pero no cambian el render Android).
//! * Sin inventario/crafteo/chat visibles en modo solo: los comandos de
//!   inventario/crafteo, `RegisterItem` y `SetWeather` no tienen efecto
//!   (subset documentado en [`solo_mods`]); el chat de mods va al log.
//! * Sin WASM en Android: `lmods` se compila solo con Luau.
//! * Bedrock y agua no cavables; colocación siempre con piedra (sin
//!   inventario) — [`world::WorldState::apply_local_edit`].
//! * Un solo `EventLoop` por proceso (limitación de winit 0.30): si el OS
//!   destruye y recrea la Activity, `android_main` se llama dos veces y el
//!   segundo `EventLoop::build` falla (logueado) — mismo comportamiento que el
//!   ejemplo known-good.
//!
//! ## Diagnóstico en el dispositivo
//!
//! * [`diag`]: logger de archivo en `/sdcard/Download/luanti-log.txt`
//!   (rotación a `luanti-log-prev.txt`), legible desde Termux SIN adb: la
//!   app se diagnostica a sí misma (pantalla negra, driver GPU, mundo,
//!   taps). Requiere el permiso `MANAGE_EXTERNAL_STORAGE` (se concede una
//!   vez en Ajustes); si la escritura falla, el error se loguea y se
//!   reintenta (nunca paniquea).
//! * [`boot`]: política de fallback de backends — si el bootstrap con
//!   Vulkan + GLES falla (sospechoso #1: driver Vulkan de MTK mt6765), se
//!   reintenta UNA vez con un instance solo-GLES.
//!
//! Ver el README (sección "Diagnóstico en el dispositivo").
//!
//! ## Compilación del APK
//!
//! ```sh
//! # En un entorno con NDK r29 + JDK 17 (p. ej. el Codespace del proyecto):
//! cd crates/landroid
//! cargo ndk -t arm64-v8a --platform 26 -o android/app/src/main/jniLibs/ \
//!     build --release --manifest-path ../../Cargo.toml -p landroid
//! cd android && ./gradlew assembleDebug
//! # → android/app/build/outputs/apk/debug/app-debug.apk
//! ```
//!
//! [`cargo-ndk`]: https://crates.io/crates/cargo-ndk
//!
//! ## Tests
//!
//! La lógica pura ([`controls`], [`hud`], [`ray`], [`solo`], [`world`],
//! [`sky`], [`net`], [`diag`], [`boot`], [`device_info`], [`solo_mods`]) se
//! testea en host (CI): generación determinista del mundo solo, ediciones
//! locales, ciclo día/noche, diffs→mallado, backoff de red,
//! formateo/rotación/retención del logger, política de fallback GPU (con
//! bootstrap inyectable, sin GPU), mods del modo solo (capacidades, hooks,
//! física/entidades, hot reload, estado visual)…; la ruta GPU/táctil de
//! verdad se prueba en el dispositivo y en el emulador (Gate 2).
//! `cargo test -p landroid` en la CI.

// --- Módulos puros (compilan y se testean en cualquier target) ---

/// Política de fallback de backends GPU del bootstrap (pura, testeable sin
/// GPU: callables inyectables).
pub mod boot;
/// Máquina de estados de los controles táctiles (pura).
pub mod controls;
/// Perfil del dispositivo (propiedades del sistema Android vía FFI del NDK)
/// para el diagnóstico a distancia (Gate 0). La parte pura (formateo) se
/// testea en host; la lectura real solo compila en Android.
pub mod device_info;
/// Logger de diagnóstico a archivo (`/sdcard/Download/luanti-log.txt`): la
/// app se diagnostica a sí misma sin adb (rutas inyectables para tests).
pub mod diag;
/// HUD visible del modo solo (fase 7a): geometría del joystick + botones
/// ROMPER/PONER y fuente bitmap 5×7 — malla 2D pura (testeable en host;
/// `app` la convierte a `lrender::OverlayMesh`).
pub mod hud;
/// Hilo de red: conexión, recepción, reconexión con backoff. El arranque
/// en modo solo NO lo lanza (queda para el switch futuro con servidor).
pub mod net;
/// Raycast voxel DDA cámara→objetivo (pura).
pub mod ray;
/// Sol y cielo día/noche (pura; curva upstream portada).
pub mod sky;
/// Modo solo: mundo local instantáneo generado con `lworldgen` SIN
/// servidor + reloj del día/noche local (pura).
pub mod solo;
/// Mods en el modo solo (ola A2c): `lmods` (Luau) corriendo dentro de
/// `landroid` con el mundo solo como autoridad local — hooks
/// on_generate/on_node_change/on_timer, contenido de mods y hot reload
/// (pura y testeable en host).
pub mod solo_mods;
/// Réplica del mundo + registro CPU de mallas + diffs→mallado + ediciones
/// locales.
pub mod world;

// --- Ruta Android (solo compila en target Android) ---

/// Estado de la app en el hilo del event loop (ventana, surface, renderer,
/// cámara, controles, mundo).
#[cfg(target_os = "android")]
pub mod app;
/// Tienda de mods dentro del APK (Fase 11, capa 3): catalogo + descarga HTTPS
/// verificada e instalacion de paquetes `.lpak` (solo Android).
#[cfg(target_os = "android")]
pub mod mod_store;
/// Login seguro del cliente (Fase 11, capa 3): flujo SRP-6a del telefono
/// para autenticar sin enviar la password en claro (solo Android).
#[cfg(target_os = "android")]
pub mod secure_login;
/// `OwnedWindowHandle`: handle de ventana con `ANativeWindow` propio (RAII).
#[cfg(target_os = "android")]
pub mod window_handle;

/// Filtro de logs por defecto del subscriber de logcat (mismo que el ejemplo
/// known-good: debug general, libs GPU/windowing en info).
#[cfg(target_os = "android")]
pub const DEFAULT_ENV_FILTER: &str =
    "debug,wgpu_hal=info,winit=info,naga=info,android-activity=trace";

/// Punto de entrada nativo de la app (AGDK/GameActivity lo llama vía
/// `System.loadLibrary("main")` → `android.app.lib_name = "main"`).
///
/// Corre en un hilo dedicado del proceso. `android_main` PUEDE llamarse
/// varias veces (Activity destruida y recreada): el estado global (tracing →
/// logcat con paranoid-android) se inicializa con [`OnceLock`], y el segundo
/// intento de construir el `EventLoop` falla (limitación de winit 0.30,
/// documentada en el módulo) — se loguea y se sale limpiamente.
#[cfg(target_os = "android")]
#[allow(dead_code)] // lo llama el lado Java (System.loadLibrary), no el crate.
#[no_mangle]
fn android_main(app: winit::platform::android::activity::AndroidApp) {
    use std::sync::OnceLock;

    use tracing::error;
    use winit::event_loop::EventLoop;
    use winit::platform::android::EventLoopBuilderExtAndroid;

    use app::App;

    // Gate 0 (diagnóstico a distancia): hook de pánico ANTES que nada — un
    // pánico de Rust (cualquier crate: winit, wgpu, lrender, el propio app)
    // queda escrito en el archivo de diagnóstico con su ubicación exacta.
    // En Android el stderr nativo no llega a logcat, así que este hook es la
    // UNica vía de ver un pánico sin adb. No se paniquea dentro del hook
    // (diag::log recupera veneno de mutex por contrato).
    std::panic::set_hook(Box::new(|info| {
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "<payload no legible>".to_string()
        };
        let location = info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_else(|| "<ubicación desconocida>".to_string());
        diag::log(format!(
            "PANIC (pánico de Rust, app no controlada): {payload} en {location}"
        ));
        diag::flush();
    }));

    // NB: android_main puede llamarse varias veces si la Activity se destruye
    // y recrea; el subscriber de tracing solo se inicializa UNA vez (una
    // segunda llamada pánico — mismo workaround que el ejemplo known-good).
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        use tracing_subscriber::prelude::*;

        let filter_layer = tracing_subscriber::EnvFilter::new(DEFAULT_ENV_FILTER);
        let android_layer = paranoid_android::layer(env!("CARGO_PKG_NAME"))
            .with_ansi(false)
            .with_span_events(tracing_subscriber::fmt::format::FmtSpan::CLOSE)
            .with_thread_names(true);
        tracing_subscriber::registry()
            .with(filter_layer)
            .with(android_layer)
            .init();
    });

    // Logger de diagnóstico a archivo (crate::diag): se inicializa una sola
    // vez (OnceLock interno, rutas del dispositivo) y espeja cada línea a
    // logcat. Hito obligatorio: el arranque de android_main queda escrito
    // (flush inmediato) aunque la app muera después.
    let log_file = diag::LOG_FILE;
    diag::log(format!(
        "android_main start ({} v{}); log: {log_file}",
        env!("CARGO_PKG_NAME"),
        env!("CARGO_PKG_VERSION")
    ));
    // Gate 0: perfil del dispositivo (modelo/SoC/Android/ABI) ANTES de
    // cualquier intento GPU — correlaciona cualquier crash con el driver
    // concreto del dispositivo sin necesidad de adb.
    match device_info::profile() {
        Some(profile) => diag::log(format!("device profile: {profile}")),
        None => diag::log("device profile: unavailable (sin propiedades legibles)"),
    }
    diag::flush();

    // El EventLoop solo puede crearse una vez por proceso (winit 0.30); si
    // android_main se llama de nuevo tras recrear la Activity, build() falla
    // y se loguea (documentado en el módulo).
    let event_loop = match EventLoop::with_user_event().with_android_app(app).build() {
        Ok(loop_) => loop_,
        Err(err) => {
            error!(%err, "landroid: no se pudo crear el event loop (¿Activity recreada?)");
            diag::log(format!("event loop creation failed: {err:?} / {err}"));
            diag::flush();
            return;
        }
    };

    // Modo solo: el arranque NO lanza hilo de red. El mundo local se genera
    // en el primer `Resumed` (ver [`app::App`]); el código de red
    // ([`crate::net`] + [`app::spawn_net`]) queda en el crate, testeado,
    // para el switch futuro cuando exista infra de servidor.

    let mut app = App::new();
    if let Err(err) = event_loop.run_app(&mut app) {
        error!(%err, "landroid: error en el event loop");
        diag::log(format!("event loop error: {err:?} / {err}"));
    }
    // Al salir: dejar el log en disco (el proceso Android muere; no hay
    // hilos propios que apagar).
    diag::flush();
}
