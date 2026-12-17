//! Punto de entrada del servidor dedicado `lserver`.
//!
//! Binario delgado: instala `tracing-subscriber` con filtro de entorno
//! (`RUST_LOG`), bindea el listener por defecto (`127.0.0.1:30000`), loguea
//! el puerto real asignado y espera Ctrl-C para un apagado gracioso.
//!
//! El apagado gracioso real lo hace [`lserver::Server::run`]: al recibir
//! Ctrl-C se señaliza su shutdown y se espera a que termine su bucle (esta
//! tarea lo corre en `tokio::spawn` para que `select!` no cancele su
//! futuro). Las conexiones ya aceptadas siguen atendiéndose hasta que
//! terminen; el listener deja de aceptar inmediatamente.

use lserver::{Server, ServerConfig};
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .init();

    let mut server = Server::new(ServerConfig::default());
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
