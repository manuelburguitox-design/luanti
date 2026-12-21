//! # lserver — servidor dedicado del motor Luanti en Rust
//!
//! Este crate implementa el servidor dedicado: un listener TCP sobre tokio
//! que posee el mundo (`lmap::Map` + `lmap::ContentDefinitions` + el
//! generador de terreno `lworldgen` + los node timers `lmap::NodeTimers` +
//! el almacenamiento lateral de luz solar `llight`) y atiende conexiones de
//! clientes.
//!
//! ## Protocolo de conexión (fases 3-5)
//!
//! Sobre TCP viajan los *frames* de `lnet`: `u16` big-endian (id de comando)
//! seguido del payload `bincode` (ver [`lnet::encode_frame`]). Para delimitar
//! frames en el stream, cada frame va precedido de su longitud en `u16`
//! big-endian, igual que el prefijo de tamaño del protocolo TCP de Luanti
//! (ver `doc/protocol.txt` y `src/network/connection.h` upstream). Ver el
//! módulo [`framing`].
//!
//! Handshake con compuerta de versión y auth `NONE` (subset documentado en
//! [`ServerConfig`]; SRP y legacy password se difieren según `NOTES.md`
//! fase 3):
//!
//! 1. `TOSERVER_INIT` con versión de serialización más nueva que la del
//!    servidor, o sin intersección de rangos de protocolo de red →
//!    `TOCLIENT_ACCESS_DENIED` con código `SERVER_ACCESSDENIED_WRONG_VERSION`
//!    y cierre de la conexión.
//! 2. Si no → `TOCLIENT_HELLO` (sucesor del obsoleto `TOCLIENT_INIT`; ver
//!    [`lnet::commands`]) con
//!    `proto_version = min(client.max, server.max)` y `auth_methods =
//!    AUTH_MECHANISM_NONE` solamente, seguido de `TOCLIENT_AUTH_ACCEPT`
//!    (aceptación de auth inmediata: `position = V3F::ZERO`, `map_seed =
//!    config.seed`, `recommended_send_interval` documentada, `sudo_auth_methods
//!    = AUTH_MECHANISM_NONE`).
//! 3. El servidor **espera** el `TOSERVER_INIT2` del cliente (ACK según
//!    upstream: "Sent as an ACK for TOCLIENT_AUTH_ACCEPT. After this, the
//!    server can send data"). Tras el `INIT2`, gate
//!    [`ServerConfig::auth_enabled`] (fase 6): espera el `TOSERVER_LOGIN`
//!    (timeout [`server::DEFAULT_LOGIN_TIMEOUT`]), verifica las credenciales
//!    contra [`lauth::AuthManager`] (usuario desconocido → auto-registro) y
//!    responde `TOCLIENT_LOGIN_OK` o `TOCLIENT_ACCESS_DENIED` + cierre; las
//!    acciones previas al login se descartan con log. **La contraseña viaja
//!    EN CLARO por TCP** (el crate `lsecure` implementa SRP-6a+TLS pero su
//!    cableado al servidor dedicado no está en `master`); en reposo `lauth`
//!    hashea con `sha256(salt||password)`. Con el gate apagado (default) no
//!    hay login: el flujo sigue a las fases 1-5.
//! 4. **Solo tras el login (o el `INIT2` sin auth)** streamea el área de
//!    spawn con `TOCLIENT_BLOCKDATA` en orden canónico determinista
//!    (generación paralela con rayon —[`lworldgen::TerrainGenerator::generate_blocks_parallel`]—,
//!    luz solar lateral con [`llight`] y bloques reutilizados entre
//!    conexiones) cuando `ServerConfig::gen_radius > 0` (ver [`streaming`]).
//!    Gate [`ServerConfig::daynight_enabled`] (fase 6): al terminar el
//!    streaming se difunde la hora del mundo (`TOCLIENT_TIME_OF_DAY`) y el
//!    loop de tick la difunde cada [`server::TIME_OF_DAY_BROADCAST_INTERVAL`].
//! 5. Tras el handshake, `TOSERVER_EDIT_NODE` (extensión `0x8001`, fase 4):
//!    el servidor resuelve el nombre del contenido contra su registro,
//!    aplica el nodo al `Map` (creando el bloque si falta) y difunde
//!    `TOCLIENT_ADDNODE` a TODOS los clientes suscritos (el editor
//!    incluido). Las denegaciones (contenido desconocido) son silenciosas
//!    para el cliente y se loguean (decisión documentada en `lnet`). Fase 6:
//!    si el contenido es `"air"` (el nodo se elimina), se limpian los
//!    metadatos de la posición (comportamiento verificado de upstream
//!    `src/map.cpp`; ver [`server::apply_node`]).
//! 6. Fase 5 (gate [`ServerConfig::chat_enabled`]):
//!    `TOSERVER_CHAT_MESSAGE` (extensión `0x8002`) se valida (contenido
//!    ≤ 512 bytes UTF-8, `sender` corregido a la identidad de la conexión —
//!    nombre autenticado del login con `auth.enabled`, `player_name` del
//!    INIT sin él—) y se difunde `TOCLIENT_CHAT_MESSAGE` (`0x8003`) a todos
//!    los clientes; con el flag apagado se loguea e ignora.
//! 7. Ola 3 + gameplay (cable de inventario/crafteo): tras el login (o el
//!    `INIT2` sin auth) y el streaming, cada conexión recibe su snapshot
//!    inicial de inventario (`TOCLIENT_INVENTORY`, `0x8007`) y puede
//!    operar SIEMPRE su propio inventario —la identidad autenticada de la
//!    conexión; los mensajes no llevan jugador—: `TOSERVER_INVENTORY_MOVE`
//!    (`0x8008`) mueve stacks (cada movimiento aplicado se responde con el
//!    snapshot actualizado; las denegaciones son silenciosas + log),
//!    `TOSERVER_CRAFT_REQUEST` (`0x8009`) craftea desde su grid (respuesta
//!    siempre: el snapshot) y `TOSERVER_INVENTORY_REQUEST` (`0x800A`) pide
//!    el snapshot bajo demanda. Los cambios de mods empujan el snapshot del
//!    jugador afectado por su canal directo (`server::push_inventory_update`).
//!    Cualquier otro frame posterior cierra la conexión.
//!
//! Ante un frame malformado, un payload inválido, un id de comando
//! desconocido o un error de decoding, la conexión se cierra limpiamente: el
//! error se loguea con `tracing` y la tarea muere sola. El servidor
//! **nunca** hace pánico por datos de un cliente.
//!
//! ## Mods y difusión (fase 4)
//!
//! * **Hilo dedicado de mods**: [`Server::run`] lanza un `std::thread` que
//!   posee el [`lmods::ModRegistry`] (`ModInstance` no es `Send`: el `Rc` de
//!   `luau::Lua` ata las VMs a su hilo). Carga los mods de
//!   [`ServerConfig::mods_dir`], despacha `Init`/`Timer`/`Reload`/
//!   `Shutdown` y ejecuta los comandos que encolan los scripts
//!   (`SetNode` → `Map` + difusión; `ScheduleTimer` → node timers;
//!   `Chat` → difusión `TOCLIENT_CHAT_MESSAGE` con el gate de fase 5 o
//!   `tracing`; `Log` → `tracing`). Un directorio de mods ausente o un mod
//!   roto se loguean: el arranque nunca falla por mods.
//! * **Difusión**: un canal `tokio::sync::broadcast` de frames ya codificados
//!   (`Inner::broadcast`). Cada conexión se suscribe ANTES del streaming del
//!   spawn y una tarea "bomba de salida" los escribe en su socket después
//!   del streaming (orden: bloques primero, ediciones después). Los bloques
//!   del streaming inicial NO cambian de camino.
//! * **Node timers → mods**: las posiciones expiradas del loop de tick se
//!   despachan como `ModEvent::Timer { pos }` al hilo de mods (`on_timer` de
//!   los scripts) y sus comandos se drenan y ejecutan ahí.
//! * **Hot reload**: `lmods::watcher::ModWatcher` (notify 9 con fallback a
//!   polling) sobre `mods_dir` → `ModRegistry::reload` + `ModEvent::Reload`
//!   a la instancia nueva (convención documentada en el módulo interno
//!   `mods`).
//!
//! ## Multihilo (fase 3)
//!
//! El trabajo pesado de CPU usa **todos los núcleos lógicos** del
//! dispositivo (petición del propietario, `NOTES.md` fase 3):
//!
//! * Generación del área de spawn: rayon
//!   ([`lworldgen::TerrainGenerator::generate_blocks_parallel`], pool global
//!   de hilos; ver [`streaming`]).
//! * Luz solar por bloque del área: rayon entre bloques + las 256 columnas
//!   internas de cada bloque ([`llight`]; ver [`lighting`]). El formato de
//!   cable NO cambia: la iluminación aún no se manda al cliente.
//! * Tareas async (aceptación de conexiones, handshake, streaming, loop de
//!   tick de node timers a 10 Hz): el runtime multi-hilo de tokio las reparte
//!   entre sus workers (ver [`Server::run`] y [`timers`]).
//!
//! ## Node timers (fase 3)
//!
//! El servidor posee un [`lmap::NodeTimers`] y un loop de tick
//! ([`timers::world_tick_loop`]) que avanza su reloj con `tokio::time::interval`
//! (10 Hz) y loguea las posiciones expiradas (aún no hay acción de
//! gameplay). API pública testeable con reloj inyectable:
//! [`Server::schedule_node_timer`] y [`Server::tick_node_timers`]. El loop
//! se detiene con el shutdown de [`Server::run`].
//!
//! ## Features opt-in de la fase 5 (gates de [`ServerConfig`])
//!
//! La política del propietario (toda funcionalidad nueva viene APAGADA por
//! defecto) se aplica con tres flags en [`ServerConfig`], proyectados desde
//! [`lsettings::Settings`] con [`ServerConfig::from_settings`] (el binario
//! los carga de `luanti.toml` con [`lsettings::Settings::load_or_default`]):
//!
//! * **[`ServerConfig::lighting_enabled`]**: iluminación completa en
//!   `param1` ([`llight::propagate_light`]) de los bloques del spawn
//!   recién generados (ver [`streaming`]) y de cada edición de nodo aplicada
//!   (clientes y mods, ver [`server`]) ANTES de serializar/difundir: la luz
//!   viaja al cliente en el bulk de `TOCLIENT_BLOCKDATA`. Subset documentado:
//!   los `TOCLIENT_ADDNODE` difundidos por edición conservan su cable de la
//!   fase 4 (`param1 = 0` en el frame); la luz de nodos sueltos por cable es
//!   fase 6 (vive en el `Map` del servidor).
//! * **[`ServerConfig::chat_enabled`]**: `TOSERVER_CHAT_MESSAGE` (0x8002)
//!   tras el handshake: contenido ≤ 512 bytes UTF-8, `sender` corregido al
//!   jugador autenticado de la conexión y difusión
//!   `TOCLIENT_CHAT_MESSAGE` (0x8003) a todos los clientes (el emisor
//!   incluido) + chat de mods con `sender` = nombre del mod. Con el flag
//!   apagado los mensajes se loguean e ignoran.
//! * **[`ServerConfig::save_enabled`] + [`ServerConfig::world_dir`]**:
//!   [`Server::run`] carga el mundo de `world_dir` al arrancar (si existe) y
//!   lo guarda al apagar, ANTES del shutdown de mods (mecanismo:
//!   `lpersist`, módulo interno [`persistence`]). Con el flag apagado, cero
//!   escrituras en disco.
//!
//! ## Fase 6 (ola 2): login, día/noche, metadatos y runtime de mods
//!
//! Cuatro añadidos, todos gateados por [`ServerConfig`] (misma política
//! opt-in: apagados/neutrales por defecto):
//!
//! * **[`ServerConfig::auth_enabled`]** — login de jugadores: tras el
//!   `TOSERVER_INIT2` el servidor espera `TOSERVER_LOGIN` (timeout
//!   [`server::DEFAULT_LOGIN_TIMEOUT`]) y verifica las credenciales contra
//!   [`lauth::AuthManager`] (`Inner::auth`): usuario desconocido →
//!   auto-registro en el primer login (simplificación documentada; el
//!   registro explícito de upstream es fase 7), usuario conocido →
//!   `authenticate`. Éxito → `TOCLIENT_LOGIN_OK` (la sesión se invalida al
//!   desconectar la conexión); fallo → `TOCLIENT_ACCESS_DENIED`
//!   (`SERVER_ACCESSDENIED_WRONG_PASSWORD`, razón genérica) + cierre. Las
//!   ediciones/chats antes del login exitoso se descartan con log y el
//!   `sender` del chat pasa a ser el nombre AUTENTICADO. **Seguridad honesta:
//!   la contraseña viaja EN CLARO por TCP hasta la fase 7 (SRP-6a/TLS)**; en
//!   reposo `lauth` hashea con `sha256(salt||password)`.
//! * **[`ServerConfig::daynight_enabled`] +
//!   [`ServerConfig::daynight_time_speed`]** — ciclo día/noche: el loop de
//!   tick ([`timers`]) avanza un [`llight::DayNightCycle`] con
//!   `dtime * (time_speed / 72.0)` (mapeo documentado en `llight::daynight`;
//!   con `time_speed` 72, un día dura
//!   [`llight::DEFAULT_DAY_LENGTH_SECONDS`] = 1200 s reales) y la hora se
//!   difunde como `TOCLIENT_TIME_OF_DAY` (al terminar el streaming de cada
//!   conexión + cada [`server::TIME_OF_DAY_BROADCAST_INTERVAL`] = 30 s).
//!   Accessor público: [`Server::daynight_time`].
//! * **Metadatos al eliminar nodos** (sin gate): una edición cuyo contenido
//!   es `"air"` limpia los metadatos de la posición
//!   ([`lmap::Map::clear_metadata`] vía [`server::apply_node`]),
//!   comportamiento verificado en upstream `src/map.cpp`
//!   (`removeNodeAndUpdate` → `removeNodeMetadata`); la cita completa está
//!   en la doc de [`server::apply_node`]. Sin mensajes de cable nuevos de
//!   metadatos (decisión de `NOTES.md`: upstream tampoco los difunde en este
//!   subset).
//! * **[`ServerConfig::mod_runtime`]** — backend de scripts de los mods
//!   (`"luau"` default o `"wasm"`; valor desconocido → fallback `"luau"` con
//!   warn): lo usa el hilo de mods (módulo interno [`mods`]) para construir
//!   el `ModRegistry`. Con `"wasm"`, los mods de scripts de texto fallan SU
//!   carga (error claro de `lmods`, logueado y saltado por `load_all`): el
//!   servidor no se tumba.
//!
//! ## Sistemas de gameplay (inventarios + crafteo)
//!
//! Capa 1 del ecosistema de mods (visión en `NOTES.md`): Luanti/Minecraft
//! separan motor (sistemas genéricos) de game (contenido). Este servidor
//! aporta los SISTEMAS genéricos reutilizables; el contenido (recetas del
//! juego, ítems) lo aportarán mods/capas de contenido después:
//!
//! * [`inventory`]: modelo de inventario por jugador (lógica pura,
//!   testeable): [`ItemStack`], listas `main` (32 slots) / `craft` (grid
//!   3×3) / `craftresult` (1), apilado con límite de stack default 99
//!   (verificado en `src/itemdef.cpp` upstream) sobrescribible por ítem
//!   ([`ItemStackLimits`]), operación atómica de quite y movimiento entre
//!   listas. Los inventarios viven en `Inner` (lazy por nombre de jugador,
//!   en memoria durante la vida del servidor; persistencia a disco
//!   diferida).
//! * [`crafting`]: registro de recetas ([`CraftRegistry`]) con forma
//!   (shaped: traslación libre en el grid, SIN rotación/espejado —
//!   semántica verificada en `src/craftdef.cpp` upstream) y sin forma
//!   (shapeless: multiconjo, orden irrelevante); resolución con las
//!   prioridades upstream (shaped > shapeless; a igualdad, el registro más
//!   reciente gana). Registro inválido → error tipado ([`CraftError`]),
//!   nunca pánico.
//! * **Servicio + puente de mods**: [`Server::player_inventory`],
//!   [`Server::add_items`], [`Server::add_items_at`],
//!   [`Server::remove_items`], [`Server::craft`],
//!   [`Server::register_shaped_recipe`],
//!   [`Server::register_shapeless_recipe`], [`Server::item_stack_max`],
//!   [`Server::set_item_stack_max`] y [`Server::player_names`]. SIN gate de
//!   settings nuevo (APIs aditivas/servicio; el gate de acceso lo decidirá
//!   el llamador futuro — documentado). Los mods Luau los consumen vía
//!   `host.command("inventory_add"/"inventory_remove"/"craft", ...)` y
//!   `host.query("get_inventory", ...)` con las capacidades nuevas
//!   `inventory`/`craft` de `lmods` (snippet de uso en [`mods`]).
//! * **Cable cliente↔servidor (ola 3)**: el inventario es visible y
//!   operable por los clientes — snapshot `TOCLIENT_INVENTORY`
//!   (`0x8007`, entradas planas por slot ocupado) al conectar, bajo
//!   demanda (`TOSERVER_INVENTORY_REQUEST`, `0x800A`) y tras cada acción
//!   (`TOSERVER_INVENTORY_MOVE`, `0x8008`; `TOSERVER_CRAFT_REQUEST`,
//!   `0x8009`); el jugador objetivo es SIEMPRE la identidad autenticada de
//!   la conexión (nunca el inventario de otro) y los cambios de mods se
//!   empujan por el canal directo de cada conexión (detalles y
//!   decisiones en [`server`]).
//!
//! ## Ejemplo
//!
//! ```no_run
//! use lserver::{Server, ServerConfig};
//!
//! #[tokio::main]
//! async fn main() {
//!     let mut server = Server::new(ServerConfig::default());
//!     let addr = server.bind().await.expect("bind falló");
//!     println!("servidor en {addr}");
//!     server.run().await.expect("run falló");
//! }
//! ```

