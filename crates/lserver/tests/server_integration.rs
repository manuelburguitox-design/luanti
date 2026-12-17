//! Test de integración del servidor dedicado.
//!
//! Levanta un `Server` en `127.0.0.1:0` (puerto efímero), conecta por TCP,
//! manda `TOSERVER_INIT` (frame de `lnet`) y asierta que la respuesta es
//! `TOCLIENT_HELLO` (sucesor del obsoleto `TOCLIENT_INIT`, ver
//! [`lnet::commands`]) con payload decodificable. Todos los esperas de red
//! llevan `tokio::time::timeout` para que el test nunca se cuelgue.
//!
//! Los `unwrap`/`expect` son aceptables aquí (tests): si fallan, el test
//! debe fallar ruidosamente, no colgarse ni pasar desapercibido.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use lnet::{
    decode_frame, decode_message, encode_frame, ToClientHello, ToServerInit, TOCLIENT_HELLO,
    TOSERVER_INIT,
};
use lserver::{Server, ServerConfig};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::Notify;
use tokio::task::JoinSet;
use tokio::time::timeout;

/// Timeout global de cada operación de red del test.
const IO_TIMEOUT: Duration = Duration::from_secs(5);

/// `TOSERVER_INIT` de ejemplo que envían los clientes de prueba.
fn sample_init() -> ToServerInit {
    ToServerInit {
        serialization_ver: 1,
        compression_modes: 0,
        min_proto_version: 1,
        max_proto_version: 7,
        player_name: "alice".to_owned(),
    }
}

/// Servidor de prueba en marcha: dirección real, join set de su tarea y
/// manija de shutdown.
struct TestServer {
    addr: SocketAddr,
    task: JoinSet<()>,
    shutdown: Arc<Notify>,
}

impl TestServer {
    /// Levanta el servidor en puerto efímero y espera a que acepte.
    async fn spawn() -> Self {
        let mut server = Server::new(ServerConfig::with_port(0));
        // En tests se permite expect: si el bind falla, no hay nada que probar.
        let addr = server.bind().await.expect("bind en puerto efímero");
        let shutdown = server.shutdown_handle();
        let mut task = JoinSet::new();
        task.spawn(async move {
            if let Err(err) = server.run().await {
                eprintln!("server run terminó con error: {err}");
            }
        });
        Self {
            addr,
            task,
            shutdown,
        }
    }

    /// Apagado gracioso: señaliza, espera la tarea con timeout y exige
    /// salida limpia (sin pánico y sin error).
    async fn stop(mut self) {
        self.shutdown.notify_one();
        let joined = timeout(IO_TIMEOUT, self.task.join_next())
            .await
            .expect("timeout apagando el servidor");
        joined
            .expect("la tarea del servidor no debe devolver None")
            .expect("la tarea del servidor no debe paniquear");
    }
}

/// Conecta con timeout.
async fn connect(addr: SocketAddr) -> TcpStream {
    timeout(IO_TIMEOUT, TcpStream::connect(addr))
        .await
        .expect("timeout conectando")
        .expect("conexión rechazada")
}

/// Escribe un frame de lnet precedido de su longitud `u16` BE, con timeout.
async fn send_frame<W>(write: &mut W, frame: &[u8])
where
    W: AsyncWrite + Unpin,
{
    let mut wire = Vec::with_capacity(frame.len() + 2);
    wire.extend_from_slice(&(frame.len() as u16).to_be_bytes());
    wire.extend_from_slice(frame);
    timeout(IO_TIMEOUT, write.write_all(&wire))
        .await
        .expect("timeout escribiendo")
        .expect("escribir frame");
    timeout(IO_TIMEOUT, write.flush())
        .await
        .expect("timeout flush")
        .expect("flush");
}

/// Lee un frame de lnet (prefijo de longitud `u16` BE), con timeout.
async fn recv_frame<R>(read: &mut R) -> Vec<u8>
where
    R: AsyncRead + Unpin,
{
    let mut len_buf = [0u8; 2];
    timeout(IO_TIMEOUT, read.read_exact(&mut len_buf))
        .await
        .expect("timeout leyendo longitud")
        .expect("lectura de longitud");
    let len = u16::from_be_bytes(len_buf);
    let mut frame = vec![0u8; usize::from(len)];
    timeout(IO_TIMEOUT, read.read_exact(&mut frame))
        .await
        .expect("timeout leyendo frame")
        .expect("lectura de frame");
    frame
}

