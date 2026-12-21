//! Tests de integración de la fase 5 (ola 2): los gates de settings del
//! servidor sobre el cable real.
//!
//! Levantan un `Server` real en `127.0.0.1:0` con la configuración de cada
//! test y conectan con **TcpStream crudo** + frames de `lnet` (mismo camino
//! que `server_integration.rs`; `lclient` NO se usa aquí porque su
//! `send_chat` lo escribe otro agente en paralelo):
//!
//! 1. **Chat con `chat_enabled` activo**: handshake completo →
//!    `TOSERVER_CHAT_MESSAGE` con sender falso → el cliente recibe
//!    `TOCLIENT_CHAT_MESSAGE` con el sender CORREGIDO al jugador
//!    autenticado; contenido > 512 bytes → denegado en silencio (el
//!    siguiente chat válido sí llega) y el servidor sigue vivo.
//! 2. **Chat con `chat_enabled` inactivo (default)**: el mensaje se ignora
//!    (sin difusión, la conexión NO se cierra) y el servidor sigue
//!    atendiendo.
//! 3. **Iluminación**: con `lighting_enabled` activo los bloques del spawn
//!    que recibe el cliente llevan luz en `param1` (nodos expuestos sobre la
//!    superficie); con el flag inactivo `param1` llega intacto (0).
//! 4. **Persistencia**: con `world.save_enabled` activo y `world_dir`
//!    temporal, el shutdown guarda archivos `.bin` (asiért un nodo editado
//!    vía `lpersist`) y un segundo servidor con el mismo `world_dir` streamea
//!    el mundo cargado. Con el flag inactivo, cero escrituras en disco.
//!
//! Los `unwrap`/`expect` son aceptables aquí (tests): si fallan, el test
//! debe fallar ruidosamente, no colgarse ni pasar desapercibido. Todos los
//! esperas llevan timeouts.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use lcore::V3S;
use lmap::MapBlock;
use lnet::{
    decode_frame, decode_message, encode_frame, ToClientAddNode, ToClientAuthAccept,
    ToClientBlockData, ToClientChatMessage, ToClientHello, ToServerChatMessage, ToServerEditNode,
    ToServerInit, ToServerInit2, TOCLIENT_ADDNODE, TOCLIENT_AUTH_ACCEPT, TOCLIENT_BLOCKDATA,
    TOCLIENT_CHAT_MESSAGE, TOCLIENT_HELLO, TOCLIENT_INVENTORY, TOSERVER_CHAT_MESSAGE,
    TOSERVER_EDIT_NODE, TOSERVER_INIT, TOSERVER_INIT2,
};
use lserver::{Server, ServerConfig};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::Notify;
use tokio::task::JoinSet;
use tokio::time::timeout;

/// Timeout global de cada operación de red del test.
const IO_TIMEOUT: Duration = Duration::from_secs(10);

/// Ventana de "silencio": transcurrida sin frames, se asume que el servidor
/// no difundirá nada más (los bloques del spawn llegan en milisegundos; el
/// margen cubre pausas de planificador del runner de CI).
const QUIET: Duration = Duration::from_millis(2000);

/// Posición de la edición de prueba: piedra en (12, 60, 12) — siempre aire
/// en el modelo de terreno de `lworldgen` (alturas 24..=56). Su bloque es
/// (0, 3, 0) con coords locales (12, 12, 12).
const EDIT_POS: V3S = V3S::new(12, 60, 12);
const EDIT_BLOCK: V3S = V3S::new(0, 3, 0);
const EDIT_LOCAL: V3S = V3S::new(12, 12, 12);

/// Servidor de prueba en marcha: dirección real, join set de su tarea y
/// manija de shutdown.
struct TestServer {
    addr: SocketAddr,
    task: JoinSet<()>,
    shutdown: Arc<Notify>,
}

