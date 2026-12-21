//! Tests de integración del cliente headless contra un **servidor mock
//! autoproducido** (un `tokio::net::TcpListener` en `127.0.0.1:0` que habla el
//! protocolo de `lnet`). NO se depende de `lserver` (`AGENTS.md` §1): el mock
//! replica el handshake que `lserver` espera (INIT → HELLO + AUTH_ACCEPT →
//! INIT2) y manda los mensajes del subset de las fases 2-4.
//!
//! Cobertura:
//!
//! * handshake completo + `TOCLIENT_BLOCKDATA` (×2, bloques hechos a mano con
//!   `serialize_bulk(2, 1)`) + `TOCLIENT_ADDNODE` + `TOCLIENT_REMOVENODE`
//!   aplicados al `Map` local del cliente.
//! * `send_edit`: el mock recibe el frame `TOSERVER_EDIT_NODE` y asiért el
//!   comando y el payload decodificado.
//! * chat (fase 5): el mock difunde `TOCLIENT_CHAT_MESSAGE` y el cliente lo
//!   recibe como `ServerMessage::Chat`; `send_chat` manda
//!   `TOSERVER_CHAT_MESSAGE` con `sender` = `player_name`; un payload de
//!   chat corrupto devuelve `Error::Protocol` y cierra la conexión.
//! * login (fase 6, ola 2): con credenciales el cliente manda
//!   `TOSERVER_LOGIN` (cabecera BE `0x80 0x04` verificada en el mock) y el
//!   `TOCLIENT_LOGIN_OK` lo autentica (`authenticated_username`), pudiendo
//!   recibir mensajes normales después; `TOCLIENT_ACCESS_DENIED` con código
//!   `SERVER_ACCESSDENIED_WRONG_PASSWORD` → `Error::LoginDenied`; silencio
//!   tras el login → `Error::LoginTimeout` (timeout corto inyectado). Sin
//!   credenciales el handshake sigue funcionando IGUAL (regresión) y
//!   `daynight_time` es `None` hasta recibir un `TOCLIENT_TIME_OF_DAY`
//!   (cabecera BE `0x80 0x06` verificada en el mock).
//! * inventario/crafteo (ola 3): `TOCLIENT_INVENTORY` (`0x8007`) recibido y
//!   registrado en `inventory()`; `send_inventory_move` /
//!   `send_craft_request` / `send_inventory_request` emiten
//!   `TOSERVER_INVENTORY_MOVE` (`0x8008`), `TOSERVER_CRAFT_REQUEST`
//!   (`0x8009`) y `TOSERVER_INVENTORY_REQUEST` (`0x800A`) con sus payloads
//!   (cabeceras BE verificadas en el mock; los requests de payload unitario
//!   viajan con payload vacío).
//! * timeouts: servidor mudo tras el handshake → `read_message` devuelve
//!   `Err(Error::Timeout)` sin colgarse.
//! * handshake fallido: `TOCLIENT_ACCESS_DENIED` → `Error::AccessDenied`
//!   limpio; `TOCLIENT_HELLO` fuera de rango → `Error::Protocol` y cierre.

use std::time::{Duration, Instant};

use lclient::framing::{read_frame, write_frame};
use lclient::{
    Client, ClientConfig, Error, ServerMessage, DEFAULT_PLAYER_NAME, PROTOCOL_VERSION_MAX,
    PROTOCOL_VERSION_MIN, SERIALIZATION_VERSION,
};
use lcore::{NodeId, V3S};
use lmap::{MapBlock, MapNode};
use lnet::{
    decode_frame, decode_message, encode_frame, ToClientAccessDenied, ToClientAddNode,
    ToClientAuthAccept, ToClientBlockData, ToClientChatMessage, ToClientHello, ToClientInventory,
    ToClientInventoryEntry, ToClientLoginOk, ToClientRemoveNode, ToClientTimeOfDay,
    ToServerChatMessage, ToServerEditNode, ToServerInit, ToServerInit2, ToServerInventoryMove,
    ToServerLogin, SERVER_ACCESSDENIED_WRONG_PASSWORD, SERVER_ACCESSDENIED_WRONG_VERSION,
    TOCLIENT_ACCESS_DENIED, TOCLIENT_ADDNODE, TOCLIENT_AUTH_ACCEPT, TOCLIENT_BLOCKDATA,
    TOCLIENT_CHAT_MESSAGE, TOCLIENT_HELLO, TOCLIENT_INVENTORY, TOCLIENT_LOGIN_OK,
    TOCLIENT_REMOVENODE, TOCLIENT_TIME_OF_DAY, TOSERVER_CHAT_MESSAGE, TOSERVER_CRAFT_REQUEST,
    TOSERVER_EDIT_NODE, TOSERVER_INIT, TOSERVER_INIT2, TOSERVER_INVENTORY_MOVE,
    TOSERVER_INVENTORY_REQUEST, TOSERVER_LOGIN,
};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

