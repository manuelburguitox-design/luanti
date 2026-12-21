//! Tests de integración de la fase 6 (ola 2) de `lserver`.
//!
//! Verifican, con un servidor real en puerto efímero y clientes TCP manuales
//! (mismo patrón que `server_integration.rs`):
//!
//! * **Login** (gate `auth.enabled`): tras `TOSERVER_INIT2` el cliente manda
//!   `TOSERVER_LOGIN`; un usuario nuevo se AUTO-registra y recibe
//!   `TOCLIENT_LOGIN_OK`; una segunda conexión con la misma contraseña
//!   autentica al usuario ya registrado (el registro persiste en el
//!   `AuthManager` compartido); la contraseña incorrecta recibe
//!   `TOCLIENT_ACCESS_DENIED` con código `SERVER_ACCESSDENIED_WRONG_PASSWORD`
//!   (0) y cierre; un username inválido para la política de `lauth` (el
//!   auto-registro falla) recibe la misma denegación genérica; sin login, las
//!   ediciones se descartan (no hay broadcast) y la conexión sigue viva hasta
//!   el login; vencido el timeout de login, la conexión se cierra.
//! * **Chat con auth**: el `sender` difundido es el nombre AUTENTICADO del
//!   login (tiene prioridad sobre el `player_name` del INIT).
//! * **Regresión auth OFF** (default): handshake + edición + chat siguen
//!   funcionando SIN login (comportamiento de las fases 1-5 intacto).
//! * **Día/noche** (gate `daynight.enabled`): el cliente recibe
//!   `TOCLIENT_TIME_OF_DAY` (hora normalizada `0.0..=1.0`) al terminar el
//!   streaming del spawn.
//!
//! Ola 3 (cable de inventario): tras el login (o el `INIT2` sin auth) el
//! servidor envía el snapshot inicial `TOCLIENT_INVENTORY` de la conexión;
//! los tests que leen una secuencia exacta de frames lo consumen en su
//! hueco (el resto de helpers —buzcles hasta el comando esperado— lo
//! ignoran solos).
//!
//! Los `unwrap`/`expect` son aceptables aquí (tests): si fallan, el test
//! debe fallar ruidosamente, no colgarse ni pasar desapercibido. Todos los
//! esperas de red llevan `tokio::time::timeout` para que el test nunca se
//! cuelgue.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use lcore::V3S;
use lnet::{
    decode_frame, decode_message, encode_frame, ToClientAccessDenied, ToClientAddNode,
    ToClientChatMessage, ToClientLoginOk, ToClientTimeOfDay, ToServerChatMessage, ToServerEditNode,
    ToServerInit, ToServerInit2, ToServerLogin, SERVER_ACCESSDENIED_WRONG_PASSWORD,
    TOCLIENT_ACCESS_DENIED, TOCLIENT_ADDNODE, TOCLIENT_AUTH_ACCEPT, TOCLIENT_CHAT_MESSAGE,
    TOCLIENT_HELLO, TOCLIENT_INVENTORY, TOCLIENT_LOGIN_OK, TOCLIENT_TIME_OF_DAY,
    TOSERVER_CHAT_MESSAGE, TOSERVER_EDIT_NODE, TOSERVER_INIT, TOSERVER_INIT2, TOSERVER_LOGIN,
};
use lserver::{Server, ServerConfig};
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

/// Servidor de prueba en marcha con la configuración dada.
struct TestServer {
    addr: SocketAddr,
    task: JoinSet<()>,
    shutdown: Arc<Notify>,
}