/// Handshake feliz: TOSERVER_INIT → TOCLIENT_HELLO.
#[tokio::test]
async fn init_handshake_returns_toclient_hello() {
    let server = TestServer::spawn().await;
    let stream = connect(server.addr).await;
    let (mut read, mut write) = stream.into_split();

    // Mandar TOSERVER_INIT (frame de lnet) con timeout.
    let init = sample_init();
    send_frame(
        &mut write,
        &encode_frame(TOSERVER_INIT, &init).expect("encode"),
    )
    .await;

    // Leer respuesta y asertar id correcto + payload decodificable.
    let reply = recv_frame(&mut read).await;
    let (cmd, payload) = decode_frame(&reply).expect("respuesta malformada");
    assert_eq!(
        cmd, TOCLIENT_HELLO,
        "el servidor debe responder TOCLIENT_HELLO"
    );
    // El payload debe ser bincode decodificable como ToClientHello.
    let hello: ToClientHello =
        decode_message(&payload).expect("payload TOCLIENT_HELLO no decodificable");
    // Fase 1: el servidor ecoea el máximo de protocolo del cliente y el
    // nombre del jugador; sin compresión ni métodos de auth.
    assert_eq!(hello.proto_version, init.max_proto_version);
    assert_eq!(hello.legacy_player_name_casing, init.player_name);
    assert_eq!(hello.compression_mode, 0);
    assert_eq!(hello.auth_methods, 0);

    drop(write);
    drop(read);
    server.stop().await;
}

/// Comando desconocido: el servidor loguea y cierra la conexión
/// limpiamente (EOF), sin tumbarse; otros clientes siguen atendidos.
#[tokio::test]
async fn unknown_command_closes_connection() {
    let server = TestServer::spawn().await;
    let stream = connect(server.addr).await;
    let (mut read, mut write) = stream.into_split();

    send_frame(&mut write, &encode_frame(0xFFFF, &()).expect("encode")).await;

    // La respuesta debe ser EOF inmediato (conexión cerrada por el server).
    let mut buf = [0u8; 16];
    let n = timeout(IO_TIMEOUT, read.read(&mut buf))
        .await
        .expect("timeout esperando cierre")
        .expect("lectura");
    assert_eq!(n, 0, "se esperaba EOF tras comando desconocido");

    drop(write);
    drop(read);

    // El servidor sigue vivo: un cliente nuevo puede hacer el handshake.
    let stream2 = connect(server.addr).await;
    let (mut read2, mut write2) = stream2.into_split();
    send_frame(
        &mut write2,
        &encode_frame(TOSERVER_INIT, &sample_init()).expect("encode"),
    )
    .await;
    let reply = recv_frame(&mut read2).await;
    let (cmd, _) = decode_frame(&reply).expect("respuesta malformada");
    assert_eq!(cmd, TOCLIENT_HELLO);
    drop(write2);
    drop(read2);

    server.stop().await;
}

/// Payload de `TOSERVER_INIT` inválido (error de decoding): la conexión
/// muere sola y el servidor continúa aceptando clientes.
#[tokio::test]
async fn invalid_init_payload_closes_connection() {
    let server = TestServer::spawn().await;
    let stream = connect(server.addr).await;
    let (mut read, mut write) = stream.into_split();

    // Frame con id correcto pero payload que no decodifica como ToServerInit.
    send_frame(
        &mut write,
        &encode_frame(TOSERVER_INIT, &"payload basura").expect("encode"),
    )
    .await;

    let mut buf = [0u8; 16];
    let n = timeout(IO_TIMEOUT, read.read(&mut buf))
        .await
        .expect("timeout esperando cierre")
        .expect("lectura");
    assert_eq!(n, 0, "se esperaba EOF tras payload inválido");
    drop(write);
    drop(read);

    // El servidor sigue vivo.
    let stream2 = connect(server.addr).await;
    let (mut read2, mut write2) = stream2.into_split();
    send_frame(
        &mut write2,
        &encode_frame(TOSERVER_INIT, &sample_init()).expect("encode"),
    )
    .await;
    let reply = recv_frame(&mut read2).await;
    let (cmd, _) = decode_frame(&reply).expect("respuesta malformada");
    assert_eq!(cmd, TOCLIENT_HELLO);
    drop(write2);
    drop(read2);

    server.stop().await;
}

/// Frame malformado (longitud que miente): la conexión muere sola y el
/// servidor continúa aceptando clientes.
#[tokio::test]
async fn malformed_frame_closes_connection() {
    let server = TestServer::spawn().await;
    let stream = connect(server.addr).await;
    let mut write = stream.into_split().1;

    // Cabecera de frame que promete 1000 bytes que nunca llegan.
    let bogus_len = 1000u16;
    timeout(IO_TIMEOUT, write.write_all(&bogus_len.to_be_bytes()))
        .await
        .expect("timeout escribiendo")
        .expect("escribir");
    timeout(IO_TIMEOUT, write.flush())
        .await
        .expect("timeout flush")
        .expect("flush");
    // Al cerrar nuestro extremo, el read_exact del servidor falla con EOF.
    drop(write);

    // El servidor debe seguir vivo: un cliente nuevo hace el handshake.
    let stream2 = connect(server.addr).await;
    let (mut read2, mut write2) = stream2.into_split();
    send_frame(
        &mut write2,
        &encode_frame(TOSERVER_INIT, &sample_init()).expect("encode"),
    )
    .await;
    let reply = recv_frame(&mut read2).await;
    let (cmd, _) = decode_frame(&reply).expect("respuesta malformada");
    assert_eq!(cmd, TOCLIENT_HELLO);
    drop(write2);
    drop(read2);

    server.stop().await;
}