/// Handshake del lado del mock: lee el `TOSERVER_INIT` del cliente y asiért
/// que announce el subset fase 4; responde `TOCLIENT_HELLO` +
/// `TOCLIENT_AUTH_ACCEPT` fabricados; lee el `TOSERVER_INIT2` (ACK con
/// `lang: None`, formato 5.7.0). Devuelve el `ToServerInit` recibido.
async fn mock_handshake(
    stream: &mut TcpStream,
    proto_version: u16,
    map_seed: u64,
    expected_player: &str,
) -> ToServerInit {
    // Etapa 1: TOSERVER_INIT del cliente.
    let frame = read_frame(stream).await.expect("mock: leer frame INIT");
    let (cmd, payload) = decode_frame(&frame).expect("mock: separar frame INIT");
    assert_eq!(
        cmd, TOSERVER_INIT,
        "el primer comando debe ser TOSERVER_INIT"
    );
    let init: ToServerInit = decode_message(&payload).expect("mock: decodificar INIT");
    assert_eq!(
        init.serialization_ver, SERIALIZATION_VERSION,
        "el cliente anuncia la versión de serialización del subset"
    );
    assert_eq!(init.compression_modes, 0, "sin compresión de red");
    assert_eq!(init.min_proto_version, PROTOCOL_VERSION_MIN);
    assert_eq!(init.max_proto_version, PROTOCOL_VERSION_MAX);
    assert_eq!(init.player_name, expected_player);

    // Etapa 2: TOCLIENT_HELLO fabricado (auth NONE; el subset lo único que
    // acepta el cliente).
    let hello = ToClientHello {
        serialization_ver: SERIALIZATION_VERSION,
        compression_mode: 0,
        proto_version,
        auth_methods: 0, // AUTH_MECHANISM_NONE
        legacy_player_name_casing: init.player_name.clone(),
        api_version: lcore::API_VERSION,
    };
    let frame = encode_frame(TOCLIENT_HELLO, &hello).expect("mock: codificar HELLO");
    write_frame(stream, &frame)
        .await
        .expect("mock: enviar HELLO");

    // Etapa 3: TOCLIENT_AUTH_ACCEPT fabricado (aceptación inmediata, subset
    // NONE; espeja el build_auth_accept de lserver).
    let accept = ToClientAuthAccept {
        position: lcore::V3F::ZERO,
        map_seed,
        recommended_send_interval: 0.1,
        sudo_auth_methods: 0,
    };
    let frame = encode_frame(TOCLIENT_AUTH_ACCEPT, &accept).expect("mock: codificar ACCEPT");
    write_frame(stream, &frame)
        .await
        .expect("mock: enviar ACCEPT");

    // Etapa 4: TOSERVER_INIT2 del cliente (ACK; lang: None).
    let frame = read_frame(stream).await.expect("mock: leer frame INIT2");
    let (cmd, payload) = decode_frame(&frame).expect("mock: separar frame INIT2");
    assert_eq!(
        cmd, TOSERVER_INIT2,
        "el ACK tras AUTH_ACCEPT debe ser INIT2"
    );
    let init2: ToServerInit2 = decode_message(&payload).expect("mock: decodificar INIT2");
    assert_eq!(init2.lang, None, "el cliente ACKea con lang None (5.7.0)");
    init
}

/// Bindea un listener en `127.0.0.1:0` y devuelve `(listener, addr)`.
async fn bind_mock() -> (TcpListener, std::net::SocketAddr) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind del mock");
    let addr = listener.local_addr().expect("local_addr del mock");
    (listener, addr)
}

/// Handshake completo + recepción y aplicación del mundo: 2
/// `TOCLIENT_BLOCKDATA` (bloques con `serialize_bulk(2, 1)`), un
/// `TOCLIENT_ADDNODE` y un `TOCLIENT_REMOVENODE`, más un frame centinela con
/// comando desconocido que detiene el bucle del test.
#[tokio::test]
async fn handshake_then_world_sync_end_to_end() {
    // Bloque A en (0,0,0): nodo (0,0,0) contenido 11 y nodo (1,2,3)
    // contenido 12 (este último será eliminado por el REMOVENODE).
    let mut block_a = MapBlock::new();
    block_a
        .set_node(V3S::ZERO, MapNode::new(NodeId(11)))
        .expect("set A origin");
    block_a
        .set_node(
            V3S::new(1, 2, 3),
            MapNode {
                param0: 12,
                param1: 7,
                param2: 3,
            },
        )
        .expect("set A (1,2,3)");
    let data_a = block_a.serialize_bulk(2, 1).expect("bulk A");
    assert_eq!(data_a.len(), 16384, "bulk (2,1) = 16 KiB por bloque");

    // Bloque B en (2,4,6): un solo nodo en la esquina (15,15,15).
    let mut block_b = MapBlock::new();
    block_b
        .set_node(V3S::new(15, 15, 15), MapNode::new(NodeId(13)))
        .expect("set B corner");
    let data_b = block_b.serialize_bulk(2, 1).expect("bulk B");

    let (listener, addr) = bind_mock().await;
    let server = tokio::spawn(async move {
        let (mut stream, _peer) = listener.accept().await.expect("accept del mock");
        mock_handshake(&mut stream, 7, 0xBEEF, "tester").await;

        // Dos bloques completos.
        for (pos, data) in [(V3S::ZERO, data_a), (V3S::new(2, 4, 6), data_b)] {
            let msg = ToClientBlockData { pos, data };
            let frame = encode_frame(TOCLIENT_BLOCKDATA, &msg).expect("codificar BLOCKDATA");
            write_frame(&mut stream, &frame)
                .await
                .expect("enviar BLOCKDATA");
        }

        // Un nodo suelto: pos absoluta (20,4,50) → bloque (1,0,3), local
        // (4,4,2) (división por piso entre 16). El campo `block` se manda
        // correcto, pero el cliente lo recalcula desde `pos`.
        let add = ToClientAddNode {
            block: V3S::new(1, 0, 3),
            pos: V3S::new(20, 4, 50),
            param0: 14,
            param1: 1,
            param2: 2,
        };
        let frame = encode_frame(TOCLIENT_ADDNODE, &add).expect("codificar ADDNODE");
        write_frame(&mut stream, &frame)
            .await
            .expect("enviar ADDNODE");

        // Un nodo eliminado: (1,2,3) es el contenido 12 del bloque A.
        let remove = ToClientRemoveNode {
            block: V3S::ZERO,
            pos: V3S::new(1, 2, 3),
        };
        let frame = encode_frame(TOCLIENT_REMOVENODE, &remove).expect("codificar REMOVENODE");
        write_frame(&mut stream, &frame)
            .await
            .expect("enviar REMOVENODE");

        // Centinela: comando desconocido (0x7777) con payload basura — el
        // bucle del test para al recibirlo y también prueba la variante
        // Unknown del protocolo.
        write_frame(&mut stream, &[0x77, 0x77, 0xDE, 0xAD])
            .await
            .expect("enviar centinela");
        // Al terminar la tarea el stream se suelta: el cliente ve EOF.
    });

    // Cliente: handshake completo contra el mock.
    let config = ClientConfig::new(addr)
        .with_player_name("tester")
        .with_read_timeout(Duration::from_secs(5));
    let mut client = Client::connect(config)
        .await
        .expect("el handshake con el mock debe completar");
    assert!(client.is_connected());

    // Los datos del handshake quedan accesibles.
    let hello = client.hello().expect("hello guardado");
    assert_eq!(hello.proto_version, 7);
    assert_eq!(hello.auth_methods, 0);
    let accept = client.auth_accept().expect("auth_accept guardado");
    assert_eq!(accept.map_seed, 0xBEEF);
    assert_eq!(accept.recommended_send_interval, 0.1);

    // Bucle de recepción: 4 mensajes del mundo + centinela Unknown.
    let mut counts = (0, 0, 0); // (blockdatas, addnodes, removenodes)
    let mut saw_sentinel = false;
    loop {
        let msg = client.read_message().await.expect("mensaje del mock");
        match &msg {
            ServerMessage::BlockData(_) => counts.0 += 1,
            ServerMessage::AddNode(_) => counts.1 += 1,
            ServerMessage::RemoveNode(_) => counts.2 += 1,
            ServerMessage::Unknown(cmd) => {
                assert_eq!(*cmd, 0x7777, "el centinela es el último frame");
                saw_sentinel = true;
            }
            other => panic!("mensaje inesperado durante la sincronía: {other}"),
        }
        client
            .apply_message(&msg)
            .expect("apply_message no debe fallar con datos del mock");
        if saw_sentinel {
            break;
        }
    }
    assert_eq!(counts, (2, 1, 1), "2 BLOCKDATA + 1 ADDNODE + 1 REMOVENODE");

    // El mock ya envió todo (el bucle recibió su centinela), así que su
    // tarea termina al instante. Se awaits AQUÍ —antes de tomar guardas de
    // los bloques— para no sostener ningún lock a través de un await
    // (clippy::await_holding_lock).
    server.await.expect("la tarea del mock terminó sin pánico");

    // Aserciones contra el Map local del cliente.
    let world = client.world();
    // 2 bloques recibidos + 1 creado por el ADDNODE = 3. El REMOVENODE no
    // elimina el bloque (solo marca el nodo).
    assert_eq!(world.block_count(), 3);

    // Bloque A: bulk decodificado; el nodo (1,2,3) quedó en IGNORE.
    let a = world.get_block(V3S::ZERO).expect("bloque A");
    let ga = a.read().expect("read A");
    assert_eq!(
        ga.get_node(V3S::ZERO).expect("get A origin"),
        MapNode::new(NodeId(11)),
        "el bulk de BLOCKDATA se decodifica con serialize_bulk(2,1)"
    );
    assert_eq!(
        ga.get_node(V3S::new(1, 2, 3)).expect("get A (1,2,3)"),
        MapNode::IGNORE,
        "REMOVENODE deja el nodo en IGNORE (subset fase 4)"
    );
    drop(ga);

    // Bloque B: esquina (15,15,15) con contenido 13.
    let b = world.get_block(V3S::new(2, 4, 6)).expect("bloque B");
    let gb = b.read().expect("read B");
    assert_eq!(
        gb.get_node(V3S::new(15, 15, 15)).expect("get B corner"),
        MapNode::new(NodeId(13))
    );
    drop(gb);

    // ADDNODE: bloque (1,0,3) creado sobre la marcha con coords locales
    // derivadas de la posición absoluta (20,4,50) → (4,4,2).
    let c = world
        .get_block(V3S::new(1, 0, 3))
        .expect("bloque creado por ADDNODE");
    let gc = c.read().expect("read C");
    assert_eq!(
        gc.get_node(V3S::new(4, 4, 2)).expect("get C (4,4,2)"),
        MapNode {
            param0: 14,
            param1: 1,
            param2: 2,
        },
        "ADDNODE aplica el nodo en la posición absoluta con params crudos"
    );
    drop(gc);
}