/// Configuración del servidor ([`ServerConfig`] y sus constantes).
pub mod config;
/// Sistema de crafteo (sistemas de gameplay): recetas shaped/shapeless,
/// [`CraftRegistry`] y [`CraftStatus`].
pub mod crafting;
/// Registro de entidades del servidor (ola A3): entidades nombradas con
/// cuerpo físico ([`lphys`]) que el tick de mundo simula y cuyo estado
/// despacha a los mods como eventos de IA. La vía normal de uso son los
/// comandos/consultas/eventos de mods (`lmods`) + el ajuste de consentimiento
/// `[mods].dangerous_capabilities`; el registro también es público para
/// diagnósticos y game layers que necesiten inspeccionar/poblar entidades
/// directamente.
pub mod entities;
/// Delimitación de frames de `lnet` sobre el stream TCP ([`framing`]).
pub mod framing;
/// Modelo de inventario por jugador (sistemas de gameplay): [`ItemStack`],
/// [`InventoryList`], [`PlayerInventory`] y [`ItemStackLimits`].
pub mod inventory;
/// Servidor dedicado ([`Server`], [`Server::run`] y el manejo de conexiones).
pub mod server;
/// Login seguro SRP-6a (Fase 11, capa 3): primitives criptograficos del
/// servidor para autenticar sin enviar la password en claro.
pub mod srp_login;