impl TestServer {
    /// Levanta el servidor con `config` en puerto efímero y espera a que
    /// acepte.
    async fn spawn_with(config: ServerConfig) -> Self {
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
    /// salida limpia (mismo mecanismo que `server_integration.rs`: el bucle
    /// de aceptación y el loop de tick comparten el `Notify`).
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

/// Manda `TOSERVER_EDIT_NODE`.
async fn send_edit(write: &mut OwnedWriteHalf, pos: V3S, content: &str) {
    let frame = encode_frame(
        TOSERVER_EDIT_NODE,
        &ToServerEditNode {
            pos,
            content: content.to_owned(),
        },
    )
    .expect("encode");
    send_frame(write, &frame).await;
}

/// Manda `TOSERVER_CHAT_MESSAGE`.
async fn send_chat(write: &mut OwnedWriteHalf, sender: &str, content: &str) {
    let frame = encode_frame(
        TOSERVER_CHAT_MESSAGE,
        &ToServerChatMessage {
            sender: sender.to_owned(),
            content: content.to_owned(),
        },
    )
    .expect("encode");
    send_frame(write, &frame).await;
}

/// Completa el handshake de fases 1-3 (INIT → HELLO → AUTH_ACCEPT → INIT2) y
/// devuelve el stream partido. Desde aquí el servidor puede enviar datos y
/// —con `auth.enabled`— espera el `TOSERVER_LOGIN`.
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

/// Fase 6 (login): con `auth.enabled`, un usuario NUEVO se auto-registra en
/// su primer login y recibe `TOCLIENT_LOGIN_OK` con el nombre autenticado;
/// después puede editar y el `ADDNODE` se difunde (llega al editor).
#[tokio::test]
async fn login_ok_then_edit_is_broadcast() {
    let server = TestServer::spawn_with(
        ServerConfig::with_port(0)
            .with_auth_enabled(true)
            .with_gen_radius(0),
    )
    .await;
    let (mut read, mut write) = handshake(server.addr, "alice").await;

    // Login de un usuario nuevo (auto-registro documentado; el registro
    // explícito de upstream es fase 7).
    send_login(&mut write, "alice", "s3cret").await;
    let (cmd, payload) = decode_frame(&recv_frame(&mut read).await).expect("malformada");
    assert_eq!(
        cmd, TOCLIENT_LOGIN_OK,
        "un login correcto debe recibir LOGIN_OK"
    );
    let ok: ToClientLoginOk = decode_message(&payload).expect("payload LOGIN_OK");
    assert_eq!(
        ok.username, "alice",
        "el servidor fija el nombre autenticado"
    );

    // Ola 3: tras el login, el servidor envía el snapshot inicial del
    // inventario de la conexión (antes de cualquier difusión encolada).
    let (cmd, _) = decode_frame(&recv_frame(&mut read).await).expect("malformada");
    assert_eq!(
        cmd, TOCLIENT_INVENTORY,
        "el snapshot inicial de inventario sigue al LOGIN_OK"
    );

    // Tras el login, la edición funciona: el ADDNODE se difunde y llega al
    // editor (el broadcast lo escribe la bomba de salida).
    let pos = V3S::new(1, 60, 1);
    send_edit(&mut write, pos, "stone").await;
    let (cmd, payload) = decode_frame(&recv_frame(&mut read).await).expect("malformada");
    assert_eq!(cmd, TOCLIENT_ADDNODE, "la edición post-login se difunde");
    let add: ToClientAddNode = decode_message(&payload).expect("payload ADDNODE");
    assert_eq!(add.pos, pos);

    drop(write);
    drop(read);
    server.stop().await;
}

/// Fase 6 (login): el auto-registro PERSISTE entre conexiones (el
/// `AuthManager` vive en el `Inner` compartido): una segunda conexión con la
/// misma contraseña autentica al usuario ya conocido; con contraseña
/// incorrecta recibe `TOCLIENT_ACCESS_DENIED` código
/// `SERVER_ACCESSDENIED_WRONG_PASSWORD` (0), `reconnect: false`, y la
/// conexión se cierra.
#[tokio::test]
async fn auto_registration_persists_across_connections() {
    let server = TestServer::spawn_with(
        ServerConfig::with_port(0)
            .with_auth_enabled(true)
            .with_gen_radius(0),
    )
    .await;

    // Conexión 1: usuario nuevo → auto-registro + LOGIN_OK.
    let (mut read, mut write) = handshake(server.addr, "carol").await;
    send_login(&mut write, "carol", "pw123").await;
    let (cmd, _) = decode_frame(&recv_frame(&mut read).await).expect("malformada");
    assert_eq!(cmd, TOCLIENT_LOGIN_OK, "el primer login auto-registra");
    drop(write);
    drop(read);

    // Conexión 2: misma contraseña → usuario conocido → LOGIN_OK.
    let (mut read2, mut write2) = handshake(server.addr, "carol").await;
    send_login(&mut write2, "carol", "pw123").await;
    let (cmd, payload) = decode_frame(&recv_frame(&mut read2).await).expect("malformada");
    assert_eq!(
        cmd, TOCLIENT_LOGIN_OK,
        "el segundo login autentica al conocido"
    );
    let ok: ToClientLoginOk = decode_message(&payload).expect("payload LOGIN_OK");
    assert_eq!(ok.username, "carol");
    drop(write2);
    drop(read2);

    // Conexión 3: contraseña incorrecta → ACCESS_DENIED (código 0) + cierre.
    let (mut read3, mut write3) = handshake(server.addr, "carol").await;
    send_login(&mut write3, "carol", "incorrecta").await;
    let (cmd, payload) = decode_frame(&recv_frame(&mut read3).await).expect("malformada");
    assert_eq!(
        cmd, TOCLIENT_ACCESS_DENIED,
        "la contraseña incorrecta debe rechazarse"
    );
    let denied: ToClientAccessDenied = decode_message(&payload).expect("payload denied");
    assert_eq!(
        denied.code, SERVER_ACCESSDENIED_WRONG_PASSWORD,
        "el código de rechazo de login es WRONG_PASSWORD (0)"
    );
    assert!(!denied.reconnect, "reconnect: false en el rechazo de login");
    // El servidor cierra la conexión después de negar.
    drop(write3);
    let mut buf = [0u8; 16];
    let n = timeout(IO_TIMEOUT, read3.read(&mut buf))
        .await
        .expect("timeout esperando cierre")
        .expect("lectura");
    assert_eq!(n, 0, "se esperaba EOF tras la denegación");
    drop(read3);

    server.stop().await;
}

/// Fase 6 (login): un username que no cumple la política de `lauth` (2
/// chars; el auto-registro falla) recibe la MISMA denegación genérica
/// (`SERVER_ACCESSDENIED_WRONG_PASSWORD`): el servidor no filtra por qué
/// falló el registro (decisión documentada en `check_login`).
#[tokio::test]
async fn login_with_invalid_username_is_denied_generically() {
    let server = TestServer::spawn_with(
        ServerConfig::with_port(0)
            .with_auth_enabled(true)
            .with_gen_radius(0),
    )
    .await;
    let (mut read, mut write) = handshake(server.addr, "x").await;

    send_login(&mut write, "ab", "pw").await;
    let (cmd, payload) = decode_frame(&recv_frame(&mut read).await).expect("malformada");
    assert_eq!(cmd, TOCLIENT_ACCESS_DENIED);
    let denied: ToClientAccessDenied = decode_message(&payload).expect("payload denied");
    assert_eq!(
        denied.code, SERVER_ACCESSDENIED_WRONG_PASSWORD,
        "denegación genérica (mismo código que contraseña incorrecta)"
    );

    drop(write);
    drop(read);
    server.stop().await;
}

/// Fase 6 (gate de acciones): con `auth.enabled`, una edición enviada ANTES
/// del login se descarta con log (denegación silenciosa: el cliente no
/// recibe respuesta y la conexión sigue viva). Verificado con dos clientes:
/// el observador A (ya logueado, suscrito a la difusión) solo debe recibir
/// UN `ADDNODE` —el de la edición POST-login de B—; si la edición pre-login
/// de B se hubiera aplicado, A recibiría dos.
#[tokio::test]
async fn edit_before_login_is_discarded_silently() {
    let server = TestServer::spawn_with(
        ServerConfig::with_port(0)
            .with_auth_enabled(true)
            .with_gen_radius(0),
    )
    .await;

    // Cliente A: login completo (queda suscrito a la difusión).
    let (mut read_a, mut write_a) = handshake(server.addr, "observer").await;
    send_login(&mut write_a, "observer", "pw").await;
    let (cmd, _) = decode_frame(&recv_frame(&mut read_a).await).expect("malformada");
    assert_eq!(cmd, TOCLIENT_LOGIN_OK);
    // Ola 3: el snapshot inicial de A se consume aquí (llega tras el
    // LOGIN_OK); si no, el ADDNODE del final se leería fuera de slot.
    let (cmd, _) = decode_frame(&recv_frame(&mut read_a).await).expect("malformada");
    assert_eq!(cmd, TOCLIENT_INVENTORY);

    // Cliente B: handshake SIN login: manda una edición (debe descartarse,
    // sin respuesta) y luego loguea (la conexión siguió viva).
    let (mut read_b, mut write_b) = handshake(server.addr, "mallory").await;
    send_edit(&mut write_b, V3S::new(9, 60, 9), "stone").await;
    send_login(&mut write_b, "mallory", "pw").await;
    let (cmd, _) = decode_frame(&recv_frame(&mut read_b).await).expect("malformada");
    assert_eq!(
        cmd, TOCLIENT_LOGIN_OK,
        "la edición pre-login no debe cerrar la conexión"
    );

    // B edita DE VERDAD (post-login): A debe recibir exactamente un ADDNODE.
    let pos = V3S::new(10, 60, 10);
    send_edit(&mut write_b, pos, "dirt").await;
    let (cmd, payload) = decode_frame(&recv_frame(&mut read_a).await).expect("malformada");
    assert_eq!(
        cmd, TOCLIENT_ADDNODE,
        "el único broadcast debe ser el de la edición post-login"
    );
    let add: ToClientAddNode = decode_message(&payload).expect("payload ADDNODE");
    assert_eq!(add.pos, pos, "el ADDNODE corresponde a la edición válida");

    // Ventana de gracia: no debe llegar un segundo frame (la edición
    // pre-login de B fue descartada, no difundida). El timeout sin frame es
    // el resultado correcto.
    if let Ok(frame) = timeout(Duration::from_millis(500), recv_frame(&mut read_a)).await {
        let (cmd, _) = decode_frame(&frame).expect("malformada");
        panic!("segundo frame inesperado (cmd {cmd}): la edición pre-login se difundió");
    }

    drop(write_a);
    drop(read_a);
    drop(write_b);
    drop(read_b);
    server.stop().await;
}

/// Fase 6 (timeout de login): un cliente que completa el handshake pero NUNCA
/// manda `TOSERVER_LOGIN` es cerrado por el servidor al vencer
/// `DEFAULT_LOGIN_TIMEOUT` (10 s documentada; el test espera con margen).
#[tokio::test]
async fn login_timeout_closes_connection() {
    let server = TestServer::spawn_with(
        ServerConfig::with_port(0)
            .with_auth_enabled(true)
            .with_gen_radius(0),
    )
    .await;
    let (mut read, write) = handshake(server.addr, "slowpoke").await;

    // Sin login: el servidor debe cerrar la conexión tras el timeout. El
    // timeout es de 10 s; se espera con 5 s de margen.
    let mut buf = [0u8; 16];
    let n = timeout(Duration::from_secs(15), read.read(&mut buf))
        .await
        .expect("timeout esperando el cierre por login vencido")
        .expect("lectura");
    assert_eq!(n, 0, "el servidor cierra la conexión sin login (timeout)");

    drop(write);
    drop(read);
    server.stop().await;
}

/// Fase 6 (chat): con `auth.enabled` + `chat.enabled`, el `sender` difundido
/// es el nombre AUTENTICADO del login, con prioridad sobre el `player_name`
/// del `TOSERVER_INIT` (aunque el cliente declare el nombre del INIT).
#[tokio::test]
async fn chat_sender_is_the_authenticated_name() {
    let server = TestServer::spawn_with(
        ServerConfig::with_port(0)
            .with_auth_enabled(true)
            .with_chat_enabled(true)
            .with_gen_radius(0),
    )
    .await;

    // El INIT declara "alice" pero el login es "bob".
    let (mut read, mut write) = handshake(server.addr, "alice").await;
    send_login(&mut write, "bob", "pw").await;
    let (cmd, payload) = decode_frame(&recv_frame(&mut read).await).expect("malformada");
    assert_eq!(cmd, TOCLIENT_LOGIN_OK);
    let ok: ToClientLoginOk = decode_message(&payload).expect("payload LOGIN_OK");
    assert_eq!(ok.username, "bob");
    // Ola 3: el snapshot inicial de la conexión (del usuario AUTENTICADO
    // "bob") se consume antes del chat.
    let (cmd, _) = decode_frame(&recv_frame(&mut read).await).expect("malformada");
    assert_eq!(cmd, TOCLIENT_INVENTORY);

    // Chat declarando el nombre del INIT ("alice"): el servidor lo corrige
    // al nombre autenticado ("bob").
    send_chat(&mut write, "alice", "hola mundo").await;
    let (cmd, payload) = decode_frame(&recv_frame(&mut read).await).expect("malformada");
    assert_eq!(cmd, TOCLIENT_CHAT_MESSAGE);
    let chat: ToClientChatMessage = decode_message(&payload).expect("payload chat");
    assert_eq!(
        chat.sender, "bob",
        "el sender difundido es el nombre AUTENTICADO del login"
    );
    assert_eq!(chat.content, "hola mundo");

    drop(write);
    drop(read);
    server.stop().await;
}

/// Regresión auth OFF (default, política del propietario): handshake +
/// edición + chat siguen funcionando SIN ningún login (comportamiento de las
/// fases 1-5 intacto).
#[tokio::test]
async fn auth_off_keeps_phase15_behavior_without_login() {
    let server = TestServer::spawn_with(
        ServerConfig::with_port(0)
            .with_chat_enabled(true)
            .with_gen_radius(0),
    )
    .await; // auth OFF (default)

    let (mut read, mut write) = handshake(server.addr, "alice").await;

    // Ola 3: con auth OFF el snapshot inicial de inventario es la primera
    // señal tras el INIT2 (se consume antes de la edición).
    let (cmd, _) = decode_frame(&recv_frame(&mut read).await).expect("malformada");
    assert_eq!(cmd, TOCLIENT_INVENTORY);

    // Edición SIN login: funciona (no hay gate).
    let pos = V3S::new(2, 60, 2);
    send_edit(&mut write, pos, "stone").await;
    let (cmd, payload) = decode_frame(&recv_frame(&mut read).await).expect("malformada");
    assert_eq!(
        cmd, TOCLIENT_ADDNODE,
        "sin auth.enabled la edición no requiere login"
    );
    let add: ToClientAddNode = decode_message(&payload).expect("payload ADDNODE");
    assert_eq!(add.pos, pos);

    // Chat SIN login: funciona con el sender del INIT (corrección a la
    // identidad de la conexión = player_name del INIT).
    send_chat(&mut write, "alice", "sin login").await;
    let (cmd, payload) = decode_frame(&recv_frame(&mut read).await).expect("malformada");
    assert_eq!(cmd, TOCLIENT_CHAT_MESSAGE);
    let chat: ToClientChatMessage = decode_message(&payload).expect("payload chat");
    assert_eq!(chat.sender, "alice");
    assert_eq!(chat.content, "sin login");

    drop(write);
    drop(read);
    server.stop().await;
}

/// Fase 6 (día/noche): con `daynight.enabled`, al terminar el streaming del
/// spawn el cliente recibe `TOCLIENT_TIME_OF_DAY` con la hora normalizada en
/// `0.0..=1.0` (0.5 = mediodía; ver `lnet::ToClientTimeOfDay`).
#[tokio::test]
async fn daynight_sends_time_of_day_after_streaming() {
    // gen_radius por defecto (2): hay streaming real del área de spawn; la
    // hora se difunde JUSTO después de los bloques.
    let server =
        TestServer::spawn_with(ServerConfig::with_port(0).with_daynight_enabled(true)).await;
    let (mut read, write) = handshake(server.addr, "alice").await;

    // Lee frames hasta encontrar TOCLIENT_TIME_OF_DAY (entre los BLOCKDATA
    // del streaming puede haber otros frames difundidos).
    let mut time_of_day: Option<ToClientTimeOfDay> = None;
    let deadline = Instant::now() + Duration::from_secs(10);
    while time_of_day.is_none() {
        assert!(
            Instant::now() < deadline,
            "el cliente nunca recibió TOCLIENT_TIME_OF_DAY tras el streaming"
        );
        let frame = recv_frame(&mut read).await;
        let (cmd, payload) = decode_frame(&frame).expect("malformada");
        if cmd == TOCLIENT_TIME_OF_DAY {
            time_of_day = Some(decode_message(&payload).expect("payload TIME_OF_DAY"));
        }
    }
    let tod = time_of_day.expect("TIME_OF_DAY encontrado");
    assert!(
        (0.0..=1.0).contains(&tod.time) && tod.time.is_finite(),
        "la hora del día debe estar normalizada en 0.0..=1.0 (obtenida {})",
        tod.time
    );

    drop(write);
    drop(read);
    server.stop().await;
}