/// `send_edit`: el mock recibe el frame `TOSERVER_EDIT_NODE` después del
/// handshake y asiért el comando y el payload decodificado
/// (`ToServerEditNode { pos, content }`).
#[tokio::test]
async fn send_edit_reaches_mock_server() {
    let (listener, addr) = bind_mock().await;
    let (tx, rx) = oneshot::channel::<ToServerEditNode>();

    let server = tokio::spawn(async move {
        let (mut stream, _peer) = listener.accept().await.expect("accept del mock");
        mock_handshake(&mut stream, 7, 0, DEFAULT_PLAYER_NAME).await;

        // El siguiente frame debe ser la edición.
        let frame = read_frame(&mut stream).await.expect("mock: leer edición");
        let (cmd, payload) = decode_frame(&frame).expect("mock: separar frame");
        assert_eq!(
            cmd, TOSERVER_EDIT_NODE,
            "el comando de edición es TOSERVER_EDIT_NODE (0x8001)"
        );
        let edit: ToServerEditNode = decode_message(&payload).expect("mock: decodificar edición");
        tx.send(edit).expect("mock: notificar al test");
        // El servidor no responde a las ediciones (decisión documentada en
        // lnet::TOSERVER_EDIT_NODE); al terminar la tarea se cierra.
    });

    let config = ClientConfig::new(addr).with_read_timeout(Duration::from_secs(5));
    let mut client = Client::connect(config)
        .await
        .expect("handshake con el mock");

    client
        .send_edit(V3S::new(3, 4, 5), "default:stone")
        .await
        .expect("send_edit debe enviar el frame");

    // El test espera la edición decodificada por el mock (con timeout para
    // no colgarse si el mock muriera).
    let received = tokio::time::timeout(Duration::from_secs(5), rx)
        .await
        .expect("la edición debe llegar sin timeout")
        .expect("el canal del mock debe estar abierto");
    assert_eq!(received.pos, V3S::new(3, 4, 5));
    assert_eq!(received.content, "default:stone");

    server.await.expect("la tarea del mock terminó sin pánico");
}

/// Timeouts: servidor mudo después del handshake. `read_message` debe
/// devolver `Err(Error::Timeout)` sin colgarse (y cerrar la conexión, porque
/// un frame a medias desincronizaría el stream).
#[tokio::test]
async fn silent_server_times_out_without_hanging() {
    let (listener, addr) = bind_mock().await;

    let server = tokio::spawn(async move {
        let (mut stream, _peer) = listener.accept().await.expect("accept del mock");
        mock_handshake(&mut stream, 7, 0, DEFAULT_PLAYER_NAME).await;
        // Silencio absoluto: el mock mantiene la conexión abierta un rato
        // (el test aborta la tarea al terminar).
        tokio::time::sleep(Duration::from_secs(30)).await;
    });

    let config = ClientConfig::new(addr).with_read_timeout(Duration::from_millis(300));
    let mut client = Client::connect(config)
        .await
        .expect("handshake (el mock guarda silencio después)");
    assert!(client.is_connected());

    let started = Instant::now();
    // Red de seguridad: si read_message se colgara, el timeout exterior
    // falla el test en vez de colgarlo.
    let outcome = tokio::time::timeout(Duration::from_secs(5), client.read_message()).await;
    let err = outcome
        .expect("read_message debe devolver Err por timeout, sin colgarse")
        .expect_err("servidor mudo → el timeout interno debe disparar");
    assert!(
        matches!(err, Error::Timeout(d) if d == Duration::from_millis(300)),
        "el error debe ser Timeout con el timeout configurado, got {err:?}"
    );
    assert!(
        started.elapsed() >= Duration::from_millis(200),
        "debe esperar al menos el timeout configurado"
    );
    assert!(
        !client.is_connected(),
        "el timeout cierra la conexión (frame parcial = stream desincronizado)"
    );

    server.abort(); // no esperar los 30 s de silencio del mock
}

