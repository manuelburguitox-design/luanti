//! Servidor dedicado: listener TCP, mapa del mundo y manejo de conexiones.

use std::net::SocketAddr;
use std::sync::Arc;

use lcore::{Error, Result};
use lmap::Map;
use lnet::{
    command_name, decode_frame, decode_message, encode_frame, ToClientHello, ToServerInit,
    TOCLIENT_HELLO, TOSERVER_INIT,
};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tracing::{debug, error, info, warn};

use crate::config::ServerConfig;
use crate::framing;

/// Servidor dedicado del motor.
///
/// Posee el [`Map`] del mundo y la [`ServerConfig`] (dirección de bind). El
/// listener TCP se crea con [`Server::bind`]; [`Server::run`] acepta
/// conexiones concurrentemente (una tarea tokio por conexión con
/// `tokio::spawn`) hasta que se señaliza el apagado con [`Server::shutdown`]
/// o [`Server::shutdown_handle`].
///
/// Ninguna entrada de un cliente puede provocar pánico: todo error se
/// loguea y la conexión muere sola.
pub struct Server {
    config: ServerConfig,
    map: Map,
    shutdown: Arc<Notify>,
    listener: Option<TcpListener>,
}

impl Server {
    /// Crea un servidor con la configuración dada.
    ///
    /// El listener no se bindea hasta [`Server::bind`] o [`Server::run`].
    pub fn new(config: ServerConfig) -> Self {
        Self {
            config,
            map: Map::new(),
            shutdown: Arc::new(Notify::new()),
            listener: None,
        }
    }

    /// Configuración actual del servidor.
    pub fn config(&self) -> &ServerConfig {
        &self.config
    }

    /// Acceso de sólo lectura al mapa del mundo.
    pub fn map(&self) -> &Map {
        &self.map
    }

    /// Bindea el listener TCP en `config.bind_addr` y devuelve la dirección
    /// real asignada.
    ///
    /// Con puerto `0` en la config, la dirección devuelta incluye el puerto
    /// efímero que asignó el sistema operativo (útil en tests).
    pub async fn bind(&mut self) -> Result<SocketAddr> {
        let listener = TcpListener::bind(self.config.bind_addr).await?;
        let addr = listener.local_addr()?;
        self.listener = Some(listener);
        Ok(addr)
    }

    /// Dirección real del listener, si ya fue bindeado.
    pub fn local_addr(&self) -> Option<SocketAddr> {
        self.listener.as_ref().and_then(|l| l.local_addr().ok())
    }

    /// Clon del [`Notify`] de apagado.
    ///
    /// Útil para señalizar el shutdown desde otro contexto, por ejemplo
    /// tras mover el `Server` dentro de una tarea con `tokio::spawn` (como
    /// hacen los tests). `Notify::notify_one` guarda un permiso, así que
    /// no hay carrera aunque [`Server::run`] aún no esté esperando.
    pub fn shutdown_handle(&self) -> Arc<Notify> {
        Arc::clone(&self.shutdown)
    }

    /// Señaliza el apagado gracioso: [`Server::run`] termina su bucle, deja
    /// de aceptar conexiones y devuelve `Ok`.
    pub fn shutdown(&self) {
        self.shutdown.notify_one();
    }

    /// Bucle principal del servidor.
    ///
    /// Si aún no hay listener, bindea con `config.bind_addr`. Acepta
    /// conexiones concurrentemente con `tokio::spawn` hasta recibir la
    /// señal de shutdown ([`Server::shutdown`]). Los errores de aceptación
    /// se loguean y se reintenta; nunca hacen pánico.
    pub async fn run(&mut self) -> Result<()> {
        let listener = match self.listener.take() {
            Some(listener) => listener,
            None => TcpListener::bind(self.config.bind_addr).await?,
        };
        let addr = listener.local_addr()?;
        info!(%addr, "lserver escuchando conexiones");

        loop {
            tokio::select! {
                accepted = listener.accept() => {
                    match accepted {
                        Ok((stream, peer)) => {
                            debug!(%peer, "conexión entrante");
                            tokio::spawn(async move {
                                if let Err(err) = serve_client(stream).await {
                                    warn!(%peer, %err, "conexión terminada");
                                }
                            });
                        }
                        Err(err) => {
                            // Error transitorio de aceptación: loguear y
                            // seguir el bucle (nunca tumbar el servidor).
                            error!(%err, "fallo aceptando conexión");
                        }
                    }
                }
                _ = self.shutdown.notified() => {
                    info!("señal de shutdown recibida");
                    break;
                }
            }
        }
        info!("lserver detenido");
        Ok(())
    }
}