impl TestServer {
    /// Levanta el servidor con la configuración dada en puerto efímero y
    /// espera a que acepte (el bind es síncrono con respecto al test; la
    /// carga del mundo persistido ocurre dentro de `run`, ANTES del bucle
    /// de aceptación, así que las conexiones encoladas esperan a que el
    /// mundo esté cargado).
    async fn spawn(config: ServerConfig) -> Self {
        let mut server = Server::new(config);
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
    /// salida limpia. El guardado del mundo (gate `save_enabled`) ocurre
    /// dentro de `run` ANTES de que la tarea termine, así que al retornar
    /// este método el disco ya reflejar el shutdown.
    async fn stop(mut self) {
        self.shutdown.notify_one();
        self.shutdown.notify_waiters();
        let joined = timeout(IO_TIMEOUT, self.task.join_next())
            .await
            .expect("timeout apagando el servidor");
        joined
            .expect("la tarea del servidor no debe devolver None")
            .expect("la tarea del servidor no debe paniquear");
    }
}

/// Directorio temporal único por test (sin crate `tempfile`):
/// `temp_dir()/lserver-settings-<pid>-<contador>-<tag>`.
fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("lserver-settings-{tag}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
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

/// Handshake completo hasta INIT2: TOSERVER_INIT → TOCLIENT_HELLO +
/// TOCLIENT_AUTH_ACCEPT (asiértados) → TOSERVER_INIT2 enviado.
async fn handshake<R, W>(read: &mut R, write: &mut W, player: &str)
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let init = ToServerInit {
        serialization_ver: 1,
        compression_modes: 0,
        min_proto_version: 1,
        max_proto_version: 7,
        player_name: player.to_owned(),
        api_version: lcore::API_VERSION,
    };
    send_frame(write, &encode_frame(TOSERVER_INIT, &init).expect("encode")).await;

    let reply = recv_frame(read).await;
    let (cmd, payload) = decode_frame(&reply).expect("respuesta malformada");
    assert_eq!(cmd, TOCLIENT_HELLO, "HELLO debe ser el primer frame");
    let _hello: ToClientHello = decode_message(&payload).expect("HELLO no decodificable");

    let reply = recv_frame(read).await;
    let (cmd, payload) = decode_frame(&reply).expect("respuesta malformada");
    assert_eq!(
        cmd, TOCLIENT_AUTH_ACCEPT,
        "AUTH_ACCEPT debe seguir al HELLO"
    );
    let _accept: ToClientAuthAccept =
        decode_message(&payload).expect("AUTH_ACCEPT no decodificable");

    send_frame(
        write,
        &encode_frame(TOSERVER_INIT2, &ToServerInit2 { lang: None }).expect("encode"),
    )
    .await;
}

/// Envía un `TOSERVER_CHAT_MESSAGE`.
async fn send_chat<W>(write: &mut W, sender: &str, content: &str)
where
    W: AsyncWrite + Unpin,
{
    let msg = ToServerChatMessage {
        sender: sender.to_owned(),
        content: content.to_owned(),
    };
    send_frame(
        write,
        &encode_frame(TOSERVER_CHAT_MESSAGE, &msg).expect("encode"),
    )
    .await;
}

/// Envía un `TOSERVER_EDIT_NODE`.
async fn send_edit<W>(write: &mut W, pos: V3S, content: &str)
where
    W: AsyncWrite + Unpin,
{
    let msg = ToServerEditNode {
        pos,
        content: content.to_owned(),
    };
    send_frame(
        write,
        &encode_frame(TOSERVER_EDIT_NODE, &msg).expect("encode"),
    )
    .await;
}

/// Lee frames hasta el primer `TOCLIENT_CHAT_MESSAGE` (otros comandos —los
/// bloques del spawn— van delante) y devuelve su payload decodificado.
async fn recv_chat<R>(read: &mut R) -> ToClientChatMessage
where
    R: AsyncRead + Unpin,
{
    loop {
        let frame = recv_frame(read).await;
        let (cmd, payload) = decode_frame(&frame).expect("frame malformado");
        if cmd == TOCLIENT_CHAT_MESSAGE {
            return decode_message(&payload).expect("CHAT_MESSAGE no decodificable");
        }
    }
}

/// Lee frames hasta el primer `TOCLIENT_ADDNODE` (los bloques del spawn van
/// delante) y devuelve su payload decodificado.
async fn recv_addnode<R>(read: &mut R) -> ToClientAddNode
where
    R: AsyncRead + Unpin,
{
    loop {
        let frame = recv_frame(read).await;
        let (cmd, payload) = decode_frame(&frame).expect("frame malformado");
        if cmd == TOCLIENT_ADDNODE {
            return decode_message(&payload).expect("ADDNODE no decodificable");
        }
    }
}

/// Lee frames hasta el primer `TOCLIENT_BLOCKDATA` y devuelve su payload
/// decodificado.
async fn recv_blockdata<R>(read: &mut R) -> ToClientBlockData
where
    R: AsyncRead + Unpin,
{
    loop {
        let frame = recv_frame(read).await;
        let (cmd, payload) = decode_frame(&frame).expect("frame malformado");
        if cmd == TOCLIENT_BLOCKDATA {
            return decode_message(&payload).expect("BLOCKDATA no decodificable");
        }
    }
}

/// Drena frames hasta `QUIET` de silencio; devuelve los bloques recibidos
/// (pos → bloque decodificado con `deserialize_bulk(2, 1)`). El snapshot
/// inicial de inventario de la ola 3 (`TOCLIENT_INVENTORY`, que el servidor
/// envía tras el streaming) se tolera y se descarta; CUALQUIER otro comando
/// no bloque es fallo del test en estos casos (nadie más difunde).
async fn drain_blocks<R>(read: &mut R) -> HashMap<V3S, MapBlock>
where
    R: AsyncRead + Unpin,
{
    let mut blocks = HashMap::new();
    loop {
        let mut len_buf = [0u8; 2];
        match timeout(QUIET, read.read_exact(&mut len_buf)).await {
            Err(_) => break, // silencio: fin del stream
            Ok(Err(err)) => panic!("error de lectura drenando: {err}"),
            Ok(Ok(_)) => {}
        }
        let len = u16::from_be_bytes(len_buf);
        let mut frame = vec![0u8; usize::from(len)];
        timeout(IO_TIMEOUT, read.read_exact(&mut frame))
            .await
            .expect("timeout leyendo frame")
            .expect("lectura de frame");
        let (cmd, payload) = decode_frame(&frame).expect("frame malformado");
        if cmd == TOCLIENT_INVENTORY {
            // Ola 3: snapshot inicial del inventario de la conexión (llega
            // detrás de los bloques del streaming). Estos tests no usan el
            // inventario: se descarta.
            continue;
        }
        assert_eq!(cmd, TOCLIENT_BLOCKDATA, "comando inesperado drenando");
        let data: ToClientBlockData = decode_message(&payload).expect("BLOCKDATA no decodificable");
        let mut block = MapBlock::new();
        block
            .deserialize_bulk(&data.data, 2, 1)
            .expect("bulk no decodificable");
        blocks.insert(data.pos, block);
    }
    blocks
}

/// Asiért silencio: transcurrido `quiet` sin recibir NINGÚN byte (ni frames
/// ni EOF: la conexión sigue abierta).
async fn expect_silence<R>(read: &mut R, quiet: Duration)
where
    R: AsyncRead + Unpin,
{
    let mut buf = [0u8; 1];
    match timeout(quiet, read.read(&mut buf)).await {
        Err(_) => {} // silencio esperado
        Ok(Ok(0)) => panic!("el servidor cerró la conexión (se esperaba silencio)"),
        Ok(Ok(_)) => panic!("el servidor envió datos inesperados (se esperaba silencio)"),
        Ok(Err(err)) => panic!("error de lectura inesperado: {err}"),
    }
}

/// 1. CHAT ACTIVO: el mensaje con sender falso se difunde con el sender
/// CORREGIDO al jugador autenticado; el contenido > 512 bytes se deniega en
/// silencio (el chat válido posterior sí llega) y el servidor sigue vivo.
#[tokio::test]
async fn chat_enabled_broadcasts_corrected_sender_and_denies_oversized() {
    let server = TestServer::spawn(ServerConfig::with_port(0).with_chat_enabled(true)).await;
    let stream = connect(server.addr).await;
    let (mut read, mut write) = stream.into_split();
    handshake(&mut read, &mut write, "alice").await;

    // Sender falso ("mallory") → la difusión lleva "alice" (autenticado).
    send_chat(&mut write, "mallory", "hola mundo").await;
    // Contenido de 513 bytes (> 512): denegado en silencio…
    let oversized = "x".repeat(513);
    send_chat(&mut write, "alice", &oversized).await;
    // …y el chat válido posterior SÍ llega: si el denegado se hubiera
    // difundido, este primer slot sería el de 513 bytes.
    send_chat(&mut write, "alice", "segundo").await;

    let first = recv_chat(&mut read).await;
    assert_eq!(
        first.sender, "alice",
        "el sender debe corregirse al jugador autenticado de la conexión"
    );
    assert_eq!(first.content, "hola mundo");

    let second = recv_chat(&mut read).await;
    assert_eq!(
        second.content, "segundo",
        "el mensaje de 513 bytes no debe difundirse (el siguiente slot es el válido)"
    );

    // Tras el último chat: silencio (nada más se difundió).
    expect_silence(&mut read, QUIET).await;

    drop(write);
    drop(read);

    // El servidor sigue vivo: un cliente nuevo completa el handshake.
    let stream2 = connect(server.addr).await;
    let (mut read2, mut write2) = stream2.into_split();
    handshake(&mut read2, &mut write2, "bob").await;
    drop(write2);
    drop(read2);

    server.stop().await;
}

/// 2. CHAT INACTIVO (default): el mensaje se loguea e ignora — sin
/// difusión y SIN cierre de conexión— y el servidor sigue atendiendo.
#[tokio::test]
async fn chat_disabled_ignores_messages_and_server_survives() {
    let server = TestServer::spawn(ServerConfig::with_port(0)).await; // chat off
    let stream = connect(server.addr).await;
    let (mut read, mut write) = stream.into_split();
    handshake(&mut read, &mut write, "alice").await;

    // Drena los bloques del spawn (todo lo que va a llegar por ahora).
    let blocks = drain_blocks(&mut read).await;
    assert!(!blocks.is_empty(), "el spawn debe streamearse");

    // Mensajes de chat: ignorados (sin difusión). La conexión NO se cierra
    // (expect_silence asiért también que no llega EOF).
    send_chat(&mut write, "alice", "hola").await;
    expect_silence(&mut read, QUIET).await;
    send_chat(&mut write, "alice", "¿sigues ahí?").await;
    expect_silence(&mut read, QUIET).await;

    drop(write);
    drop(read);

    // El servidor sigue vivo: un cliente nuevo completa el handshake.
    let stream2 = connect(server.addr).await;
    let (mut read2, mut write2) = stream2.into_split();
    handshake(&mut read2, &mut write2, "bob").await;
    drop(write2);
    drop(read2);

    server.stop().await;
}

/// 3a. ILUMINACIÓN ACTIVA: los bloques del spawn que recibe el cliente
/// llevan la luz diurna en `param1`: el nodo expuesto sobre la superficie de
/// la columna (0,0) tiene `param1 != 0` y los bloques inferiores (todo
/// bedrock/piedra, opacos) llegan oscuros (0).
#[tokio::test]
async fn lighting_enabled_streams_lit_spawn_blocks() {
    let server = TestServer::spawn(ServerConfig::with_port(0).with_lighting_enabled(true)).await;
    let stream = connect(server.addr).await;
    let (mut read, mut write) = stream.into_split();
    handshake(&mut read, &mut write, "alice").await;
    let blocks = drain_blocks(&mut read).await;
    drop(write);
    drop(read);

    assert!(!blocks.is_empty(), "el spawn debe streamearse");

    // Bloques inferiores (by = 0): bedrock/stone son opacos → param1 = 0.
    // La ola A2a talla cuevas en la piedra: el aire de una cueva puede llevar
    // luz, pero un nodo SÓLIDO nunca debe llevarla.
    let mut contents = lmap::ContentDefinitions::new();
    lworldgen::register_contents(&mut contents).expect("registro de contenidos");
    let is_opaque = llight::is_opaque_from_contents(&contents);
    for (pos, block) in &blocks {
        if pos.y == 0 {
            for node in block.nodes() {
                if is_opaque(node.content()) {
                    assert_eq!(
                        node.param1,
                        0,
                        "el nodo sólido {} de {pos} debe llegar oscuro",
                        node.content()
                    );
                }
            }
        }
    }

    // Columna (0,0): el nodo sobre la superficie de la esquina (aire o agua,
    // no opacos) recibe sol → param1 != 0. Se salta el único caso inestable
    // del modelo (la superficie justo en el techo del bloque; el nodo de
    // encima viviría en el bloque siguiente): en ese caso se asiért la
    // alternativa robusta (algún nodo iluminado en el lote).
    let gen = lworldgen::TerrainGenerator::new(&lworldgen::WorldGenSettings {
        seed: 0,
        ..Default::default()
    });
    let h = i32::from(gen.surface_height(0, 0));
    let top = h.div_euclid(16);
    let local_surface = h.rem_euclid(16);
    if local_surface < 15 {
        let block = blocks
            .get(&V3S::new(0, top as i16, 0))
            .unwrap_or_else(|| panic!("el cliente debe recibir el bloque tope (0,{top},0)"));
        let node = block
            .get_node(V3S::new(0, local_surface as i16 + 1, 0))
            .expect("coordenada local válida");
        assert_ne!(
            node.param1, 0,
            "el nodo sobre la superficie de la columna (0,0) debe llevar luz (h={h})"
        );
    } else {
        assert!(
            blocks
                .values()
                .any(|b| b.nodes().iter().any(|n| n.param1 != 0)),
            "algún nodo del spawn debe llevar luz"
        );
    }

    server.stop().await;
}

/// 3b. ILUMINACIÓN INACTIVA (default): los bloques del spawn llegan con
/// `param1` intacto (0 en todos sus nodos): comportamiento de las fases
/// 3-4.
#[tokio::test]
async fn lighting_disabled_streams_unlit_spawn_blocks() {
    let server = TestServer::spawn(ServerConfig::with_port(0)).await; // lighting off
    let stream = connect(server.addr).await;
    let (mut read, mut write) = stream.into_split();
    handshake(&mut read, &mut write, "alice").await;
    let blocks = drain_blocks(&mut read).await;
    drop(write);
    drop(read);

    assert!(!blocks.is_empty(), "el spawn debe streamearse");
    for (pos, block) in &blocks {
        assert!(
            block.nodes().iter().all(|n| n.param1 == 0),
            "con lighting.enabled = false el bloque {pos} debe conservar param1 = 0"
        );
    }

    server.stop().await;
}

/// 4. PERSISTENCIA: con `save_enabled` activo y `world_dir` temporal, el
/// shutdown guarda los bloques (asiért un nodo EDITADO vía `lpersist`) y un
/// segundo servidor con el mismo `world_dir` streamea el mundo cargado.
#[tokio::test]
async fn persistence_saves_on_shutdown_and_reloads() {
    let world = temp_dir("persist");

    // --- Servidor A: mundo nuevo (el dir aún no existe) + guardado activo.
    let config_a = || {
        ServerConfig::with_port(0)
            .with_save_enabled(true)
            .with_world_dir(world.clone())
    };
    let server_a = TestServer::spawn(config_a()).await;
    let stream = connect(server_a.addr).await;
    let (mut read, mut write) = stream.into_split();
    handshake(&mut read, &mut write, "alice").await;

    // Edición: piedra en EDIT_POS (siempre aire en el modelo). El servidor
    // la aplica tras el streaming y difunde ADDNODE (que llega detrás de los
    // bloques).
    send_edit(&mut write, EDIT_POS, "stone").await;
    let add = recv_addnode(&mut read).await;
    assert_eq!(add.pos, EDIT_POS);
    assert_eq!(add.block, EDIT_BLOCK);
    assert_eq!(lcore::NodeId(add.param0), lworldgen::ID_STONE);

    drop(write);
    drop(read);
    // El shutdown (dentro de run) guarda el mundo ANTES de que la tarea
    // termine: al retornar stop(), el disco ya reflejar el estado.
    server_a.stop().await;

    // El archivo del bloque editado existe (<world_dir>/blocks/0_3_0.bin)…
    let block_file = world.join("blocks").join("0_3_0.bin");
    assert!(
        block_file.is_file(),
        "falta el archivo {}",
        block_file.display()
    );

    // …y lpersist carga el nodo guardado (round-trip directo del mecanismo).
    let storage = lpersist::WorldStorage::new(world.clone());
    let saved = storage.load_all().expect("load_all del mundo guardado");
    let block = saved
        .get_block(EDIT_BLOCK)
        .expect("bloque editado guardado");
    let node = block
        .read()
        .expect("lock de lectura")
        .get_node(EDIT_LOCAL)
        .expect("coordenada local válida");
    assert_eq!(
        lcore::NodeId(node.param0),
        lworldgen::ID_STONE,
        "la edición de runtime debe persistir"
    );

    // --- Servidor B: mismo world_dir → carga el mundo y streamea bloques
    // guardados (el primer bloque llega con su capa de bedrock intacta).
    let server_b = TestServer::spawn(config_a()).await;
    let stream_b = connect(server_b.addr).await;
    let (mut read_b, mut write_b) = stream_b.into_split();
    handshake(&mut read_b, &mut write_b, "bob").await;
    let first = recv_blockdata(&mut read_b).await;
    let mut block = MapBlock::new();
    block
        .deserialize_bulk(&first.data, 2, 1)
        .expect("bulk no decodificable");
    for x in 0..16i16 {
        for z in 0..16i16 {
            let node = block
                .get_node(V3S::new(x, 0, z))
                .expect("coordenada local válida");
            assert_eq!(
                lcore::NodeId(node.param0),
                lworldgen::ID_BEDROCK,
                "el bloque {} llega con bedrock en la capa local y=0",
                first.pos
            );
        }
    }
    drop(write_b);
    drop(read_b);
    server_b.stop().await;

    let _ = std::fs::remove_dir_all(&world);
}

/// 4b. PERSISTENCIA INACTIVA (default): aunque el mapa se pueble (streaming
/// del spawn), el shutdown NO escribe nada en disco.
#[tokio::test]
async fn persistence_disabled_writes_nothing() {
    let world = temp_dir("persist-off");
    let server = TestServer::spawn(ServerConfig::with_port(0).with_world_dir(world.clone())).await; // save_enabled off (default)
    let stream = connect(server.addr).await;
    let (mut read, mut write) = stream.into_split();
    handshake(&mut read, &mut write, "alice").await;
    // Puebla el mapa del servidor con el streaming del spawn.
    let blocks = drain_blocks(&mut read).await;
    assert!(!blocks.is_empty());
    drop(write);
    drop(read);
    server.stop().await;

    assert!(
        !world.exists(),
        "con save_enabled = false no debe crearse ningún archivo ni directorio"
    );
}