/// Handshake fallido: el servidor responde `TOCLIENT_ACCESS_DENIED` (como en
/// la compuerta de versión de `lserver`). `Client::connect` debe reportarlo
/// limpiamente como `Error::AccessDenied` con código y razón del servidor.
#[tokio::test]
async fn access_denied_during_handshake_is_reported_cleanly() {
    let (listener, addr) = bind_mock().await;

    let server = tokio::spawn(async move {
        let (mut stream, _peer) = listener.accept().await.expect("accept del mock");
        // Leer el INIT del cliente (y comprobar que es el esperado).
        let frame = read_frame(&mut stream).await.expect("mock: leer INIT");
        let (cmd, _) = decode_frame(&frame).expect("mock: separar frame");
        assert_eq!(cmd, TOSERVER_INIT);

        // Rechazo inmediato (espeja el WRONG_VERSION de lserver).
        let denied = ToClientAccessDenied {
            code: SERVER_ACCESSDENIED_WRONG_VERSION,
            reason: "mock: no protocol overlap".to_owned(),
            reconnect: false,
        };
        let frame = encode_frame(TOCLIENT_ACCESS_DENIED, &denied).expect("codificar DENIED");
        write_frame(&mut stream, &frame)
            .await
            .expect("enviar DENIED");
        // Cierre limpio.
    });

    let config = ClientConfig::new(addr).with_read_timeout(Duration::from_secs(5));
    let err = Client::connect(config)
        .await
        .expect_err("ACCESS_DENIED debe hacer fallar connect limpiamente");
    match err {
        Error::AccessDenied { code, reason } => {
            assert_eq!(code, SERVER_ACCESSDENIED_WRONG_VERSION);
            assert_eq!(reason, "mock: no protocol overlap");
        }
        other => panic!("se esperaba AccessDenied, got {other:?}"),
    }

    server.await.expect("la tarea del mock terminó sin pánico");
}

/// El `TOCLIENT_HELLO` con `proto_version` fuera del rango anunciado por el
/// cliente (`1..=7`) debe rechazarse con `Error::Protocol` (validación del
/// subset en el cliente) y el cliente debe cerrar la conexión limpiamente.
#[tokio::test]
async fn hello_out_of_protocol_range_is_rejected_and_closed() {
    let (listener, addr) = bind_mock().await;

    let server = tokio::spawn(async move {
        let (mut stream, _peer) = listener.accept().await.expect("accept del mock");
        let frame = read_frame(&mut stream).await.expect("mock: leer INIT");
        let (cmd, _) = decode_frame(&frame).expect("mock: separar frame");
        assert_eq!(cmd, TOSERVER_INIT);

        // HELLO con proto 8: fuera del 1..=7 que anuncia el cliente.
        let hello = ToClientHello {
            serialization_ver: SERIALIZATION_VERSION,
            compression_mode: 0,
            proto_version: PROTOCOL_VERSION_MAX + 1,
            auth_methods: 0,
            legacy_player_name_casing: String::new(),
            api_version: lcore::API_VERSION,
        };
        let frame = encode_frame(TOCLIENT_HELLO, &hello).expect("codificar HELLO");
        write_frame(&mut stream, &frame)
            .await
            .expect("enviar HELLO");

        // El cliente debe rechazar y cerrar: la siguiente lectura es EOF.
        let result = read_frame(&mut stream).await;
        assert!(
            matches!(result, Err(lcore::Error::Io(_))),
            "el cierre del cliente debe ser un EOF limpio, got {result:?}"
        );
    });

    let config = ClientConfig::new(addr).with_read_timeout(Duration::from_secs(5));
    let err = Client::connect(config)
        .await
        .expect_err("un HELLO fuera de rango debe rechazarse");
    assert!(
        matches!(err, Error::Protocol(_)),
        "el rechazo debe ser Error::Protocol, got {err:?}"
    );
    assert!(
        err.to_string().contains("protocol version"),
        "el error debe mencionar la versión de protocolo, got {err}"
    );

    server.await.expect("la tarea del mock terminó sin pánico");
}

/// Chat entrante (fase 5): el mock difunde `TOCLIENT_CHAT_MESSAGE` (`0x8003`)
/// y el cliente lo recibe por `read_message` como `ServerMessage::Chat` con
/// sus campos (`sender`/`content`); `apply_message` no falla (el chat no
/// afecta al mundo).
#[tokio::test]
async fn chat_message_from_server_is_received() {
    let (listener, addr) = bind_mock().await;

    let server = tokio::spawn(async move {
        let (mut stream, _peer) = listener.accept().await.expect("accept del mock");
        mock_handshake(&mut stream, 7, 0, "tester").await;

        let chat = ToClientChatMessage {
            sender: "alice".to_owned(),
            content: "hola".to_owned(),
        };
        let frame = encode_frame(TOCLIENT_CHAT_MESSAGE, &chat).expect("codificar CHAT");
        write_frame(&mut stream, &frame).await.expect("enviar CHAT");
        // La tarea termina y el stream se suelta: el cliente ve EOF en la
        // siguiente lectura (el test ya leyó su único mensaje; los bytes
        // escritos llegan antes que el FIN de TCP).
    });

    let config = ClientConfig::new(addr)
        .with_player_name("tester")
        .with_read_timeout(Duration::from_secs(5));
    let mut client = Client::connect(config)
        .await
        .expect("handshake con el mock");

    let msg = client
        .read_message()
        .await
        .expect("mensaje de chat del mock");
    match &msg {
        ServerMessage::Chat(chat) => {
            assert_eq!(chat.sender, "alice", "el remitente viaja en el payload");
            assert_eq!(chat.content, "hola", "el contenido viaja en el payload");
        }
        other => panic!("se esperaba ServerMessage::Chat, got {other}"),
    }
    client
        .apply_message(&msg)
        .expect("apply_message con Chat debe ser Ok (loguea y sigue)");

    server.await.expect("la tarea del mock terminó sin pánico");
}

