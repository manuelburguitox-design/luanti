//! Tests de integración del cable de inventario/crafteo (ola 3 + gameplay)
//! de `lserver`.
//!
//! Verifican, con un servidor real en puerto efímero y clientes TCP
//! manuales (mismo patrón que `login_daynight_integration.rs`):
//!
//! * **Snapshot inicial**: tras el handshake (login o `INIT2`) y el
//!   streaming, cada conexión recibe su `TOCLIENT_INVENTORY` con el estado
//!   real de SU inventario (sembrado vía la API pública de `Server` antes
//!   de `run`).
//! * **Request bajo demanda**: `TOSERVER_INVENTORY_REQUEST` responde con el
//!   snapshot actual (cubre cambios causados por mods entre acciones).
//! * **Move**: `TOSERVER_INVENTORY_MOVE` válido cambia el inventario del
//!   servidor y se responde con snapshot; las denegaciones (lista
//!   desconocida, slot fuera de rango, count 0, origen vacío) son
//!   SILENCIOSAS (sin frame) y no tocan el estado.
//! * **Craft**: `TOSERVER_CRAFT_REQUEST` con receta registrada produce el
//!   resultado en `craftresult` y lo refleja el snapshot de respuesta.
//! * **Identidad**: el jugador objetivo es SIEMPRE la identidad de la
//!   conexión (auth OFF → `player_name` del `INIT`; auth ON → nombre
//!   AUTENTICADO del login, con prioridad sobre el `player_name` del
//!   INIT). Un cliente nunca ve ni mueve el inventario de otro (los
//!   mensajes no llevan jugador).
//!
//! Los `unwrap`/`expect` son aceptables aquí (tests): si fallan, el test
//! debe fallar ruidosamente, no colgarse ni pasar desapercibido. Todos los
//! esperas de red llevan `tokio::time::timeout` para que el test nunca se
//! cuelgue.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use lnet::{
    decode_frame, decode_message, encode_frame, ToClientInventory, ToServerCraftRequest,
    ToServerInit, ToServerInit2, ToServerInventoryMove, ToServerInventoryRequest, ToServerLogin,
    TOCLIENT_AUTH_ACCEPT, TOCLIENT_HELLO, TOCLIENT_INVENTORY, TOCLIENT_LOGIN_OK,
    TOSERVER_CRAFT_REQUEST, TOSERVER_INIT, TOSERVER_INIT2, TOSERVER_INVENTORY_MOVE,
    TOSERVER_INVENTORY_REQUEST, TOSERVER_LOGIN,
};
use lserver::{InventoryListId, Server, ServerConfig, ShapedRecipe};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::TcpStream;
use tokio::sync::Notify;
use tokio::task::JoinSet;
use tokio::time::timeout;

/// Timeout global de cada operación de red del test.
const IO_TIMEOUT: Duration = Duration::from_secs(5);

/// `TOSERVER_INIT` de ejemplo que envían los clientes de prueba (el cliente
/// de la fase 1: min=1, max=7, serialización 1; el servidor por defecto lo
/// acepta).
fn sample_init(player: &str) -> ToServerInit {
    ToServerInit {
        serialization_ver: 1,
        compression_modes: 0,
        min_proto_version: 1,
        max_proto_version: 7,
        player_name: player.to_owned(),
        api_version: lcore::API_VERSION,
    }
}

/// Receta de referencia: 1 wood vertical (slots 1 y 4 del grid fila-mayor)
/// → 4 planks (la misma de los tests de gameplay).
fn plank_recipe() -> ShapedRecipe {
    ShapedRecipe::new(
        "planks",
        &["W", "W"],
        [('W', "default:wood")],
        lserver::ItemStack::new("default:planks", 4),
    )
}

/// Servidor de prueba en marcha: dirección real, join set de su tarea y
/// manija de shutdown. A diferencia del helper de los tests de la ola 2,
/// este permite SEMBRAR estado (inventarios, recetas) con la API pública de
/// `Server` ANTES de `run` (el `Inner` compartido sobrevive al move).
struct TestServer {
    addr: SocketAddr,
    task: JoinSet<()>,
    shutdown: Arc<Notify>,
}

