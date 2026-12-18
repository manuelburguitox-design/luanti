//! Punto de entrada del servidor dedicado `lserver`.
//!
//! Binario delgado: instala `tracing-subscriber` con filtro de entorno
//! (`RUST_LOG`), loguea los núcleos de cómputo en uso (fase 3: el pool de
//! rayon se dimensiona por defecto a los núcleos lógicos y el runtime
//! multi-hilo de tokio reparte las tareas async entre sus workers), CARGA
//! LOS AJUSTES DEL MOTOR (fase 5: [`lsettings::Settings::load_or_default`]
//! sobre `luanti.toml` — archivo ausente o malformado → defaults, el
//! arranque nunca falla—) proyectados con
//! [`lserver::ServerConfig::from_settings`], loguea los flags activos, bindea
//! el listener configurado y espera Ctrl-C para un apagado gracioso.
//!
//! El apagado gracioso real lo hace [`lserver::Server::run`]: al recibir
//! Ctrl-C se señaliza su shutdown y se espera a que termine su bucle (esta
//! tarea lo corre en `tokio::spawn` para que `select!` no cancele su
//! futuro). Las conexiones ya aceptadas siguen atendiéndose hasta que
//! terminen; el listener deja de aceptar inmediatamente.
//!
//! Decisión documentada (fase 5): la carga de ajustes y la construcción de
//! la configuración ocurren AQUÍ (el binario es la política de arranque);
//! [`lserver::Server`] solo respeta los flags que recibe (carga/guardado del
//! mundo en `run`, gates de chat/iluminación en las conexiones). Así los
//! tests y otros embedders construyen su `ServerConfig` a mano sin tocar el
//! filesystem.

use lserver::{Server, ServerConfig};
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;

/// Loguea los núcleos de cómputo en uso al arrancar (fase 3).
///
/// El propietario pidió ver que se usan todos los núcleos ("rendimiento
/// brutal"): el pool global de `rayon` se dimensiona por defecto a los
/// núcleos lógicos del dispositivo (lo usan la generación de terreno y la
/// iluminación, ambas paralelas), y el runtime multi-hilo de tokio reparte
/// las tareas async (conexiones, handshake, streaming, tick de mundo) entre
/// sus workers — tantos como núcleos lógicos por defecto. `unwrap_or(1)`
/// aquí es aceptable (código del binario): si el SO no informa el
/// paralelismo, se loguea 1 y el servidor funciona igual.
fn log_compute_cores() {
    let logical_cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    info!(
        rayon_threads = rayon::current_num_threads(),
        logical_cores,
        tokio_workers = logical_cores,
        "núcleos de cómputo: rayon (generación/iluminación) y tokio (tareas async) \
         usan todos los núcleos lógicos"
    );
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .init();

    log_compute_cores();

    // Fase 5: ajustes del motor (`luanti.toml`). Carga tolerante: archivo
    // ausente o malformado → defaults (todos los flags opt-in apagados); el
    // arranque nunca falla por ajustes. Fase 6 (ola 2): añade auth.enabled,
    // daynight.enabled + time_speed y mods.runtime.
    let settings = lsettings::Settings::load_or_default(lsettings::DEFAULT_CONFIG_PATH);
    let config = ServerConfig::from_settings(&settings);
    info!(
        config_path = lsettings::DEFAULT_CONFIG_PATH,
        bind_addr = %config.bind_addr,
        seed = config.seed,
        gen_radius = config.gen_radius,
        lighting_enabled = config.lighting_enabled,
        chat_enabled = config.chat_enabled,
        save_enabled = config.save_enabled,
        world_dir = %config.world_dir.display(),
        mods_dir = %config.mods_dir.display(),
        auth_enabled = config.auth_enabled,
        daynight_enabled = config.daynight_enabled,
        daynight_time_speed = config.daynight_time_speed,
        mod_runtime = %config.mod_runtime,
        "ajustes activos (toda feature nueva es opt-in: ver luanti.toml)"
    );
    // Fase 6: advertencia de seguridad HONESTA del login en claro (el
    // propietario exige no omitirla): hasta la fase 7 (SRP-6a/TLS) la
    // contraseña viaja sin cifrar por TCP.
    if config.auth_enabled {
        warn!(
            "auth.enabled activo: la contraseña de los jugadores viaja EN CLARO \
             por TCP hasta la fase 7 (SRP-6a/TLS, como el Luanti upstream); en \
             reposo lauth hashea con sha256(salt||password). NO exponga este \
             servidor a redes no confiables"
        );
    }

    let mut server = Server::new(config);
    // En el binario se permite propagar el fallo de bind como salida con
    // código de error: sin listener no hay servidor que salvaguardar.
    let addr = match server.bind().await {
        Ok(addr) => addr,
        Err(err) => {
            error!(%err, addr = %server.config().bind_addr, "no se pudo bindear el listener");
            std::process::exit(1);
        }
    };
    info!(%addr, "lserver listo; Ctrl-C para apagar");
    // Fase 4: el directorio de mods se carga de forma asíncrona en el hilo
    // dedicado de mods que lanza Server::run; los nombres de los mods
    // cargados los loguea ese hilo al terminar la carga.
    info!(
        mods_dir = %server.config().mods_dir.display(),
        "directorio de mods configurado (la carga y los mods cargados se loguean en el hilo de mods)"
    );

    let shutdown = server.shutdown_handle();
    let mut run = tokio::spawn(async move { server.run().await });

    tokio::select! {
        // run() terminó por su cuenta (error de bind interno o shutdown).
        _ = &mut run => {}
        // Ctrl-C: señalizar el shutdown y dejar que run() termine su bucle.
        _ = wait_for_ctrl_c() => {
            info!("Ctrl-C recibido; apagando con gracia");
            shutdown.notify_one();
        }
    }

    // Ambas ramas convergen aquí: esperar el resultado final de run().
    await_server(run).await;
}

/// Espera la tarea del servidor y termina el programa según su resultado.
///
/// En el binario se permite `std::process::exit` con código 1 ante errores:
/// no hay nada que limpiar más allá del propio runtime.
async fn await_server(run: tokio::task::JoinHandle<lcore::Result<()>>) {
    match run.await {
        Ok(Ok(())) => info!("servidor apagado limpiamente"),
        Ok(Err(err)) => {
            error!(%err, "el servidor terminó con error");
            std::process::exit(1);
        }
        Err(err) => {
            error!(%err, "la tarea del servidor paniqueó");
            std::process::exit(1);
        }
    }
}

/// Espera la señal Ctrl-C (SIGINT) sin pánico.
///
/// Si la plataforma no permite instalar el manejador de señales, se loguea
/// y esta rama queda pendiendo para que `run()` termine el programa.
async fn wait_for_ctrl_c() {
    match tokio::signal::ctrl_c().await {
        Ok(()) => {}
        Err(err) => {
            warn!(%err, "no se pudo instalar el manejador de Ctrl-C");
            std::future::pending::<()>().await;
        }
    }
}