/// `send_chat` (fase 5): el mock recibe el frame `TOSERVER_CHAT_MESSAGE`
/// (`0x8002`) después del handshake y asiért el comando y el payload
/// decodificado (`ToServerChatMessage { sender, content }`): el `sender` es
/// el `player_name` del cliente y el `content`, el texto enviado.
#[tokio::test]
async fn send_chat_reaches_mock_server() {
    let (listener, addr) = bind_mock().await;
    let (tx, rx) = oneshot::channel::<ToServerChatMessage>();

    let server = tokio::spawn(async move {
        let (mut stream, _peer) = listener.accept().await.expect("accept del mock");
        mock_handshake(&mut stream, 7, 0, "tester").await;

        // El siguiente frame debe ser el chat.
        let frame = read_frame(&mut stream).await.expect("mock: leer chat");
        let (cmd, payload) = decode_frame(&frame).expect("mock: separar frame");
        assert_eq!(
            cmd, TOSERVER_CHAT_MESSAGE,
            "el comando de chat es TOSERVER_CHAT_MESSAGE (0x8002)"
        );
        let chat: ToServerChatMessage = decode_message(&payload).expect("mock: decodificar chat");
        tx.send(chat).expect("mock: notificar al test");
        // Al terminar la tarea el stream se suelta: el cliente ve EOF.
    });

    let config = ClientConfig::new(addr)
        .with_player_name("tester")
        .with_read_timeout(Duration::from_secs(5));
    let mut client = Client::connect(config)
        .await
        .expect("handshake con el mock");

    client
        .send_chat("hola")
        .await
        .expect("send_chat debe enviar el frame");

    // El test espera el chat decodificado por el mock (con timeout para no
    // colgarse si el mock muriera).
    let received = tokio::time::timeout(Duration::from_secs(5), rx)
        .await
        .expect("el chat debe llegar sin timeout")
        .expect("el canal del mock debe estar abierto");
    assert_eq!(
        received.sender, "tester",
        "el sender es el player_name del cliente"
    );
    assert_eq!(received.content, "hola");

    server.await.expect("la tarea del mock terminó sin pánico");
}

/// Payload corrupto de chat: `read_message` debe devolver `Error::Protocol`
/// (mismo camino que los demás comandos conocidos) y cerrar la conexión.
#[tokio::test]
async fn corrupted_chat_payload_is_protocol_error() {
    let (listener, addr) = bind_mock().await;

    let server = tokio::spawn(async move {
        let (mut stream, _peer) = listener.accept().await.expect("accept del mock");
        mock_handshake(&mut stream, 7, 0, DEFAULT_PLAYER_NAME).await;

        // TOCLIENT_CHAT_MESSAGE (0x8003) con payload basura (bincode
        // truncado): el cliente debe rechazarlo sin pánico.
        write_frame(&mut stream, &[0x80, 0x03, 0xDE, 0xAD])
            .await
            .expect("enviar CHAT corrupto");
        // El error de lectura cierra la conexión del cliente: la siguiente
        // lectura del mock es un EOF limpio.
        let result = read_frame(&mut stream).await;
        assert!(
            matches!(result, Err(lcore::Error::Io(_))),
            "el cierre del cliente debe ser un EOF limpio, got {result:?}"
        );
    });

    let config = ClientConfig::new(addr).with_read_timeout(Duration::from_secs(5));
    let mut client = Client::connect(config)
        .await
        .expect("handshake con el mock");

    let err = client
        .read_message()
        .await
        .expect_err("payload corrupto de chat → Err");
    assert!(
        matches!(err, Error::Protocol(_)),
        "debe ser Error::Protocol, got {err:?}"
    );
    assert!(
        err.to_string().contains("TOCLIENT_CHAT_MESSAGE"),
        "el error debe nombrar el comando, got {err}"
    );
    assert!(
        !client.is_connected(),
        "el error de lectura cierra la conexión (frame posiblemente parcial)"
    );

    server.await.expect("la tarea del mock terminó sin pánico");
}

// ---------------------------------------------------------------------------
// Fase 6 (ola 2): login opcional y hora del día
// ---------------------------------------------------------------------------

/// Login exitoso: con credenciales, el cliente manda `TOSERVER_LOGIN`
/// (cabecera big-endian `0x80 0x04` verificada en el mock) tras el handshake;
/// el mock responde `TOCLIENT_LOGIN_OK` (`0x8005`) y el cliente queda
/// autenticado (`authenticated_username() == Some`), pudiendo recibir mensajes
/// normales después (aquí, un `TOCLIENT_TIME_OF_DAY`).
#[tokio::test]
async fn login_success_authenticates_client_and_session_continues() {
    let (listener, addr) = bind_mock().await;
    let (tx, rx) = oneshot::channel::<ToServerLogin>();

    let server = tokio::spawn(async move {
        let (mut stream, _peer) = listener.accept().await.expect("accept del mock");
        mock_handshake(&mut stream, 7, 0, "alice").await;

        // El siguiente frame debe ser el login (0x8004). Se verifica la
        // cabecera big-endian de la extensión ANTES de decodificar (mismo
        // patrón que los tests de cable de lnet).
        let frame = read_frame(&mut stream).await.expect("mock: leer login");
        assert_eq!(
            &frame[..2],
            &[0x80, 0x04],
            "la cabecera BE de TOSERVER_LOGIN (0x8004) debe ser 0x80 0x04"
        );
        let (cmd, payload) = decode_frame(&frame).expect("mock: separar frame");
        assert_eq!(cmd, TOSERVER_LOGIN);
        let login: ToServerLogin = decode_message(&payload).expect("mock: decodificar login");
        tx.send(login).expect("mock: notificar al test");

        // Acepta el login con el username AUTENTICADO (lo fija el servidor).
        let ok = ToClientLoginOk {
            username: "alice".to_owned(),
        };
        let frame = encode_frame(TOCLIENT_LOGIN_OK, &ok).expect("codificar LOGIN_OK");
        assert_eq!(
            &frame[..2],
            &[0x80, 0x05],
            "la cabecera BE de TOCLIENT_LOGIN_OK (0x8005) debe ser 0x80 0x05"
        );
        write_frame(&mut stream, &frame)
            .await
            .expect("enviar LOGIN_OK");

        // Mensaje normal posterior al login: hora del mundo (0x8006).
        let tod = ToClientTimeOfDay { time: 0.5 };
        let frame = encode_frame(TOCLIENT_TIME_OF_DAY, &tod).expect("codificar TIME_OF_DAY");
        write_frame(&mut stream, &frame)
            .await
            .expect("enviar TIME_OF_DAY");
        // Al terminar la tarea el stream se suelta: el cliente ve EOF en la
        // siguiente lectura (los bytes ya escritos llegan antes que el FIN).
    });

    let config = ClientConfig::new(addr)
        .with_player_name("alice")
        .with_credentials("alice", "s3cret!")
        .with_read_timeout(Duration::from_secs(5));
    let mut client = Client::connect(config)
        .await
        .expect("handshake + login con el mock deben completar");
    assert!(client.is_connected());
    assert_eq!(
        client.authenticated_username(),
        Some("alice"),
        "el login exitoso autentica al cliente"
    );
    // El TIME_OF_DAY aún no se ha leído: la hora sigue siendo None.
    assert_eq!(client.daynight_time(), None);

    // El login llegó al mock con las credenciales configuradas.
    let received = tokio::time::timeout(Duration::from_secs(5), rx)
        .await
        .expect("el login debe llegar sin timeout")
        .expect("el canal del mock debe estar abierto");
    assert_eq!(received.username, "alice");
    assert_eq!(received.password, "s3cret!");

    // Mensajes normales después del login: el TIME_OF_DAY del mock.
    let msg = client
        .read_message()
        .await
        .expect("TIME_OF_DAY después del login");
    assert!(
        matches!(msg, ServerMessage::TimeOfDay(ref t) if t.time == 0.5),
        "se esperaba TimeOfDay(0.5), got {msg}"
    );
    client
        .apply_message(&msg)
        .expect("apply_message con TimeOfDay debe ser Ok");
    assert_eq!(
        client.daynight_time(),
        Some(0.5),
        "la hora queda registrada al recibir el mensaje"
    );

    server.await.expect("la tarea del mock terminó sin pánico");
}