impl TestServer {
    /// Levanta el servidor con la configuración dada, aplicándole `seed`
    /// (siembra vía API pública) antes de bindear y lanzar `run`.
    async fn spawn_with(config: ServerConfig, seed: impl FnOnce(&mut Server)) -> Self {
        let mut server = Server::new(config);
        seed(&mut server);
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
    /// salida limpia.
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

/// Lee un frame y asiért que es `TOCLIENT_INVENTORY`, devolviendo el
/// snapshot decodificado.
async fn recv_inventory<R>(read: &mut R) -> ToClientInventory
where
    R: AsyncRead + Unpin,
{
    let frame = recv_frame(read).await;
    let (cmd, payload) = decode_frame(&frame).expect("malformada");
    assert_eq!(
        cmd, TOCLIENT_INVENTORY,
        "se esperaba TOCLIENT_INVENTORY (0x8007)"
    );
    decode_message(&payload).expect("payload INVENTORY")
}

/// Manda `TOSERVER_LOGIN` (frame de extensión de la fase 6).
async fn send_login(write: &mut OwnedWriteHalf, username: &str, password: &str) {
    let frame = encode_frame(
        TOSERVER_LOGIN,
        &ToServerLogin {
            username: username.to_owned(),
            password: password.to_owned(),
        },
    )
    .expect("encode");
    send_frame(write, &frame).await;
}

/// Manda `TOSERVER_INVENTORY_MOVE`.
async fn send_move(
    write: &mut OwnedWriteHalf,
    from_list: &str,
    from_slot: u16,
    to_list: &str,
    to_slot: u16,
    count: u16,
) {
    let frame = encode_frame(
        TOSERVER_INVENTORY_MOVE,
        &ToServerInventoryMove {
            from_list: from_list.to_owned(),
            from_slot,
            to_list: to_list.to_owned(),
            to_slot,
            count,
        },
    )
    .expect("encode");
    send_frame(write, &frame).await;
}

/// Manda `TOSERVER_CRAFT_REQUEST` (payload unitario vacío).
async fn send_craft(write: &mut OwnedWriteHalf) {
    let frame = encode_frame(TOSERVER_CRAFT_REQUEST, &ToServerCraftRequest).expect("encode");
    send_frame(write, &frame).await;
}

/// Manda `TOSERVER_INVENTORY_REQUEST` (payload unitario vacío).
async fn send_inventory_request(write: &mut OwnedWriteHalf) {
    let frame =
        encode_frame(TOSERVER_INVENTORY_REQUEST, &ToServerInventoryRequest).expect("encode");
    send_frame(write, &frame).await;
}

/// Completa el handshake de fases 1-3 (INIT → HELLO → AUTH_ACCEPT → INIT2)
/// y devuelve el stream partido. Con `auth.enabled`, desde aquí el servidor
/// espera el `TOSERVER_LOGIN`; sin él, el snapshot inicial llega apenas
/// puede el cliente leer el próximo frame.
async fn handshake(addr: SocketAddr, player: &str) -> (OwnedReadHalf, OwnedWriteHalf) {
    let stream = connect(addr).await;
    let (mut read, mut write) = stream.into_split();

    // Etapa 1: TOSERVER_INIT → TOCLIENT_HELLO + TOCLIENT_AUTH_ACCEPT.
    send_frame(
        &mut write,
        &encode_frame(TOSERVER_INIT, &sample_init(player)).expect("encode"),
    )
    .await;
    let (cmd, _) = decode_frame(&recv_frame(&mut read).await).expect("malformada");
    assert_eq!(cmd, TOCLIENT_HELLO, "HELLO debe ser el primer frame");
    let (cmd, _) = decode_frame(&recv_frame(&mut read).await).expect("malformada");
    assert_eq!(
        cmd, TOCLIENT_AUTH_ACCEPT,
        "AUTH_ACCEPT debe seguir al HELLO"
    );

    // Etapa 2: TOSERVER_INIT2 (ACK del AUTH_ACCEPT).
    send_frame(
        &mut write,
        &encode_frame(TOSERVER_INIT2, &ToServerInit2 { lang: None }).expect("encode"),
    )
    .await;
    (read, write)
}

/// Busca una entrada `(list, slot)` en un snapshot (helper de aserciones).
fn find_entry<'a>(
    snapshot: &'a ToClientInventory,
    list: &str,
    slot: u16,
) -> Option<(&'a str, u16)> {
    snapshot
        .entries
        .iter()
        .find_map(|e| (e.list == list && e.slot == slot).then_some((e.item.as_str(), e.count)))
}

/// auth OFF (default) + `gen_radius = 0`: tras el `INIT2`, la PRIMERA
/// señal que recibe cada conexión es su snapshot inicial
/// `TOCLIENT_INVENTORY` con el estado sembrado de SU identidad (el
/// `player_name` del `INIT`). Un cliente sin inventario sembrado recibe el
/// snapshot vacío estándar.
#[tokio::test]
async fn initial_snapshot_reflects_the_connected_identity() {
    let server = TestServer::spawn_with(ServerConfig::with_port(0).with_gen_radius(0), |server| {
        server
            .add_items("alice", InventoryListId::Main, "default:wood", 6)
            .expect("sembrar wood");
    })
    .await;

    // alice: el INIT la nombra "alice" → ve su inventario sembrado.
    let (mut read, write) = handshake(server.addr, "alice").await;
    let snapshot = recv_inventory(&mut read).await;
    assert_eq!(
        find_entry(&snapshot, "main", 0),
        Some(("default:wood", 6)),
        "alice ve su inventario (player_name del INIT, auth OFF)"
    );
    drop(write);
    drop(read);

    // bob: identidad sin inventario → snapshot vacío estándar.
    let (mut read, write) = handshake(server.addr, "bob").await;
    let snapshot = recv_inventory(&mut read).await;
    assert!(
        snapshot.entries.is_empty(),
        "bob (sin inventario sembrado) recibe el snapshot vacío"
    );
    drop(write);
    drop(read);

    server.stop().await;
}

/// `TOSERVER_INVENTORY_REQUEST`: el snapshot bajo demanda responde con el
/// estado actual (cubre los cambios causados por mods entre acciones del
/// cliente).
#[tokio::test]
async fn inventory_request_responds_on_demand() {
    let server = TestServer::spawn_with(ServerConfig::with_port(0).with_gen_radius(0), |server| {
        server
            .add_items("alice", InventoryListId::Main, "default:stone", 3)
            .expect("sembrar stone");
    })
    .await;
    let (mut read, mut write) = handshake(server.addr, "alice").await;
    // Descarta el snapshot inicial.
    let _initial = recv_inventory(&mut read).await;

    send_inventory_request(&mut write).await;
    let snapshot = recv_inventory(&mut read).await;
    assert_eq!(find_entry(&snapshot, "main", 0), Some(("default:stone", 3)));
    // Una segunda request responde igual (idempotente).
    send_inventory_request(&mut write).await;
    let snapshot = recv_inventory(&mut read).await;
    assert_eq!(find_entry(&snapshot, "main", 0), Some(("default:stone", 3)));

    drop(write);
    drop(read);
    server.stop().await;
}

/// `TOSERVER_INVENTORY_MOVE` válido: aplica el movimiento en el servidor y
/// responde con el snapshot actualizado (el main queda en 5, el grid con 1).
#[tokio::test]
async fn valid_move_applies_and_resnapshots() {
    let server = TestServer::spawn_with(ServerConfig::with_port(0).with_gen_radius(0), |server| {
        server
            .add_items("alice", InventoryListId::Main, "default:wood", 6)
            .expect("sembrar wood");
    })
    .await;
    let (mut read, mut write) = handshake(server.addr, "alice").await;
    let _initial = recv_inventory(&mut read).await;

    // Mover 1 wood del main (slot 0) al grid de crafteo (slot 4).
    send_move(&mut write, "main", 0, "craft", 4, 1).await;
    let snapshot = recv_inventory(&mut read).await;
    assert_eq!(find_entry(&snapshot, "main", 0), Some(("default:wood", 5)));
    assert_eq!(find_entry(&snapshot, "craft", 4), Some(("default:wood", 1)));

    // El estado también es visible en una request posterior (consistencia).
    send_inventory_request(&mut write).await;
    let snapshot = recv_inventory(&mut read).await;
    assert_eq!(find_entry(&snapshot, "main", 0), Some(("default:wood", 5)));
    assert_eq!(find_entry(&snapshot, "craft", 4), Some(("default:wood", 1)));

    drop(write);
    drop(read);
    server.stop().await;
}

/// Denegaciones de move: lista desconocida, slot fuera de rango (origen y
/// destino), count 0 y origen vacío → SILENCIO (ningún frame en la ventana
/// de gracia) y el estado NO cambia (verificado con una request posterior).
#[tokio::test]
async fn invalid_moves_are_silent_and_do_not_change_state() {
    let server = TestServer::spawn_with(ServerConfig::with_port(0).with_gen_radius(0), |server| {
        server
            .add_items("alice", InventoryListId::Main, "default:wood", 3)
            .expect("sembrar wood");
    })
    .await;
    let (mut read, mut write) = handshake(server.addr, "alice").await;
    let _initial = recv_inventory(&mut read).await;

    // Las cuatro denegaciones (ninguna debe responder).
    send_move(&mut write, "hand", 0, "craft", 0, 1).await; // lista desconocida
    send_move(&mut write, "main", 32, "craft", 0, 1).await; // origen fuera de rango
    send_move(&mut write, "main", 0, "craft", 9, 1).await; // destino fuera de rango
    send_move(&mut write, "main", 0, "craft", 0, 0).await; // count 0
    send_move(&mut write, "main", 5, "craft", 0, 1).await; // origen vacío

    // Ventana de gracia: no debe llegar NINGÚN frame (denegación
    // silenciosa). El timeout sin frame es el resultado correcto.
    if let Ok(frame) = timeout(Duration::from_millis(500), recv_frame(&mut read)).await {
        let (cmd, _) = decode_frame(&frame).expect("malformada");
        panic!("frame inesperado (cmd {cmd}): una denegación respondió");
    }

    // El estado intacto (la request responde el snapshot original).
    send_inventory_request(&mut write).await;
    let snapshot = recv_inventory(&mut read).await;
    assert_eq!(find_entry(&snapshot, "main", 0), Some(("default:wood", 3)));
    assert!(
        snapshot.entries.iter().all(|e| e.list != "craft"),
        "el grid sigue vacío"
    );

    drop(write);
    drop(read);
    server.stop().await;
}

/// `TOSERVER_CRAFT_REQUEST` con receta registrada: el cliente llena el grid
/// con moves, pide el crafteo y la respuesta trae el resultado en
/// `craftresult` (4 planks), el grid consumido y el main en 4 wood.
#[tokio::test]
async fn craft_request_produces_result_in_craftresult() {
    let server = TestServer::spawn_with(ServerConfig::with_port(0).with_gen_radius(0), |server| {
        server
            .register_shaped_recipe(plank_recipe())
            .expect("receta válida");
        server
            .add_items("alice", InventoryListId::Main, "default:wood", 6)
            .expect("sembrar wood");
    })
    .await;
    let (mut read, mut write) = handshake(server.addr, "alice").await;
    let _initial = recv_inventory(&mut read).await;

    // Llenar el grid: 1 wood en el slot 1 y otro en el slot 4 (la receta
    // vertical 1×2 casa por bounding box en cualquier posición).
    send_move(&mut write, "main", 0, "craft", 1, 1).await;
    let _snap = recv_inventory(&mut read).await;
    send_move(&mut write, "main", 0, "craft", 4, 1).await;
    let _snap = recv_inventory(&mut read).await;

    // Crafteo: la respuesta es el snapshot con el resultado.
    send_craft(&mut write).await;
    let snapshot = recv_inventory(&mut read).await;
    assert_eq!(
        find_entry(&snapshot, "craftresult", 0),
        Some(("default:planks", 4)),
        "el resultado cae en craftresult"
    );
    assert_eq!(
        find_entry(&snapshot, "main", 0),
        Some(("default:wood", 4)),
        "el main quedó en 6 - 1 - 1"
    );
    assert!(
        find_entry(&snapshot, "craft", 1).is_none() && find_entry(&snapshot, "craft", 4).is_none(),
        "el grid se consumió"
    );

    drop(write);
    drop(read);
    server.stop().await;
}

/// Identidad: cada conexión opera SIEMPRE su propio inventario. "bob" (sin
/// sembrar) nunca ve ni mueve el inventario de "alice" (los mensajes de
/// cable no llevan jugador: no hay forma de apuntar a otro).
#[tokio::test]
async fn clients_never_touch_each_others_inventory() {
    let server = TestServer::spawn_with(ServerConfig::with_port(0).with_gen_radius(0), |server| {
        server
            .add_items("alice", InventoryListId::Main, "default:wood", 6)
            .expect("sembrar wood");
    })
    .await;

    // alice: ve su inventario.
    let (mut read_a, mut write_a) = handshake(server.addr, "alice").await;
    let snapshot = recv_inventory(&mut read_a).await;
    assert_eq!(find_entry(&snapshot, "main", 0), Some(("default:wood", 6)));

    // bob: snapshot vacío y su move (origen vacío) es denegado en silencio.
    let (mut read_b, mut write_b) = handshake(server.addr, "bob").await;
    let snapshot = recv_inventory(&mut read_b).await;
    assert!(
        snapshot.entries.is_empty(),
        "bob no ve el inventario de alice"
    );
    send_move(&mut write_b, "main", 0, "craft", 0, 1).await;
    send_inventory_request(&mut write_b).await;
    let snapshot = recv_inventory(&mut read_b).await;
    assert!(
        snapshot.entries.is_empty(),
        "bob sigue sin inventario (su move fue denegado)"
    );

    // El inventario de alice no cambió (su request responde lo de siempre).
    send_inventory_request(&mut write_a).await;
    let snapshot = recv_inventory(&mut read_a).await;
    assert_eq!(find_entry(&snapshot, "main", 0), Some(("default:wood", 6)));

    drop(write_a);
    drop(read_a);
    drop(write_b);
    drop(read_b);
    server.stop().await;
}

/// auth ON: la identidad es el nombre AUTENTICADO del login, con prioridad
/// sobre el `player_name` del `INIT` (mismo patrón que el chat de la ola
/// 2). El INIT declara "mallory" pero el login es "bob" (sembrado): el
/// snapshot inicial (tras `LOGIN_OK`) y las operaciones reflejan el
/// inventario de "bob".
#[tokio::test]
async fn auth_on_uses_the_authenticated_identity() {
    let server = TestServer::spawn_with(
        ServerConfig::with_port(0)
            .with_auth_enabled(true)
            .with_gen_radius(0),
        |server| {
            server
                .add_items("bob", InventoryListId::Main, "default:stone", 3)
                .expect("sembrar stone");
        },
    )
    .await;

    // El INIT declara "mallory" (sin inventario); el login es "bob" (sembrado).
    let (mut read, mut write) = handshake(server.addr, "mallory").await;
    send_login(&mut write, "bob", "s3cret").await;
    let (cmd, payload) = decode_frame(&recv_frame(&mut read).await).expect("malformada");
    assert_eq!(cmd, TOCLIENT_LOGIN_OK, "el login de bob debe aceptarse");
    let ok: lnet::ToClientLoginOk = decode_message(&payload).expect("payload LOGIN_OK");
    assert_eq!(ok.username, "bob");

    // El snapshot inicial (tras el login) es el de "bob", NO el de "mallory"
    // (cuya identidad no existe: habría salido vacío).
    let snapshot = recv_inventory(&mut read).await;
    assert_eq!(
        find_entry(&snapshot, "main", 0),
        Some(("default:stone", 3)),
        "la identidad es el nombre AUTENTICADO del login"
    );

    // Y las operaciones de esa conexión mueven el inventario de "bob".
    send_move(&mut write, "main", 0, "craft", 0, 1).await;
    let snapshot = recv_inventory(&mut read).await;
    assert_eq!(find_entry(&snapshot, "main", 0), Some(("default:stone", 2)));
    assert_eq!(
        find_entry(&snapshot, "craft", 0),
        Some(("default:stone", 1))
    );

    drop(write);
    drop(read);
    server.stop().await;
}

/// Orden en el cable (ola 3): con `gen_radius > 0` (+ `daynight.enabled`),
/// tras el handshake solo pueden llegar bloques del streaming ANTES del
/// snapshot inicial de inventario (el snapshot se escribe después del
/// streaming, antes de la bomba de salida). El snapshot NO interrumpe el
/// streaming.
#[tokio::test]
async fn snapshot_arrives_after_streaming_blocks() {
    let server = TestServer::spawn_with(
        ServerConfig::with_port(0).with_daynight_enabled(true),
        |_| {},
    )
    .await;
    let (mut read, write) = handshake(server.addr, "alice").await;

    // Lee frames hasta ver el snapshot inicial: antes solo pueden llegar
    // BLOCKDATA del streaming (gen_radius por defecto = 2).
    let mut saw_blockdata = false;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        assert!(
            Instant::now() < deadline,
            "el cliente nunca recibió el snapshot inicial"
        );
        let frame = recv_frame(&mut read).await;
        let (cmd, payload) = decode_frame(&frame).expect("malformada");
        if cmd == TOCLIENT_INVENTORY {
            let snapshot: ToClientInventory = decode_message(&payload).expect("payload INVENTORY");
            assert!(
                snapshot.entries.is_empty(),
                "alice sin sembrar → snapshot vacío"
            );
            break;
        }
        assert_eq!(
            cmd,
            lnet::TOCLIENT_BLOCKDATA,
            "antes del snapshot solo pueden llegar bloques del streaming"
        );
        saw_blockdata = true;
    }
    assert!(
        saw_blockdata,
        "gen_radius > 0 debe haber streameado bloques"
    );

    drop(write);
    drop(read);
    server.stop().await;
}