/// Streaming del área de spawn: lote paralelo (rayon) + `TOCLIENT_BLOCKDATA`
/// en orden canónico (módulo interno de las fases 2-3).
pub(crate) mod streaming;

/// Iluminación solar paralela del área de spawn (módulo interno de la
/// fase 3).
pub(crate) mod lighting;

/// Node timers del mundo y loop de tick de 10 Hz (módulo interno de la
/// fase 3; fase 4: despacha eventos `Timer` al hilo de mods).
pub(crate) mod timers;

/// Servicio de gameplay sobre el estado compartido (ola de gameplay): une
/// los inventarios por jugador, el registro de crafteo y los límites de
/// stack detrás de las funciones que consumen [`Server`] y el puente de
/// mods. Módulo interno: la API pública son los métodos de gameplay de
/// [`Server`] + [`crate::inventory`] / [`crate::crafting`].
pub(crate) mod gameplay;

/// Integración de mods del servidor (fase 4): hilo dedicado que posee el
/// `ModRegistry` de `lmods`, `ModHostAccess` del servidor (ejecución de
/// comandos y consultas, incluido el puente de gameplay
/// `inventory_add`/`inventory_remove`/`craft`/`get_inventory`) y watcher de
/// hot reload. Módulo interno: la API pública de mods del servidor es
/// `ServerConfig::mods_dir` + el ciclo de vida de `Server::run`.
pub(crate) mod mods;