/// Login rechazado: el mock responde `TOCLIENT_ACCESS_DENIED` con código
/// `SERVER_ACCESSDENIED_WRONG_PASSWORD` (0) → `connect` falla con el error
/// tipado `Error::LoginDenied` (código + razón del servidor), sin pánico.
#[tokio::test]
async fn login_denied_wrong_password_is_typed_error() {
    let (listener, addr) = bind_mock().await;

    let server = tokio::spawn(async move {
        let (mut stream, _peer) = listener.accept().await.expect("accept del mock");
        mock_handshake(&mut stream, 7, 0, "alice").await;

        // Leer el TOSERVER_LOGIN del cliente.
        let frame = read_frame(&mut stream).await.expect("mock: leer login");
        let (cmd, _) = decode_frame(&frame).expect("mock: separar frame");
        assert_eq!(cmd, TOSERVER_LOGIN, "el login llega tras INIT2");

        // Rechazo: ACCESS_DENIED con WRONG_PASSWORD (código 0; semántica
        // upstream de la verificación fallida, ver lnet::TOSERVER_LOGIN).
        let denied = ToClientAccessDenied {
            code: SERVER_ACCESSDENIED_WRONG_PASSWORD,
            reason: "Invalid password".to_owned(),
            reconnect: false,
        };
        let frame = encode_frame(TOCLIENT_ACCESS_DENIED, &denied).expect("codificar DENIED");
        write_frame(&mut stream, &frame)
            .await
            .expect("enviar DENIED");
        // Cierre limpio al terminar la tarea.
    });

    let config = ClientConfig::new(addr)
        .with_player_name("alice")
        .with_credentials("alice", "wrong!")
        .with_read_timeout(Duration::from_secs(5));
    let err = Client::connect(config)
        .await
        .expect_err("login rechazado → connect debe fallar limpiamente");
    match err {
        Error::LoginDenied { code, reason } => {
            assert_eq!(code, SERVER_ACCESSDENIED_WRONG_PASSWORD);
            assert_eq!(reason, "Invalid password");
        }
        other => panic!("se esperaba LoginDenied, got {other:?}"),
    }

    server.await.expect("la tarea del mock terminó sin pánico");
}

/// Timeout de login: el mock completa el handshake y recibe el
/// `TOSERVER_LOGIN`, pero NO responde → `connect` falla con
/// `Error::LoginTimeout` tras el `login_timeout` inyectado (300 ms; el valor
/// de producción es 10 s — `DEFAULT_LOGIN_TIMEOUT`— y sería innecesariamente
/// lento en tests).
#[tokio::test]
async fn login_timeout_is_typed_error() {
    let (listener, addr) = bind_mock().await;

    let server = tokio::spawn(async move {
        let (mut stream, _peer) = listener.accept().await.expect("accept del mock");
        mock_handshake(&mut stream, 7, 0, DEFAULT_PLAYER_NAME).await;

        // Leer el login del cliente (sí lo envió) y guardar silencio.
        let frame = read_frame(&mut stream).await.expect("mock: leer login");
        let (cmd, _) = decode_frame(&frame).expect("mock: separar frame");
        assert_eq!(cmd, TOSERVER_LOGIN);
        // Silencio absoluto: el mock mantiene la conexión abierta un rato
        // (el test aborta la tarea al terminar).
        tokio::time::sleep(Duration::from_secs(30)).await;
    });

    // Credenciales SÍ requeridas: sin el par completo, `connect` salta la
    // etapa de login por diseño (flujo de las fases 4-5) y nunca llegaría el
    // timeout que este test exercise. El mock espera recibir `TOSERVER_LOGIN`
    // (lo assert-ea abajo) y guardarse silencio → `LoginTimeout`.
    let config = ClientConfig::new(addr)
        .with_credentials("alice", "s3cret!")
        .with_read_timeout(Duration::from_secs(5))
        .with_login_timeout(Duration::from_millis(300));
    let started = Instant::now();
    let err = Client::connect(config)
        .await
        .expect_err("sin respuesta al login → connect debe fallar");
    assert!(
        matches!(err, Error::LoginTimeout(d) if d == Duration::from_millis(300)),
        "debe ser LoginTimeout con el timeout configurado, got {err:?}"
    );
    assert!(
        started.elapsed() >= Duration::from_millis(200),
        "debe esperar al menos el login_timeout configurado"
    );

    server.abort(); // no esperar los 30 s de silencio del mock
}

