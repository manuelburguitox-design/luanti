//! Tests de integración full-stack de la fase 4 (mods + edición + difusión).
//!
//! Levantan un `Server` real en `127.0.0.1:0` con un directorio de mods de
//! prueba (escrito por el test en un tmpdir) y conectan con **`lclient`**
//! (el cliente headless de la fase 4): handshake completo, recepción de los
//! bloques del spawn, edición de nodos y difusión de `TOCLIENT_ADDNODE`.
//!
//! Cubre:
//!
//! 1. **Full-stack del mod de ejemplo**: un mod de prueba programa un timer
//!    (~2 s) que coloca piedra; el cliente recibe el `ADDNODE` difundido por
//!    el hilo de mods y asiért el nodo en su mundo local.
//! 2. **Edición de cliente**: `send_edit` → el servidor aplica y difunde →
//!    el propio editor recibe el `ADDNODE` y lo asiért.
//! 3. **Edición denegada** (contenido desconocido): no hay difusión (el
//!    cliente drena hasta silencio) y el servidor sigue vivo (handshake y
//!    edición válidos posteriores funcionan).
//! 4. **Mod sin capacidad `node_edit`** que intente `SetNode`: denegado
//!    ( Runtime: la orden ni se encola; el cliente no ve `ADDNODE`) y el
//!    servidor sigue atendiendo ediciones válidas.
//! 5. **Hot reload**: se reescribe el script del mod en el tmpdir → el
//!    watcher lo reporta → `ModRegistry::reload` + `ModEvent::Reload` → el
//!    nuevo `on_reload` coloca otro marcador que el cliente recibe.
//!
//! Los `unwrap`/`expect` son aceptables aquí (tests): si fallan, el test
//! debe fallar ruidosamente, no colgarse ni pasar desapercibido. Todos los
//! esperas llevan timeouts generosos (el timer del mod es de ~2 s).

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use lclient::{Client, ClientConfig, Error as ClientError, ServerMessage};
use lcore::{NodeId, V3S};
use lnet::ToClientAddNode;
use lserver::{Server, ServerConfig};
use tokio::sync::Notify;
use tokio::task::JoinSet;
use tokio::time::timeout;

/// Timeout global de cada operación de red del test.
const IO_TIMEOUT: Duration = Duration::from_secs(30);

/// Marcador del mod de prueba: piedra en (8, 60, 8), siempre aire en el
/// modelo de terreno de `lworldgen` (alturas 24..=56, agua hasta 30), igual
/// que el mod de ejemplo `mods/example/`.
const MARKER: V3S = V3S::new(8, 60, 8);

/// Marcador del hot reload: tierra en (9, 61, 9) (también siempre aire).
const RELOAD_MARKER: V3S = V3S::new(9, 61, 9);

/// Posición de la edición de cliente de prueba (también siempre aire).
const EDIT_POS: V3S = V3S::new(12, 60, 12);

/// Servidor de prueba en marcha: dirección real, join set de su tarea y
/// manija de shutdown.
struct TestServer {
    addr: SocketAddr,
    task: JoinSet<()>,
    shutdown: Arc<Notify>,
}