/// Persistencia del mundo del servidor (fase 5, gate `world.save_enabled`):
/// carga al arrancar y guardado al apagar vía `lpersist`. Módulo interno: la
/// API pública es [`ServerConfig::save_enabled`] + [`ServerConfig::world_dir`].
pub(crate) mod persistence;

/// Re-export de la configuración del servidor (ver [`config`]).
pub use config::ServerConfig;
/// Re-export del servidor dedicado (ver [`server`]).
pub use server::Server;

/// Re-exports de los sistemas de gameplay (ver [`inventory`] y [`crafting`]):
/// los tipos principales para que quien solo dependa de `lserver` pueda
/// nombrarlos sin sub-rutas.
pub use crafting::{
    CraftError, CraftMatch, CraftRegistry, CraftStatus, RecipeId, RecipeKind, ShapedRecipe,
    ShapelessRecipe,
};
pub use inventory::{
    InventoryError, InventoryList, InventoryListId, ItemStack, ItemStackLimits, PlayerInventory,
    CRAFT_GRID_SLOTS, CRAFT_RESULT_SLOTS, DEFAULT_STACK_MAX, MAIN_SLOTS,
};

/// Re-export de la máscara de luz solar de [`llight`]: el accessor público
/// [`Server::sunlight`] la devuelve por valor y conviene que quien solo
/// dependa de `lserver` pueda nombrar el tipo sin añadir `llight`.
pub use llight::SunlightMask;