/// Regresión (sin credenciales): el handshake completo sigue funcionando
/// IGUAL que en las fases 4-5 (INIT → HELLO + AUTH_ACCEPT → INIT2, sin
/// `TOSERVER_LOGIN`), y `daynight_time()` es `None` hasta recibir un
/// `TOCLIENT_TIME_OF_DAY`.
#[tokio::test]
async fn handshake_without_credentials_is_unchanged() {
    let (listener, addr) = bind_mock().await;

    let server = tokio::spawn(async move {
        let (mut stream, _peer) = listener.accept().await.expect("accept del mock");
        mock_handshake(&mut stream, 7, 0xBEEF, DEFAULT_PLAYER_NAME).await;
        // Centinela: comando desconocido (0x7777) para que el bucle del test
        // pare. Si el cliente hubiera mandado un TOSERVER_LOGIN inesperado,
        // mock_handshake ya lo habría detectado (lee INIT2 y termina).
        write_frame(&mut stream, &[0x77, 0x77, 0xDE, 0xAD])
            .await
            .expect("enviar centinela");
    });

    // Sin credenciales (defaults): flujo idéntico a las fases 4-5.
    let config = ClientConfig::new(addr).with_read_timeout(Duration::from_secs(5));
    let mut client = Client::connect(config)
        .await
        .expect("handshake sin credenciales debe completar");
    assert!(client.is_connected());
    assert_eq!(
        client.authenticated_username(),
        None,
        "sin login, nadie está autenticado"
    );
    assert_eq!(
        client.daynight_time(),
        None,
        "sin TOCLIENT_TIME_OF_DAY recibido, no hay hora del mundo"
    );
    // Los datos del handshake quedan accesible como siempre (regresión).
    assert!(client.hello().is_some());
    assert!(client.auth_accept().is_some());

    // El bucle de recepción sigue funcionando igual (centinela Unknown).
    let msg = client.read_message().await.expect("centinela del mock");
    assert!(matches!(msg, ServerMessage::Unknown(0x7777)));
    client
        .apply_message(&msg)
        .expect("apply_message con Unknown debe ser Ok");

    server.await.expect("la tarea del mock terminó sin pánico");
}

/// `TOCLIENT_TIME_OF_DAY` (0x8006): el mock envía la hora con la cabecera
/// big-endian de extensión verificada (`0x80 0x06`, mismo patrón que los
/// tests de cable de chat/edición) y `daynight_time()` refleja el valor;
/// `apply_message` no lo toca (no hay estado de mundo que aplicar).
#[tokio::test]
async fn time_of_day_updates_daynight_time() {
    let (listener, addr) = bind_mock().await;

    let server = tokio::spawn(async move {
        let (mut stream, _peer) = listener.accept().await.expect("accept del mock");
        mock_handshake(&mut stream, 7, 0, DEFAULT_PLAYER_NAME).await;

        // Mediodía (0.5).
        let tod = ToClientTimeOfDay { time: 0.5 };
        let frame = encode_frame(TOCLIENT_TIME_OF_DAY, &tod).expect("codificar TIME_OF_DAY");
        assert_eq!(
            &frame[..2],
            &[0x80, 0x06],
            "la cabecera BE de TOCLIENT_TIME_OF_DAY (0x8006) debe ser 0x80 0x06"
        );
        write_frame(&mut stream, &frame)
            .await
            .expect("enviar TIME_OF_DAY");

        // Medianoche (0.0): el segundo mensaje actualiza el valor registrado.
        let tod = ToClientTimeOfDay { time: 0.0 };
        let frame = encode_frame(TOCLIENT_TIME_OF_DAY, &tod).expect("codificar TIME_OF_DAY");
        write_frame(&mut stream, &frame)
            .await
            .expect("enviar TIME_OF_DAY 2");
        // Al terminar la tarea el stream se suelta: el cliente ve EOF.
    });

    let config = ClientConfig::new(addr).with_read_timeout(Duration::from_secs(5));
    let mut client = Client::connect(config)
        .await
        .expect("handshake con el mock");
    assert_eq!(
        client.daynight_time(),
        None,
        "aún no se recibió ningún TOCLIENT_TIME_OF_DAY"
    );

    let msg = client
        .read_message()
        .await
        .expect("TIME_OF_DAY 0.5 del mock");
    assert!(
        matches!(msg, ServerMessage::TimeOfDay(ref t) if t.time == 0.5),
        "se esperaba TimeOfDay(0.5), got {msg}"
    );
    client
        .apply_message(&msg)
        .expect("apply_message con TimeOfDay debe ser Ok (no toca el Map)");
    assert_eq!(
        client.daynight_time(),
        Some(0.5),
        "daynight_time refleja el valor recibido"
    );
    assert_eq!(
        client.world().block_count(),
        0,
        "TimeOfDay no añade bloques al mundo local"
    );

    let msg = client
        .read_message()
        .await
        .expect("TIME_OF_DAY 0.0 del mock");
    client
        .apply_message(&msg)
        .expect("apply_message con TimeOfDay debe ser Ok");
    assert_eq!(
        client.daynight_time(),
        Some(0.0),
        "el segundo mensaje actualiza la hora registrada"
    );

    server.await.expect("la tarea del mock terminó sin pánico");
}

// ---------------------------------------------------------------------------
// Ola 3 + gameplay: cable de inventario/crafteo
// ---------------------------------------------------------------------------

/// `TOCLIENT_INVENTORY` (`0x8007`): el mock envía un snapshot (cabecera BE
/// de extensión verificada) y el cliente lo recibe como
/// `ServerMessage::Inventory`, lo registra en `inventory()` al leerlo y
/// `apply_message` no toca el mundo (no hay estado de mundo que aplicar).
#[tokio::test]
async fn inventory_snapshot_from_server_is_received_and_recorded() {
    let (listener, addr) = bind_mock().await;

    let server = tokio::spawn(async move {
        let (mut stream, _peer) = listener.accept().await.expect("accept del mock");
        mock_handshake(&mut stream, 7, 0, DEFAULT_PLAYER_NAME).await;

        // Snapshot con dos entradas (main + craftresult), como lo codifica
        // lserver tras el handshake.
        let snapshot = ToClientInventory {
            entries: vec![
                ToClientInventoryEntry {
                    list: "main".to_owned(),
                    slot: 0,
                    item: "default:wood".to_owned(),
                    count: 6,
                },
                ToClientInventoryEntry {
                    list: "craftresult".to_owned(),
                    slot: 0,
                    item: "default:planks".to_owned(),
                    count: 4,
                },
            ],
        };
        let frame = encode_frame(TOCLIENT_INVENTORY, &snapshot).expect("codificar INVENTORY");
        assert_eq!(
            &frame[..2],
            &[0x80, 0x07],
            "la cabecera BE de TOCLIENT_INVENTORY (0x8007) debe ser 0x80 0x07"
        );
        write_frame(&mut stream, &frame)
            .await
            .expect("enviar INVENTORY");
        // Al terminar la tarea el stream se suelta: el cliente ve EOF.
    });

    let config = ClientConfig::new(addr).with_read_timeout(Duration::from_secs(5));
    let mut client = Client::connect(config)
        .await
        .expect("handshake con el mock");
    assert_eq!(
        client.inventory(),
        None,
        "aún no se recibió ningún TOCLIENT_INVENTORY"
    );

    let msg = client.read_message().await.expect("INVENTORY del mock");
    match &msg {
        ServerMessage::Inventory(snapshot) => {
            assert_eq!(snapshot.entries.len(), 2);
            assert_eq!(snapshot.entries[0].list, "main");
            assert_eq!(snapshot.entries[0].slot, 0);
            assert_eq!(snapshot.entries[0].item, "default:wood");
            assert_eq!(snapshot.entries[0].count, 6);
            assert_eq!(snapshot.entries[1].list, "craftresult");
            assert_eq!(snapshot.entries[1].count, 4);
        }
        other => panic!("se esperaba ServerMessage::Inventory, got {other}"),
    }
    client
        .apply_message(&msg)
        .expect("apply_message con Inventory debe ser Ok (no toca el Map)");
    assert_eq!(
        client.inventory().map(|s| s.entries.len()),
        Some(2),
        "el snapshot queda registrado al recibir el mensaje"
    );
    assert_eq!(
        client.world().block_count(),
        0,
        "Inventory no añade bloques al mundo local"
    );

    server.await.expect("la tarea del mock terminó sin pánico");
}