impl TestServer {
    /// Levanta el servidor en puerto efímero con `mods_dir` dado y espera a
    /// que acepte.
    async fn spawn(mods_dir: PathBuf) -> Self {
        let mut server = Server::new(ServerConfig::with_port(0).with_mods_dir(mods_dir));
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
    /// salida limpia. El hilo de mods se detiene con `run` (evento
    /// `Shutdown` + join vía `spawn_blocking`).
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

/// Escribe un mod de prueba en `dir/<name>/` (mod.toml + init.luau).
fn write_test_mod(dir: &Path, name: &str, capabilities: &str, script: &str) {
    let mod_dir = dir.join(name);
    std::fs::create_dir_all(&mod_dir).expect("crear directorio del mod");
    std::fs::write(
        mod_dir.join("mod.toml"),
        format!("name = \"{name}\"\ncapabilities = [{capabilities}]\nscripts = [\"init.luau\"]"),
    )
    .expect("escribir mod.toml");
    std::fs::write(mod_dir.join("init.luau"), script).expect("escribir init.luau");
}

/// Conecta un `lclient` con timeout de lectura generoso.
async fn connect_client(addr: SocketAddr, read_timeout: Duration) -> Client {
    let config = ClientConfig::new(addr).with_read_timeout(read_timeout);
    timeout(IO_TIMEOUT, Client::connect(config))
        .await
        .expect("timeout conectando (handshake)")
        .expect("handshake del cliente")
}

/// Lee mensajes hasta encontrar un `ADDNODE` en `pos` con el contenido
/// `content`; aplica todos los mensajes al mundo local (los bloques del
/// spawn se procesan por el camino). Devuelve el mensaje recibido.
///
/// Los otros mensajes (bloques, etc.) se aplican y se ignoran; un
/// `Denied` es fallo del test (el servidor no debe expulsar al cliente).
async fn wait_add_node(client: &mut Client, pos: V3S, content: NodeId) -> ToClientAddNode {
    loop {
        let msg = timeout(IO_TIMEOUT, client.read_message())
            .await
            .expect("timeout esperando un mensaje")
            .expect("lectura (el servidor debe mantener la conexión)");
        client
            .apply_message(&msg)
            .expect("aplicar mensaje al mundo local");
        match msg {
            ServerMessage::AddNode(add) => {
                assert_eq!(add.pos, pos, "ADDNODE en la posición esperada");
                assert_eq!(
                    NodeId(add.param0),
                    content,
                    "ADDNODE con el contenido esperado"
                );
                return add;
            }
            ServerMessage::Denied(denied) => {
                panic!("el servidor negó el acceso durante la sesión: {denied:?}");
            }
            _ => {}
        }
    }
}

/// Como [`wait_add_node`], pero tolera OTROS `AddNode` intercalados: los
/// espera ignorándolos hasta encontrar el de `pos`. Necesario en el test
/// A2b porque hay dos difusiónes legítimas además de la esperada: el
/// `AddNode` de la propia edición del jugador (el editor también lo
/// recibe, ver el test 2) y los `AddNode` de los `SetNode` que encoló
/// `on_generate` durante el streaming (redundantes con el `BLOCKDATA` del
/// bloque decorado —el cambio ya viaja en los datos del bloque— pero
/// inofensivos: el cliente aplica el bloque completo al recibirlo).
async fn wait_add_node_tolerant(client: &mut Client, pos: V3S, content: NodeId) -> ToClientAddNode {
    loop {
        let msg = timeout(IO_TIMEOUT, client.read_message())
            .await
            .expect("timeout esperando un mensaje")
            .expect("lectura (el servidor debe mantener la conexión)");
        client
            .apply_message(&msg)
            .expect("aplicar mensaje al mundo local");
        match msg {
            ServerMessage::AddNode(add) if add.pos == pos => {
                assert_eq!(
                    NodeId(add.param0),
                    content,
                    "ADDNODE con el contenido esperado"
                );
                return add;
            }
            ServerMessage::Denied(denied) => {
                panic!("el servidor negó el acceso durante la sesión: {denied:?}");
            }
            _ => {}
        }
    }
}

/// Asiért el nodo en el mundo local del cliente (bloque derivado + coords
/// locales, misma división que `lclient`).
fn assert_node_in_client_world(client: &Client, pos: V3S, content: NodeId) {
    let block_pos = V3S::new(
        pos.x.div_euclid(16),
        pos.y.div_euclid(16),
        pos.z.div_euclid(16),
    );
    let local = V3S::new(
        pos.x - block_pos.x * 16,
        pos.y - block_pos.y * 16,
        pos.z - block_pos.z * 16,
    );
    let block = client
        .world()
        .get_block(block_pos)
        .expect("el bloque del marcador debe existir en el mundo local");
    let guard = block.read().expect("lock de lectura del bloque");
    assert_eq!(
        guard.get_node(local).expect("coordenada local").content(),
        content,
        "nodo {pos} del mundo local"
    );
}

/// Drena mensajes hasta que el cliente deje de recibir nada en `quiet`
/// (timeout por lectura de `lclient`, que cierra la conexión al expirar).
/// Devuelve si vio algún `ADDNODE` (no debería en los casos de denegación).
async fn drain_until_quiet(client: &mut Client, quiet: Duration) -> bool {
    let mut saw_add_node = false;
    loop {
        match client.read_message_with(quiet).await {
            // Silencio: nada más que recibir (el cliente queda cerrado).
            Err(ClientError::Timeout(_)) => break,
            Err(err) => panic!("lectura inesperada: {err}"),
            Ok(msg) => {
                client.apply_message(&msg).expect("aplicar mensaje");
                if matches!(msg, ServerMessage::AddNode(_)) {
                    saw_add_node = true;
                }
            }
        }
    }
    saw_add_node
}

/// 1. FULL-STACK: el timer del mod (~2 s) coloca piedra en el marcador; el
/// cliente recibe el `ADDNODE` difundido por el hilo de mods y asiért el
/// nodo en su mundo local. También asiért que recibió los bloques del
/// spawn antes (el streaming inicial no cambió de camino).
#[tokio::test]
async fn mod_timer_broadcasts_addnode_full_stack() {
    let dir = std::env::temp_dir().join(format!("lserver-mods-fs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    write_test_mod(
        &dir,
        "demo",
        "\"node_edit\", \"timers\", \"server_log\"",
        &format!(
            r#"
return {{
    on_init = function()
        host.command("log", "demo listo")
        host.command("schedule_timer", {mx}, {my}, {mz}, 2.0)
    end,
    on_timer = function(x, y, z)
        host.command("set_node", x, y, z, "stone")
    end,
}}
"#,
            mx = MARKER.x,
            my = MARKER.y,
            mz = MARKER.z,
        ),
    );

    let server = TestServer::spawn(dir.clone()).await;
    let mut client = connect_client(server.addr, Duration::from_secs(20)).await;

    // El timer del mod dispara ~2 s después del arranque: el ADDNODE llega
    // detrás de los bloques del spawn (la bomba de salida arranca tras el
    // streaming, así que el orden es bloques → ediciones).
    let add = wait_add_node(&mut client, MARKER, lworldgen::ID_STONE).await;
    // El frame difundido lleva la posición absoluta, el bloque derivado y el
    // contenido resuelto contra el registro del servidor.
    assert_eq!(add.pos, MARKER);
    assert_eq!(
        add.block,
        V3S::new(
            MARKER.x.div_euclid(16),
            MARKER.y.div_euclid(16),
            MARKER.z.div_euclid(16)
        ),
        "el bloque del ADDNODE es el derivado de la posición"
    );
    assert_eq!(NodeId(add.param0), lworldgen::ID_STONE);

    // El nodo queda en el mundo local del cliente.
    assert_node_in_client_world(&client, MARKER, lworldgen::ID_STONE);

    client.close();
    server.stop().await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// 2. EDICIÓN DE CLIENTE: `send_edit` → el servidor aplica al Map y difunde
/// `TOCLIENT_ADDNODE` → el propio editor lo recibe y asiért el nodo.
#[tokio::test]
async fn client_edit_applies_and_broadcasts() {
    // Sin mods: directorio inexistente (el servidor loguea y sigue sin mods;
    // el arranque no falla por esto).
    let dir = std::env::temp_dir().join(format!("lserver-edit-{}", std::process::id()));
    let server = TestServer::spawn(dir.clone()).await;
    let mut client = connect_client(server.addr, Duration::from_secs(20)).await;

    // El cliente edita INMEDIATAMENTE (antes de drenar los bloques): el
    // servidor procesa el frame después del streaming y difunde; por TCP el
    // cliente recibe los bloques primero y el ADDNODE después.
    client
        .send_edit(EDIT_POS, "stone")
        .await
        .expect("enviar edición");

    let _add = wait_add_node(&mut client, EDIT_POS, lworldgen::ID_STONE).await;
    assert_node_in_client_world(&client, EDIT_POS, lworldgen::ID_STONE);

    client.close();
    server.stop().await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// 3. EDICIÓN DENEGADA (contenido desconocido): no hay difusión (el cliente
/// drena los bloques y luego silencio) y el servidor sigue vivo: un
/// handshake posterior + una edición válida funcionan.
#[tokio::test]
async fn denied_edit_is_silent_and_server_survives() {
    let dir = std::env::temp_dir().join(format!("lserver-denied-{}", std::process::id()));
    let server = TestServer::spawn(dir.clone()).await;
    let mut client = connect_client(server.addr, Duration::from_secs(20)).await;

    // Edición con contenido que NO está registrado en el servidor.
    client
        .send_edit(EDIT_POS, "contenido_fantasma")
        .await
        .expect("enviar edición denegada");

    // Drena hasta silencio: los bloques del spawn sí llegan, pero ningún
    // ADDNODE (la denegación es silenciosa por protocolo, decisión de lnet).
    let saw_add_node = drain_until_quiet(&mut client, Duration::from_secs(3)).await;
    assert!(!saw_add_node, "la edición denegada no debe difundir nada");
    client.close();

    // El servidor sigue vivo: handshake completo de un cliente nuevo…
    let mut client2 = connect_client(server.addr, Duration::from_secs(20)).await;
    // …y una edición VÁLIDA funciona de punta a punta.
    client2
        .send_edit(EDIT_POS, "dirt")
        .await
        .expect("enviar edición válida");
    let _add = wait_add_node(&mut client2, EDIT_POS, lworldgen::ID_DIRT).await;
    assert_node_in_client_world(&client2, EDIT_POS, lworldgen::ID_DIRT);

    client2.close();
    server.stop().await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// 4. MOD SIN CAPACIDAD `node_edit`: su `set_node` ni se encola (el runtime
/// de lmods lo deniega y loguea; segunda barrera en el host si aún así
/// llegara). El cliente no ve ADDNODE del mod y el servidor sigue
/// atendiendo ediciones válidas.
#[tokio::test]
async fn mod_without_node_edit_is_denied() {
    let dir = std::env::temp_dir().join(format!("lserver-noedit-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    // Capacidades SIN node_edit: el set_node del on_init se deniega.
    write_test_mod(
        &dir,
        "sin_permiso",
        "\"server_log\"",
        &format!(
            r#"
return {{
    on_init = function()
        host.command("log", "sin_permiso: intento sin capacidad")
        host.command("set_node", {mx}, {my}, {mz}, "stone")
    end,
}}
"#,
            mx = MARKER.x,
            my = MARKER.y,
            mz = MARKER.z,
        ),
    );

    let server = TestServer::spawn(dir.clone()).await;
    let mut client = connect_client(server.addr, Duration::from_secs(20)).await;

    // Ningún ADDNODE del mod (denegado) y el servidor no muere: drena
    // hasta silencio.
    let saw_add_node = drain_until_quiet(&mut client, Duration::from_secs(3)).await;
    assert!(
        !saw_add_node,
        "un mod sin node_edit no debe difundir ADDNODE"
    );
    client.close();

    // El servidor sigue vivo y las ediciones de cliente funcionan.
    let mut client2 = connect_client(server.addr, Duration::from_secs(20)).await;
    client2
        .send_edit(EDIT_POS, "stone")
        .await
        .expect("enviar edición");
    let _add = wait_add_node(&mut client2, EDIT_POS, lworldgen::ID_STONE).await;

    client2.close();
    server.stop().await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// 5. HOT RELOAD: se reescribe el script del mod (v2 añade `on_reload` que
/// coloca tierra en `RELOAD_MARKER`); el watcher lo reporta, el hilo de
/// mods hace `ModRegistry::reload` + despacha `ModEvent::Reload` a la
/// instancia nueva y el cliente recibe el ADDNODE del nuevo marcador.
///
/// Nota de estabilidad: el watcher del servidor es notify 9 (inotify en
/// Termux, testeado en lmods con eventos reales) con fallback automático a
/// polling; el test solo espera un resultado con timeout generoso.
#[tokio::test]
async fn hot_reload_changes_behavior() {
    let dir = std::env::temp_dir().join(format!("lserver-reload-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let script_v1 = format!(
        r#"
return {{
    on_init = function()
        host.command("schedule_timer", {mx}, {my}, {mz}, 1.0)
    end,
    on_timer = function(x, y, z)
        host.command("set_node", x, y, z, "stone")
    end,
    on_reload = function()
        host.command("log", "v1: reload sin marcador nuevo")
    end,
}}
"#,
        mx = MARKER.x,
        my = MARKER.y,
        mz = MARKER.z,
    );
    write_test_mod(
        &dir,
        "hot",
        "\"node_edit\", \"timers\", \"server_log\"",
        &script_v1,
    );

    let server = TestServer::spawn(dir.clone()).await;
    let mut client = connect_client(server.addr, Duration::from_secs(20)).await;

    // La v1 está viva: su timer coloca piedra en MARKER.
    let _add = wait_add_node(&mut client, MARKER, lworldgen::ID_STONE).await;

    // Reescribir el script: la v2 coloca TIERRA en RELOAD_MARKER desde
    // on_reload (el watcher del servidor lo detecta → reload → Reload).
    let script_v2 = format!(
        r#"
return {{
    on_init = function()
        host.command("log", "v2 cargada")
    end,
    on_reload = function()
        host.command("set_node", {rx}, {ry}, {rz}, "dirt")
    end,
}}
"#,
        rx = RELOAD_MARKER.x,
        ry = RELOAD_MARKER.y,
        rz = RELOAD_MARKER.z,
    );
    // Pequeña pausa para que la escritura no choque con un evento a medias.
    tokio::time::sleep(Duration::from_millis(300)).await;
    std::fs::write(dir.join("hot/init.luau"), script_v2).expect("reescribir script");

    // El reload puede tardar (debounce del watcher ~200 ms + reload + tick);
    // se espera con timeout generoso y un mensaje claro si es flaky.
    let add = timeout(
        IO_TIMEOUT,
        wait_add_node(&mut client, RELOAD_MARKER, lworldgen::ID_DIRT),
    )
    .await
    .expect("timeout esperando el ADDNODE del hot reload (¿watcher inotify?)");
    assert_eq!(add.pos, RELOAD_MARKER);
    assert_node_in_client_world(&client, RELOAD_MARKER, lworldgen::ID_DIRT);

    client.close();
    server.stop().await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// 6. API DE CONTENIDO (ola A1): un mod declara contenido en `mod.toml`; el
/// servidor lo registra al arrancar y lo sincroniza al cliente con
/// `TOCLIENT_CONTENTS_SYNC`. El cliente expone el registro en `contents()`,
/// con color, dureza, drawtype y drops. Sin contenido de mods NO se envía el
/// frame (el registro de worldgen ya coincide en ambos extremos).
#[tokio::test]
async fn mod_content_is_synced_to_the_client() {
    let dir = std::env::temp_dir().join("lserver-mods-content-sync-test");
    let _ = std::fs::remove_dir_all(&dir);
    let mod_dir = dir.join("gems");
    std::fs::create_dir_all(&mod_dir).expect("crear directorio del mod");
    std::fs::write(
        mod_dir.join("mod.toml"),
        r##"name = "gems"
scripts = []

[contents.ruby]
description = "Bloque de gema roja"
color = "#e0344e"
hardness = 2.5
light_source = 3
drawtype = "Glasslike"

[contents.crystal]
color = "#aaddff"
drops = "ruby"
"##,
    )
    .expect("escribir mod.toml con contenido");

    let server = TestServer::spawn(dir.clone()).await;
    let mut client = connect_client(server.addr, Duration::from_secs(20)).await;

    // El sync viaja justo DESPUÉS del handshake (connect solo espera
    // LOGIN_OK/INIT2); se lee como cualquier otro mensaje y se aplica al
    // registro local del cliente.
    let mut saw_sync = false;
    for _ in 0..32 {
        let msg = timeout(IO_TIMEOUT, client.read_message())
            .await
            .expect("timeout esperando el sync de contenidos")
            .expect("lectura del sync");
        client.apply_message(&msg).expect("aplicar mensaje");
        if matches!(msg, ServerMessage::ContentsSync(_)) {
            saw_sync = true;
            break;
        }
    }
    assert!(
        saw_sync,
        "el servidor debe sincronizar el contenido del mod"
    );

    let contents = client.contents();
    let (ruby_id, ruby) = contents
        .find_by_name("ruby")
        .expect("el contenido del mod debe estar sincronizado");
    assert_eq!(ruby.name, "ruby");
    assert_eq!(ruby.description, "Bloque de gema roja");
    assert_eq!(ruby.color, [0xe0, 0x34, 0x4e]);
    assert!((ruby.hardness - 2.5).abs() < 1e-6);
    assert_eq!(ruby.light_source, 3);
    assert_eq!(ruby.drawtype, lmap::DrawType::Glasslike);

    let (crystal_id, crystal) = contents
        .find_by_name("crystal")
        .expect("el segundo contenido del mod debe estar sincronizado");
    assert_eq!(crystal.drops, Some(ruby_id), "drop por nombre resuelto");
    assert_ne!(crystal_id, ruby_id);
    assert_eq!(crystal.drawtype, lmap::DrawType::Solid);

    // El contenido de worldgen también viaja en el snapshot.
    assert!(
        contents.find_by_name("stone").is_some(),
        "el snapshot incluye el registro completo"
    );

    client.close();
    server.stop().await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// Escribe un mod con hooks de generación/cambio de nodo y contenido propio.
fn write_hooks_mod(dir: &Path) {
    let mod_dir = dir.join("hooks");
    std::fs::create_dir_all(&mod_dir).expect("crear directorio del mod de hooks");
    std::fs::write(
        mod_dir.join("mod.toml"),
        r##"name = "hooks"
capabilities = ["node_edit", "generation", "node_events", "server_log"]
scripts = ["init.luau"]

[contents.marker]
description = "Marcador del mod de hooks"
color = "#ff00ff"
"##,
    )
    .expect("escribir mod.toml de hooks");
    std::fs::write(
        mod_dir.join("init.luau"),
        r#"
return {
    on_generate = function(bx, by, bz)
        host.command("log", "GEN " .. tostring(bx) .. "," .. tostring(by) .. "," .. tostring(bz))
        if bx == 0 and by == 0 and bz == 0 then
            host.command("set_node", 8, 8, 8, "air")
        end
    end,
    on_node_change = function(x, y, z, old, new, player)
        if x == 4 and z == 4 then
            host.command("set_node", 5, 60, 5, "marker")
            host.command("log", "cambio de " .. player)
        end
    end,
}
"#,
    )
    .expect("escribir init.luau de hooks");
}

/// Lee mensajes hasta que el bloque `pos` esté en el mundo local (streaming).
async fn wait_block(client: &mut Client, pos: V3S) {
    for _ in 0..64 {
        if client.world().get_block(pos).is_ok() {
            return;
        }
        let msg = timeout(IO_TIMEOUT, client.read_message())
            .await
            .expect("timeout esperando bloques del spawn")
            .expect("lectura de bloque");
        client.apply_message(&msg).expect("aplicar mensaje");
    }
    panic!("el cliente nunca recibió el bloque {pos}");
}

/// 7. OL[A] A2b: `on_generate` decora un bloque ANTES del streaming y
/// `on_node_change` reacciona a una edición del jugador con otro `SetNode`.
#[tokio::test]
async fn generation_hooks_and_node_change_events_reach_the_client() {
    let dir = std::env::temp_dir().join("lserver-hooks-a2b-test");
    let _ = std::fs::remove_dir_all(&dir);
    write_hooks_mod(&dir);

    let server = TestServer::spawn(dir.clone()).await;
    let mut client = connect_client(server.addr, Duration::from_secs(20)).await;

    // El hook de generación cavó (8,8,8) en el bloque (0,0,0) antes de que
    // se serializeara: el cliente lo ve como aire en el BLOCKDATA.
    wait_block(&mut client, V3S::ZERO).await;
    {
        let block = client.world().get_block(V3S::ZERO).expect("bloque (0,0,0)");
        let guard = block.read().expect("lock de bloque");
        assert_eq!(
            guard
                .get_node(V3S::new(8, 8, 8))
                .expect("nodo del hook")
                .content(),
            lworldgen::ID_AIR,
            "on_generate debe aplicarse antes del streaming"
        );
    }

    // Edición del jugador: dispara `on_node_change`, que coloca el marcador
    // del mod en (5,60,5); el cliente recibe el ADDNODE difundido. Entre
    // medias pueden llegar ADDNODEs legítimos (el de la propia edición y
    // los de la decoración de `on_generate`): se esperan tolerándolos.
    client
        .send_edit(V3S::new(4, 60, 4), "stone")
        .await
        .expect("enviar edición");
    let marker_id = client
        .contents()
        .find_by_name("marker")
        .expect("contenido del mod sincronizado")
        .0;
    wait_add_node_tolerant(&mut client, V3S::new(5, 60, 5), marker_id).await;
    assert_node_in_client_world(&client, V3S::new(5, 60, 5), marker_id);

    client.close();
    server.stop().await;
    let _ = std::fs::remove_dir_all(&dir);
}