/// Atiende una conexión de cliente hasta que el cliente desconecta, manda un
/// comando desconocido o envía un frame malformado.
///
/// Devuelve `Ok(())` si la conexión terminó limpiamente (EOF del cliente) y
/// `Err` si hubo protocolo inválido o error de E/S; el llamador sólo loguea
/// el resultado.
async fn serve_client(stream: TcpStream) -> Result<()> {
    let (reader, writer) = stream.into_split();
    let mut reader = reader;
    let mut writer = writer;

    loop {
        let frame = framing::read_frame(&mut reader).await?;
        let (cmd, payload) =
            decode_frame(&frame).map_err(|err| Error::Protocol(err.to_string()))?;

        match cmd {
            TOSERVER_INIT => {
                // El payload debe ser un ToServerInit válido; si no, es un
                // error de decoding: se loguea y la conexión muere.
                let init: ToServerInit = decode_message(&payload).map_err(|err| {
                    Error::Protocol(format!("invalid TOSERVER_INIT payload: {err}"))
                })?;
                info!(
                    player = %init.player_name,
                    "handshake: TOSERVER_INIT recibido, respondiendo TOCLIENT_HELLO"
                );
                let reply = encode_frame(TOCLIENT_HELLO, &build_hello(&init))?;
                framing::write_frame(&mut writer, &reply).await?;
            }
            unknown => {
                // Fase 1: sólo se conoce el handshake; cualquier otro id
                // cierra la conexión limpiamente.
                warn!(
                    cmd = unknown,
                    name = command_name(unknown),
                    "id de comando desconocido"
                );
                return Err(Error::Protocol(format!(
                    "unknown command id {unknown} ({})",
                    command_name(unknown)
                )));
            }
        }
    }
}

/// Construye el `TOCLIENT_HELLO` de respuesta a un `TOSERVER_INIT`.
///
/// Fase 1 (subset mínimo del handshake): no hay compuerta de versión ni
/// autenticación, así que el servidor despliega serialización 1, sin
/// compresión, sin métodos de auth y ecoea el máximo de protocolo que
/// declara el cliente; la negociación real (y el rechazo con
/// `TOCLIENT_ACCESS_DENIED` cuando no hay intersección) es objetivo de la
/// fase 2 según `NOTES.md`. `legacy_player_name_casing` devuelve el nombre
/// del cliente tal cual hasta que exista el hash de auth legacy.
fn build_hello(client: &ToServerInit) -> ToClientHello {
    ToClientHello {
        serialization_ver: 1,
        compression_mode: 0,
        proto_version: client.max_proto_version,
        auth_methods: 0,
        legacy_player_name_casing: client.player_name.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::{timeout, Duration};

    /// `bind` en puerto 0 devuelve una dirección real con puerto efímero.
    #[tokio::test]
    async fn bind_returns_ephemeral_addr() {
        let mut server = Server::new(ServerConfig::with_port(0));
        let addr = server.bind().await.expect("bind debe funcionar");
        assert_ne!(addr.port(), 0, "el SO debe asignar puerto efímero");
        assert!(addr.ip().is_loopback());
        assert_eq!(server.local_addr(), Some(addr));
    }

    /// Shutdown antes de que run() empiece a esperar: el permiso guardado
    /// por `Notify` hace que run() termine inmediatamente (sin carrera),
    /// incluso cuando run() debe bindear el listener por su cuenta.
    #[tokio::test]
    async fn shutdown_before_run_stops_it() {
        let mut server = Server::new(ServerConfig::with_port(0));
        server.bind().await.expect("bind");
        server.shutdown();
        timeout(Duration::from_secs(2), server.run())
            .await
            .expect("run debe terminar tras shutdown")
            .expect("run Ok");
    }

    /// run() sin bind previo: bindea internamente y, con shutdown ya
    /// señalizado, termina sin colgarse.
    #[tokio::test]
    async fn run_binds_when_unbound() {
        let mut server = Server::new(ServerConfig::with_port(0));
        let shutdown = server.shutdown_handle();
        shutdown.notify_one(); // permiso guardado: no hay carrera
        let handle = tokio::spawn(async move { server.run().await });
        timeout(Duration::from_secs(2), handle)
            .await
            .expect("run debe terminar")
            .expect("la tarea no debe paniquear")
            .expect("run Ok");
    }
}