/// `send_inventory_move`: el mock recibe el frame `TOSERVER_INVENTORY_MOVE`
/// (`0x8008`) después del handshake y asiért el comando y el payload
/// decodificado (`ToServerInventoryMove`).
#[tokio::test]
async fn send_inventory_move_reaches_mock_server() {
    let (listener, addr) = bind_mock().await;
    let (tx, rx) = oneshot::channel::<ToServerInventoryMove>();

    let server = tokio::spawn(async move {
        let (mut stream, _peer) = listener.accept().await.expect("accept del mock");
        mock_handshake(&mut stream, 7, 0, "tester").await;

        // El siguiente frame debe ser el movimiento (0x8008).
        let frame = read_frame(&mut stream).await.expect("mock: leer move");
        assert_eq!(
            &frame[..2],
            &[0x80, 0x08],
            "la cabecera BE de TOSERVER_INVENTORY_MOVE (0x8008) debe ser 0x80 0x08"
        );
        let (cmd, payload) = decode_frame(&frame).expect("mock: separar frame");
        assert_eq!(cmd, TOSERVER_INVENTORY_MOVE);
        let mv: ToServerInventoryMove = decode_message(&payload).expect("mock: decodificar move");
        tx.send(mv).expect("mock: notificar al test");
        // Al terminar la tarea el stream se suelta: el cliente ve EOF.
    });

    let config = ClientConfig::new(addr)
        .with_player_name("tester")
        .with_read_timeout(Duration::from_secs(5));
    let mut client = Client::connect(config)
        .await
        .expect("handshake con el mock");

    client
        .send_inventory_move("main", 0, "craft", 4, 1)
        .await
        .expect("send_inventory_move debe enviar el frame");

    let received = tokio::time::timeout(Duration::from_secs(5), rx)
        .await
        .expect("el move debe llegar sin timeout")
        .expect("el canal del mock debe estar abierto");
    assert_eq!(received.from_list, "main");
    assert_eq!(received.from_slot, 0);
    assert_eq!(received.to_list, "craft");
    assert_eq!(received.to_slot, 4);
    assert_eq!(received.count, 1);

    server.await.expect("la tarea del mock terminó sin pánico");
}

/// `send_craft_request` + `send_inventory_request`: el mock recibe
/// `TOSERVER_CRAFT_REQUEST` (`0x8009`) y `TOSERVER_INVENTORY_REQUEST`
/// (`0x800A`) —cabeceras BE de extensión verificadas— con payload bincode
/// VACÍO (structs unitarios por diseño).
#[tokio::test]
async fn craft_and_inventory_requests_reach_mock_server() {
    let (listener, addr) = bind_mock().await;
    let (tx, rx) = oneshot::channel::<(u16, Vec<u8>)>();

    let server = tokio::spawn(async move {
        let (mut stream, _peer) = listener.accept().await.expect("accept del mock");
        mock_handshake(&mut stream, 7, 0, DEFAULT_PLAYER_NAME).await;

        // Frame 1: solicitud de crafteo (0x8009).
        let frame = read_frame(&mut stream).await.expect("mock: leer craft");
        assert_eq!(
            &frame[..2],
            &[0x80, 0x09],
            "la cabecera BE de TOSERVER_CRAFT_REQUEST (0x8009) debe ser 0x80 0x09"
        );
        let (cmd1, payload1) = decode_frame(&frame).expect("mock: separar frame");
        assert_eq!(cmd1, TOSERVER_CRAFT_REQUEST);
        assert!(
            payload1.is_empty(),
            "el payload del craft request es vacío por diseño"
        );

        // Frame 2: solicitud de snapshot (0x800A).
        let frame = read_frame(&mut stream).await.expect("mock: leer request");
        assert_eq!(
            &frame[..2],
            &[0x80, 0x0A],
            "la cabecera BE de TOSERVER_INVENTORY_REQUEST (0x800A) debe ser 0x80 0x0A"
        );
        let (cmd2, payload2) = decode_frame(&frame).expect("mock: separar frame");
        assert_eq!(cmd2, TOSERVER_INVENTORY_REQUEST);
        assert!(payload2.is_empty());

        tx.send((cmd2, payload2)).expect("mock: notificar al test");
        // Al terminar la tarea el stream se suelta: el cliente ve EOF.
    });

    let config = ClientConfig::new(addr).with_read_timeout(Duration::from_secs(5));
    let mut client = Client::connect(config)
        .await
        .expect("handshake con el mock");

    client
        .send_craft_request()
        .await
        .expect("send_craft_request debe enviar el frame");
    client
        .send_inventory_request()
        .await
        .expect("send_inventory_request debe enviar el frame");

    let (cmd, payload) = tokio::time::timeout(Duration::from_secs(5), rx)
        .await
        .expect("las requests deben llegar sin timeout")
        .expect("el canal del mock debe estar abierto");
    assert_eq!(cmd, TOSERVER_INVENTORY_REQUEST);
    assert!(payload.is_empty());

    server.await.expect("la tarea del mock terminó sin pánico");
}
