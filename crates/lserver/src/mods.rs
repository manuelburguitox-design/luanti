//! Integración de mods del servidor (fase 4): hilo dedicado, host y difusión.
//!
//! # Por qué un hilo dedicado
//!
//! [`lmods::ModInstance`] NO es `Send` (`luau::Lua` usa `Rc` internos), así
//! que el [`lmods::ModRegistry`] y sus instancias deben vivir en un único
//! hilo. Este módulo lanza un `std::thread` dedicado (`"lserver-mods"`) que
//! **posee el registro**; el resto del servidor se comunica con él por
//! [`ModTask`] (canal `std::sync::mpsc`: los DATOS son `Send`, las
//! instancias no). La ejecución de comandos (`SetNode`, `ScheduleTimer`,…)
//! y las consultas síncronas (`GetNode`, `GetTime`) ocurren en ese hilo
//! contra el [`crate::Inner`] compartido (`Map` y `NodeTimers` detrás de
//! `Mutex`, `Send + Sync`) y el canal de difusión
//! ([`tokio::sync::broadcast`], `Send`).
//!
//! # Ciclo de vida
//!
//! 1. [`Server::run`](crate::Server::run) lanza el hilo ANTES del bucle de
//!    aceptación (decisión: los constructores `new`/`bind` NO lanzan hilos;
//!    `run` es el arranque del ciclo de vida).
//! 2. El hilo crea el [`ModRegistry`] con el runtime que elija
//!    [`ServerConfig::mod_runtime`] ([`build_runtime`]: `"luau"` o `"wasm"`;
//!    valor desconocido → fallback `"luau"` con warn) y [`ServerHost`], hace
//!    `load_all` (un directorio ausente o un mod roto se loguean y el
//!    servidor sigue SIN ese mod — el arranque nunca falla por mods),
//!    despacha [`lmods::ModEvent::Init`] a todos y drena los comandos
//!    encolados por `on_init`. Loguea los nombres cargados.
//! 3. Bucle: recibe [`ModTask`] (con cortes de 50 ms para poder revisar el
//!    watcher) y sondea al [`lmods::watcher::ModWatcher`] (hot reload).
//! 4. Shutdown: [`Server::run`] envía [`ModTask::Shutdown`] y espera el join
//!    (vía `spawn_blocking`); el hilo despacha [`lmods::ModEvent::Shutdown`]
//!    a los scripts y termina.
//!
//! # Comandos de los mods
//!
//! Tras cada evento despachado, el hilo drena
//! [`lmods::ModRegistry::drain_all_commands`] y ejecuta cada orden con
//! [`ModHostAccess::execute_command`] de [`ServerHost`] (segunda barrera de
//! capacidad + aplicación al mundo). [`ServerHost::query`] responde las
//! consultas síncronas (`GetNode` lee el `Map`; `GetTime` lee el reloj de
//! [`lmap::NodeTimers`]).
//!
//! # Hot reload (convención documentada)
//!
//! El watcher (notify 9 con fallback a polling, ver
//! [`lmods::watcher::ModWatcher`]) reporta nombres de mods cambiados; el hilo
//! llama a [`lmods::ModRegistry::reload`], que despacha `Shutdown` a la
//! instancia VIEJA y crea la nueva, y DESPUÉS el hilo despacha
//! [`lmods::ModEvent::Reload`] a la instancia NUEVA (convención: `Reload`
//! tras el swap, no `Init` — el script recién creado puede reaccionar al
//! cambio). Si el reload falla (script roto), la instancia anterior queda
//! intacta (garantía de `ModRegistry::reload`) y se loguea.
//!
//! # Difusión
//!
//! Los `SetNode` ejecutados se difunden con `TOCLIENT_ADDNODE` por el canal
//! [`Inner::broadcast`](crate::server::Inner) del servidor (las conexiones
//! lo escriben en sus sockets; ver `outbound_pump` en `crate::server`).
//!
//! Fase 5 (gate `chat.enabled`): los `ModCommand::Chat` también se difunden
//! por ese canal como `TOCLIENT_CHAT_MESSAGE` con `sender` = nombre del mod
//! (decisión documentada en [`crate::server::broadcast_chat`]); con el flag
//! apagado (default, política opt-in) solo se loguean (comportamiento de la
//! fase 4).
//!
//! # Puente de gameplay (inventarios + crafteo)
//!
//! Los sistemas genéricos de gameplay del servidor
//! ([`crate::inventory`], [`crate::crafting`], [`crate::gameplay`]) se
//! exponen a los mods con capacidades nuevas de `lmods`
//! (`inventory`/`craft` — adición mínima del puente, documentada en el
//! reporte de la fase):
//!
//! * `host.command("inventory_add", player, item, count, list[, slot])` —
//!   añade ítems (lista `"main"` o `"craft"`; `slot` opcional para llenar el
//!   grid de crafteo un ítem por celda). Lo que no cabe se loguea (leftover).
//! * `host.command("inventory_remove", player, item, count, list)` — quita
//!   ítems (atómico; si no hay suficiente, denegación logueada).
//! * `host.command("craft", player)` — resuelve el grid de crafteo del
//!   jugador contra el registro de recetas, consume el grid (−1 por celda no
//!   vacía) y coloca el resultado en `craftresult`.
//! * `host.query("get_inventory", player)` — listado de los stacks no
//!   vacíos del inventario (tabla Luau de `{item, count}` en orden
//!   main → craft → craftresult; jugador sin inventario → tabla vacía).
//!
//! Las recetas las registra la capa de contenido desde Rust
//! ([`crate::Server::register_shaped_recipe`] /
//! [`crate::Server::register_shapeless_recipe`]); el puente de mods solo
//! consume el registro (decisión mínima de la fase; el registro de recetas
//! desde Luau es una extensión futura).
//!
//! ```lua
//! -- mod.toml:  capabilities = ["inventory", "craft"]
//! return {
//!     on_init = function()
//!         -- 1) Dar 6 de madera a alice (lista main, apilado automático).
//!         host.command("inventory_add", "alice", "default:wood", 6, "main")
//!         -- 2) Llenar el grid: 1 madera en el slot 1 y otra en el slot 4
//!         --    (receta shaped vertical 1×2 registrada desde Rust → 4 tablas).
//!         host.command("inventory_add", "alice", "default:wood", 1, "craft", 1)
//!         host.command("inventory_add", "alice", "default:wood", 1, "craft", 4)
//!         -- 3) Solicitar el crafteo: consume el grid, resultado en craftresult.
//!         host.command("craft", "alice")
//!         -- 4) Consultar el inventario (tabla de {item, count}).
//!         local inv = host.query("get_inventory", "alice")
//!         if inv then
//!             for i = 1, #inv do
//!                 print(inv[i].item .. " x" .. inv[i].count)
//!             end
//!         end
//!     end,
//! }
//! ```

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use lcore::{NodeId, V3S};
use lmap::{ContentDefinition, ContentDefinitions, DrawType};
use lmods::api::{ModCommand, ModEvent, ModQuery, ModQueryResult};
use lmods::luau::LuauRuntime;
use lmods::manifest::Capability;
use lmods::registry::ModRegistry;
use lmods::runtime::{ModHostAccess, ModRuntime};
use lmods::wasm::WasmRuntime;
use lmods::watcher::{ModWatcher, DEFAULT_POLL_INTERVAL};
use tracing::{debug, info, warn};

use crate::crafting::CraftStatus;
use crate::entities::PhysicsOverride;
use crate::gameplay;
use crate::inventory::InventoryListId;
use crate::server::{
    apply_node, broadcast_node, lock_entities, lock_map, lock_shared, lock_timers, lock_visual,
    read_block, resolve_content, split_node_position, Inner,
};
use crate::timers;

/// Corto de bloqueo del bucle del hilo de mods: procesa tareas y sondea el
/// watcher con esta latencia máxima (el watcher ya trae su propio debounce).
const MOD_THREAD_SLICE: Duration = Duration::from_millis(50);

/// Tarea que el resto del servidor envía al hilo dedicado de mods.
///
/// Los datos viajan por `std::sync::mpsc` (sin bloqueo: el canal es
/// acotado-por-demanda y el hilo lo drena en ≤ [`MOD_THREAD_SLICE`]); las
/// instancias de mods NUNCA cruzan el canal (no son `Send`).
#[derive(Clone, Debug)]
pub(crate) enum ModTask {
    /// Un node timer expiró en `pos` (el loop de tick lo dispara): el hilo
    /// despacha [`ModEvent::Timer`] a los mods y drena sus comandos.
    Timer {
        /// Posición del nodo cuyo timer expiró.
        pos: V3S,
    },
    /// Bloques recién generados (ola A2b): despacha [`ModEvent::Generate`]
    /// por cada posición, drena los comandos que encoló `on_generate` y
    /// avisa por `ack` (para que el streaming espere a las decoraciones).
    Generate {
        /// Posiciones de bloque generadas, en orden canónico.
        positions: Vec<V3S>,
        /// Aviso de "hooks ejecutados y comandos aplicados".
        ack: Sender<()>,
    },
    /// Un jugador cambió un nodo (ola A2b): despacha
    /// [`ModEvent::NodeChange`] a los mods con capacidad `node_events`.
    NodeChange {
        /// Posición mundial del nodo.
        pos: V3S,
        /// Contenido anterior.
        old: u16,
        /// Contenido nuevo.
        new: u16,
        /// Jugador autor del cambio.
        player: String,
    },
    /// Una entidad fue simulada en el tick de mundo (ola A3): despacha
    /// [`ModEvent::EntityTick`] a los mods con capacidad `entities` (su IA
    /// reacciona y puede encolar comandos de entidad).
    EntityTick {
        /// Nombre de la entidad.
        name: String,
        /// Posición de los pies (bloque).
        pos: V3S,
        /// ¿Apoyada en el suelo?
        on_ground: bool,
        /// Vida actual.
        health: u16,
    },
    /// Una entidad recibió daño (ola A3): despacha
    /// [`ModEvent::EntityDamage`] a los mods con capacidad `entities`.
    EntityDamage {
        /// Nombre de la entidad dañada.
        name: String,
        /// Punto de vida quitado.
        amount: u16,
        /// Vida restante.
        health: u16,
    },
    /// Hook de motor (ola A3): despacha [`ModEvent::EngineHook`] a los mods
    /// con capacidad `engine_hooks`. El mod puede responder con comandos
    /// (p. ej. `set_physics`) para controlar el subsistema.
    EngineHook {
        /// Subsistema del motor: "physics", "movement", "ai", "render", …
        subsystem: String,
        /// Nombre del hook dentro del subsistema.
        hook: String,
        /// Entidad objetivo del hook (None para hooks globales).
        target: Option<String>,
    },
    /// Eventos visuales generados por el tick de mundo (ola A4): el tick
    /// avanza partículas y cámaras en [`lmods::visual::VisualState`] y manda
    /// aquí los [`ModEvent::ParticleEmitted`] / [`ModEvent::CameraMoved`]
    /// resultantes para despacharlos a los handlers Luau en el hilo de mods
    /// (las VMs no son `Send`).
    VisualEvents {
        /// Eventos generados en el tick (en orden determinista).
        events: Vec<ModEvent>,
    },
    /// Apagado: despachar [`ModEvent::Shutdown`] a los mods y terminar.
    Shutdown,
}

/// Manija del hilo dedicado de mods que guarda [`Server`].
///
/// Permite enviar [`ModTask`] (clon del sender) y detener el hilo de forma
/// coordinada al apagar el servidor.
pub(crate) struct ModThreadHandle {
    tx: Sender<ModTask>,
    join: Option<JoinHandle<()>>,
}

impl ModThreadHandle {
    /// Clon del sender de tareas (lo recibe el loop de tick de mundo).
    pub(crate) fn sender(&self) -> Sender<ModTask> {
        self.tx.clone()
    }

    /// Detiene el hilo: envía [`ModTask::Shutdown`] y espera el join.
    ///
    /// El hilo termina en ≤ [`MOD_THREAD_SLICE`] + el tiempo de despachar
    /// `Shutdown` a los scripts; se llama desde `spawn_blocking` (el join no
    /// bloquea el runtime de tokio). Si el hilo ya murió (p. ej. fallo de
    /// spawn), `join` es `None` y el envío simplemente falla (logueado).
    pub(crate) fn stop(mut self) {
        if let Err(err) = self.tx.send(ModTask::Shutdown) {
            debug!(%err, "el hilo de mods ya no acepta Shutdown");
        }
        if let Some(join) = self.join.take() {
            if let Err(err) = join.join() {
                // El pánico de un hilo viaja como `Box<dyn Any + Send>` (sin
                // Display): se loguea con formato de depuración.
                warn!(err = ?err, "el hilo de mods terminó con pánico");
            }
        }
    }
}

/// Acceso del servidor a los mods: ejecuta comandos y responde consultas.
///
/// Vive en el hilo dedicado de mods (lo invoca el runtime durante
/// `dispatch_event` y el drenaje) pero toca el estado compartido del
/// servidor: [`Inner`] es `Send + Sync` (mapa y timers detrás de `Mutex`,
/// difusión `broadcast`). Además guarda las capacidades declaradas por cada
/// mod cargado ([`Self::capabilities`]) para la **segunda barrera** de
/// comandos: el runtime ya filtra los comandos sin capacidad antes de
/// encolarlos, y [`ModHostAccess::execute_command`] la vuelve a comprobar
/// antes de aplicar (defensa en profundidad, contrato de `lmods`).
pub(crate) struct ServerHost {
    inner: Arc<Inner>,
    /// Capacidades declaradas por mod (actualizadas por el hilo de mods
    /// después de cada `load`/`reload` exitoso; un mod ausente se deniega:
    /// default seguro). Detrás de `Mutex` con recuperación de veneno
    /// (misma política que el resto del servidor).
    capabilities: Mutex<HashMap<String, Vec<Capability>>>,
    /// Eventos pendientes de despachar a los mods tras ejecutar comandos
    /// (Fase 13: `NodeMetadataChange`, `WeatherChange`). `execute_command`
    /// los acumula; `drain_and_execute` los despacha.
    pending_events: Mutex<Vec<ModEvent>>,
}

impl ServerHost {
    /// Crea el host sobre el estado compartido del servidor.
    pub(crate) fn new(inner: Arc<Inner>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            capabilities: Mutex::new(HashMap::new()),
            pending_events: Mutex::new(Vec::new()),
        })
    }

    /// Registra (o actualiza) las capacidades declaradas de un mod.
    ///
    /// Lo llama el hilo de mods después de cargar o recargar el mod con
    /// éxito; es la fuente de la segunda barrera de comandos.
    pub(crate) fn remember_capabilities(&self, mod_name: &str, capabilities: Vec<Capability>) {
        lock_shared("capacidades de mods", &self.capabilities)
            .insert(mod_name.to_owned(), capabilities);
    }

    /// Segunda barrera: ¿el mod declara la capacidad requerida?
    fn has_capability(&self, mod_name: &str, capability: Capability) -> bool {
        let caps = lock_shared("capacidades de mods", &self.capabilities);
        caps.get(mod_name)
            .is_some_and(|list| list.contains(&capability))
    }

    /// Nombre del contenido en `pos` (consulta `GetNode`).
    ///
    /// [`ModQueryResult::NotFound`] si el bloque no existe, el nodo es
    /// [`NodeId::IGNORE`] o el contenido no está registrado en el registro
    /// del servidor; si no, el nombre sale del registro de contenidos.
    fn get_node(&self, pos: V3S) -> ModQueryResult {
        let (block_pos, local) = split_node_position(pos);
        let block = {
            let map = lock_map(&self.inner.map);
            match map.get_block(block_pos) {
                Ok(block) => block,
                // Bloque inexistente: no hay nada que leer (no se crea).
                Err(_) => return ModQueryResult::NotFound,
            }
        };
        let node = match read_block(&block).get_node(local) {
            Ok(node) => node,
            Err(err) => {
                debug!(%pos, %err, "lectura de nodo fuera de rango en consulta de mod");
                return ModQueryResult::NotFound;
            }
        };
        if node.content() == NodeId::IGNORE {
            return ModQueryResult::NotFound;
        }
        match self.inner.contents.get(node.content()) {
            Ok(definition) => ModQueryResult::Node(definition.name.clone()),
            Err(err) => {
                // Contenido no registrado en un nodo del mapa: caso raro
                // (edición externa); se loguea y se reporta "no encontrado".
                debug!(%pos, content = ?node.content(), %err, "contenido no registrado en consulta");
                ModQueryResult::NotFound
            }
        }
    }
}

impl ModHostAccess for ServerHost {
    fn execute_command(&self, mod_name: &str, cmd: ModCommand) -> lmods::Result<()> {
        // Segunda barrera de capacidad (defensa en profundidad): el runtime
        // ya filtró los comandos sin capacidad antes de encolarlos; aquí se
        // vuelve a comprobar contra las capacidades declaradas del mod.
        let capability = cmd.capability();
        if !self.has_capability(mod_name, capability) {
            warn!(
                mod = mod_name,
                %capability,
                "comando de mod denegado: capacidad no declarada (segunda barrera)"
            );
            // Se devuelve Ok: la orden fue "atendida" (denegada y logueada);
            // lmods::Error no tiene variante para fallos del host (ver el
            // reporte de la fase 4) y loguear + seguir es la política de
            // aislamiento de lmods (un mod no tumbara al resto).
            return Ok(());
        }
        // Ola A4: comandos visuales (capa visual 2). `VisualState::apply`
        // valida, registra y encola el evento resultante (`TextureLoaded`,
        // `ModelLoaded`, `CameraMoved`); los eventos los despacha
        // `drain_and_execute` (hilo de mods) en la misma pasada. `None` =
        // no es visual y sigue el match normal.
        if let Some(result) = lock_visual(&self.inner.visual).apply(&cmd) {
            match result {
                Ok(()) => debug!(mod = mod_name, "comando visual aplicado (ola A4)"),
                Err(err) => warn!(
                    mod = mod_name,
                    %err,
                    "comando visual rechazado (ola A4; el mod sigue)"
                ),
            }
            return Ok(());
        }
        match cmd {
            ModCommand::SetNode { pos, content } => {
                let Some(id) = resolve_content(&self.inner, &content) else {
                    warn!(
                        mod = mod_name,
                        %pos,
                        content = %content,
                        "SetNode denegado: contenido no registrado"
                    );
                    return Ok(());
                };
                debug!(mod = mod_name, %pos, %content, ?id, "SetNode de mod aplicado");
                apply_node(&self.inner, pos, id);
                broadcast_node(&self.inner, pos, id);
            }
            ModCommand::ScheduleTimer { pos, delay } => {
                if let Err(err) = timers::schedule(&self.inner, pos, delay) {
                    warn!(mod = mod_name, %pos, delay, %err, "ScheduleTimer rechazado");
                }
            }
            ModCommand::Chat { message } => {
                // Fase 5 (gate chat.enabled): con el flag activo se difunde
                // TOCLIENT_CHAT_MESSAGE con `sender` = nombre del mod
                // (decisión documentada: el remitente es el propio mod, no
                // hay jugador detrás del comando). Con el flag inactivo
                // (default) solo se loguea: comportamiento de la fase 4.
                if self.inner.config.chat_enabled {
                    crate::server::broadcast_chat(&self.inner, mod_name, &message);
                } else {
                    info!(
                        mod = mod_name,
                        %message,
                        "chat de mod (difusión desactivada: chat.enabled = false)"
                    );
                }
            }
            ModCommand::Log { message } => {
                info!(mod = mod_name, %message, "log de mod");
            }
            ModCommand::InventoryAdd {
                player,
                item,
                count,
                list,
                slot,
            } => {
                // Puente de gameplay (capa 1 del ecosistema de mods): la
                // lista viaja por NOMBRE (mismo patrón que el `content` de
                // SetNode); el host la resuelve. Solo "main" y "craft" son
                // destino válido: "craftresult" lo gestiona el crafteo
                // (colocar ahí saltaría el consumo del grid).
                let Some(target) = Self::gameplay_list(&list) else {
                    warn!(
                        mod = mod_name,
                        %player,
                        %list,
                        "inventory_add denegado: lista inválida (solo 'main' o 'craft'; \
                         'craftresult' lo gestiona el crafteo)"
                    );
                    return Ok(());
                };
                let result = match slot {
                    None => gameplay::add_items(&self.inner, &player, target, &item, count),
                    Some(slot) => {
                        gameplay::add_items_at(&self.inner, &player, target, &item, count, slot)
                    }
                };
                // Se captura ANTES del match: el brazo `Err` mueve `err`
                // (el `result` queda parcialmente movido y ya no se puede
                // consultar después).
                let applied = result.is_ok();
                match result {
                    Ok(0) => debug!(
                        mod = mod_name,
                        %player,
                        %item,
                        count,
                        %target,
                        ?slot,
                        "inventory_add de mod aplicado"
                    ),
                    Ok(leftover) => warn!(
                        mod = mod_name,
                        %player,
                        %item,
                        count,
                        %target,
                        leftover,
                        "inventory_add de mod: el inventario no cupo todo (leftover)"
                    ),
                    Err(err) => warn!(
                        mod = mod_name,
                        %player,
                        %item,
                        count,
                        %list,
                        %err,
                        "inventory_add de mod rechazado"
                    ),
                }
                // Ola 3 (cable de inventario): el cambio fue aplicado (a
                //unque sea parcial —leftover—): empujar el snapshot
                // actualizado a las conexiones del jugador dueño (push
                // proactivo; sin conexiones registradas, el cliente
                // refrescará con TOSERVER_INVENTORY_REQUEST).
                if applied {
                    crate::server::push_inventory_update(&self.inner, &player);
                }
            }
            ModCommand::InventoryRemove {
                player,
                item,
                count,
                list,
            } => {
                let Some(target) = Self::gameplay_list(&list) else {
                    warn!(
                        mod = mod_name,
                        %player,
                        %list,
                        "inventory_remove denegado: lista inválida (solo 'main' o 'craft'; \
                         'craftresult' lo gestiona el crafteo)"
                    );
                    return Ok(());
                };
                if let Err(err) = gameplay::remove_items(&self.inner, &player, target, &item, count)
                {
                    warn!(
                        mod = mod_name,
                        %player,
                        %item,
                        count,
                        %list,
                        %err,
                        "inventory_remove de mod rechazado (denegación logueada; el mod sigue)"
                    );
                } else {
                    debug!(mod = mod_name, %player, %item, count, %list, "inventory_remove aplicado");
                    // Ola 3: push del snapshot actualizado al dueño (ver
                    // InventoryAdd).
                    crate::server::push_inventory_update(&self.inner, &player);
                }
            }
            ModCommand::Craft { player } => {
                // Crafteo de mod: resuelve el grid, consume y coloca el
                // resultado en craftresult (semántica upstream verificada;
                // ver crate::crafting). Las denegaciones se loguean (misma
                // política de aislamiento que el resto de comandos).
                match gameplay::craft(&self.inner, &player) {
                    CraftStatus::Crafted(result) => {
                        info!(
                            mod = mod_name,
                            %player,
                            item = %result.item,
                            count = result.count,
                            "crafteo de mod aplicado"
                        );
                        // Ola 3: el grid se consumió y el resultado quedó
                        // en craftresult — push del snapshot actualizado al
                        // dueño (las denegaciones NO cambian el estado: no
                        // empujan).
                        crate::server::push_inventory_update(&self.inner, &player);
                    }
                    CraftStatus::NoRecipe => warn!(
                        mod = mod_name,
                        %player,
                        "crafteo denegado: el grid no casa con ninguna receta registrada"
                    ),
                    CraftStatus::ResultBlocked => warn!(
                        mod = mod_name,
                        %player,
                        "crafteo denegado: slot de resultado ocupado por otro item o sin espacio"
                    ),
                }
            }
            // Ola A3: entidades + física. La capacidad (entities/physics) ya
            // se validó (segunda barrera arriba). El registro de entidades es
            // la autoridad server-side; los mods lo controlan por estas órdenes
            // y leen por `get_entity`. Las denegaciones se loguean (aislamiento:
            // el mod sigue vivo).
            ModCommand::SpawnEntity { name, kind, pos } => {
                let mut entities = lock_entities(&self.inner.entities);
                match entities.spawn(&name, &kind, pos) {
                    Ok(()) => info!(
                        mod = mod_name,
                        %name,
                        %kind,
                        ?pos,
                        "entidad spawnneada (ola A3)"
                    ),
                    Err(reason) => warn!(
                        mod = mod_name,
                        %name,
                        %reason,
                        "spawn_entity denegado"
                    ),
                }
            }
            ModCommand::RemoveEntity { name } => {
                let mut entities = lock_entities(&self.inner.entities);
                if entities.remove(&name) {
                    info!(mod = mod_name, %name, "entidad eliminada (ola A3)");
                } else {
                    warn!(mod = mod_name, %name, "remove_entity: la entidad no existe");
                }
            }
            ModCommand::TeleportEntity { name, pos } => {
                let mut entities = lock_entities(&self.inner.entities);
                if entities.teleport(&name, pos) {
                    debug!(mod = mod_name, %name, ?pos, "entidad teletransportada");
                } else {
                    warn!(mod = mod_name, %name, "teleport_entity: la entidad no existe");
                }
            }
            ModCommand::SetEntityVelocity { name, vx, vy, vz } => {
                let mut entities = lock_entities(&self.inner.entities);
                if entities.set_velocity(&name, vx, vy, vz) {
                    debug!(mod = mod_name, %name, vx, vy, vz, "velocidad de entidad fijada");
                } else {
                    warn!(mod = mod_name, %name, "set_entity_velocity: la entidad no existe");
                }
            }
            ModCommand::SetPhysics {
                target,
                gravity,
                jump,
                speed,
                flying,
            } => {
                // El override se aplica a ENTIDADES. Los jugadores no tienen
                // cuerpo server-side en este subset (se mueven en su cliente),
                // así que un target que no sea entidad se deniega con log.
                let mut entities = lock_entities(&self.inner.entities);
                if entities.get(&target).is_some() {
                    let physics = PhysicsOverride {
                        gravity,
                        jump,
                        speed,
                        flying,
                    };
                    entities.set_physics(&target, physics);
                    debug!(
                        mod = mod_name,
                        %target,
                        gravity,
                        jump,
                        speed,
                        flying,
                        "física de entidad ajustada"
                    );
                } else {
                    warn!(
                        mod = mod_name,
                        %target,
                        "set_physics: el target no es una entidad (los jugadores no tienen \
                         cuerpo server-side en este subset)"
                    );
                }
            }
            ModCommand::DamageEntity { name, amount } => {
                let health = {
                    let mut entities = lock_entities(&self.inner.entities);
                    match entities.damage(&name, amount) {
                        Some(health) => Some(health),
                        None => {
                            warn!(
                                mod = mod_name,
                                %name,
                                "damage_entity: la entidad no existe"
                            );
                            None
                        }
                    }
                };
                // Evento de daño a los mods con capacidad `entities` (vía el
                // canal del hilo de mods; se despacha en la próxima iteración).
                if let Some(health) = health {
                    send_entity_damage(&self.inner, &name, amount, health);
                }
            }
            // Ola A3: `register_engine_hook` declara que el mod quiere recibir
            // eventos `ModEvent::EngineHook` del subsistema indicado. No tiene
            // efecto en el mundo por sí solo (es una suscripción): el host
            // dispara los eventos y el mod responde con comandos válidos.
            // Capability: EngineHooks (peligrosa, ya validada por el VM y la
            // segunda barrera aquí).
            ModCommand::RegisterEngineHook { subsystem, hook } => {
                debug!(
                    mod = mod_name,
                    %subsystem,
                    %hook,
                    "engine hook registrado (ola A3)"
                );
            }
            // Fase 13: metadatos de nodo.
            ModCommand::SetNodeMetadata { pos, key, value } => {
                // Leer el valor anterior para el evento de cambio.
                let map = lock_map(&self.inner.map);
                let old_value = map.get_metadata(pos, &key);
                drop(map);
                // Escribir el nuevo valor.
                let map = lock_map(&self.inner.map);
                map.set_metadata(pos, &key, value.clone());
                drop(map);
                // Evento para los mods con capacidad `node_metadata`.
                let event = lmods::ModEvent::NodeMetadataChange {
                    pos,
                    key,
                    old_value,
                    new_value: Some(value),
                    player: mod_name.to_owned(),
                };
                lock_shared("eventos pendientes", &self.pending_events).push(event);
            }
            ModCommand::RemoveNodeMetadata { pos, key } => {
                let map = lock_map(&self.inner.map);
                let old_value = map.get_metadata(pos, &key);
                let removed = map.remove_metadata(pos, &key);
                drop(map);
                if removed {
                    let event = lmods::ModEvent::NodeMetadataChange {
                        pos,
                        key,
                        old_value,
                        new_value: None,
                        player: mod_name.to_owned(),
                    };
                    lock_shared("eventos pendientes", &self.pending_events).push(event);
                }
            }
            // Fase 13: clima del mundo.
            ModCommand::SetWeather { weather } => {
                let old = {
                    let mut w = self.inner.weather.lock().unwrap_or_else(|e| e.into_inner());
                    let previous = w.clone();
                    *w = weather.clone();
                    previous
                };
                if old != weather {
                    let event = lmods::ModEvent::WeatherChange { weather };
                    lock_shared("eventos pendientes", &self.pending_events).push(event);
                }
            }
            // Fase 14: ítems — registrar un ítem.
            ModCommand::RegisterItem { def } => {
                let mut reg = self
                    .inner
                    .item_registry
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let name = def.name.clone();
                match reg.register(def) {
                    Ok(id) => debug!(
                        mod = mod_name,
                        item = %name,
                        ?id,
                        "ítem registrado por mod"
                    ),
                    Err(err) => warn!(
                        mod = mod_name,
                        item = %name,
                        %err,
                        "registro de ítem rechazado"
                    ),
                }
            }
            // Ola A4: Capa visual 2. Todos los comandos visuales ya se
            // aplicaron arriba con `VisualState::apply`; estas variantes
            // existen aquí solo para que el match sea exhaustivo.
            ModCommand::SetTexturePack { .. }
            | ModCommand::SetModel { .. }
            | ModCommand::SetParticlePack { .. }
            | ModCommand::SetUiForm { .. }
            | ModCommand::CreateCamera { .. }
            | ModCommand::UpdateCamera { .. }
            | ModCommand::BindCameraToEntity { .. }
            | ModCommand::RegisterCameraSequence { .. }
            | ModCommand::StartCameraSequence { .. }
            | ModCommand::SpawnEmitter { .. }
            | ModCommand::RemoveEmitter { .. }
            | ModCommand::OpenForm { .. }
            | ModCommand::CloseForm { .. }
            // Fase 11 (capa 3): el efecto de post-proceso también se aplicó
            // arriba con `VisualState::apply` (queda retenido en el estado
            // visual); lserver es headless y no lo dibuja — lo consume el
            // render (landroid/lclient). Existe aquí solo para exhaustividad.
            | ModCommand::SetPostprocessEffect { .. }
            | ModCommand::_ItemPlaceholder => {}
        }
        Ok(())
    }

    fn query(&self, mod_name: &str, q: &ModQuery) -> ModQueryResult {
        let result = match q {
            ModQuery::GetNode { pos } => self.get_node(*pos),
            ModQuery::GetTime => {
                // Reloj de mundo: el mismo que avanza el loop de tick.
                ModQueryResult::Time(lock_timers(&self.inner.timers).time())
            }
            ModQuery::GetInventory { player } => {
                // Puente de gameplay: listado de los stacks no vacíos del
                // inventario (main → craft → craftresult). Un jugador sin
                // inventario creado devuelve el listado vacío (la consulta
                // NO crea inventarios).
                ModQueryResult::Inventory(gameplay::inventory_listing(&self.inner, player))
            }
            // Ola A3: snapshot de una entidad (posición/velocidad/vida/suelo).
            ModQuery::GetEntity { name } => lock_entities(&self.inner.entities)
                .snapshot(name)
                .map_or(ModQueryResult::NotFound, |state| {
                    ModQueryResult::Entity(Box::new(state))
                }),
            // Fase 13: metadatos de nodo y clima.
            ModQuery::GetNodeMetadata { pos, key } => {
                let map = lock_map(&self.inner.map);
                ModQueryResult::NodeMetadata(map.get_metadata(*pos, key))
            }
            ModQuery::GetWeather => ModQueryResult::Weather(
                self.inner
                    .weather
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone(),
            ),
            // Fase 14: ítems — consulta de definición.
            ModQuery::GetItem { name } => ModQueryResult::Item(Box::new(
                self.inner
                    .item_registry
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get_by_name(name.as_str())
                    .cloned()
                    .unwrap_or_else(|| litems::ItemDef::new(name, "ítem desconocido")),
            )),
            // Fase 16: versión de API.
            ModQuery::GetApiVersion => ModQueryResult::ApiVersion(lcore::API_VERSION),
        };
        // Traza de auditoría de las consultas síncronas de los mods.
        debug!(mod = mod_name, ?result, "consulta de mod resuelta");
        result
    }
}

impl ServerHost {
    /// Resuelve el nombre de lista que viaja por el puente de mods
    /// (`inventory_add`/`inventory_remove`): solo `"main"` y `"craft"` son
    /// destino válido de las operaciones de los mods; `"craftresult"` lo
    /// gestiona el crafteo (colocar ahí directamente saltaría el consumo
    /// del grid) y cualquier otro nombre es inválido. `None` = denegar.
    fn gameplay_list(list: &str) -> Option<InventoryListId> {
        match InventoryListId::parse(list) {
            Some(id @ (InventoryListId::Main | InventoryListId::Craft)) => Some(id),
            _ => None,
        }
    }
}

/// Lanza el hilo dedicado de mods para el estado compartido dado.
///
/// Carga los mods de `inner.config.mods_dir` de forma ASÍNCRONA (el hilo
/// loguea los nombres cargados al terminar; `run` solo loguea el lanzamiento
/// — decisión documentada en la cabecera del módulo: no se bloquea el
/// arranque esperando la carga). Un directorio ausente o ilegible se loguea
/// y el servidor sigue sin mods.
///
/// El watcher de hot reload se intenta con notify 9
/// ([`ModWatcher::spawn`]); si el backend falla (entornos sin inotify) se
/// reintenta con el watcher de polling ([`ModWatcher::spawn_polling`]) y, si
/// este también falla, el servidor sigue con hot reload desactivado (logueado).
pub(crate) fn spawn_mod_thread(inner: &Arc<Inner>) -> ModThreadHandle {
    let host = ServerHost::new(Arc::clone(inner));
    let dir = inner.config.mods_dir.clone();
    let watcher = spawn_watcher(&dir);
    let (tx, rx) = mpsc::channel();

    let thread_host = Arc::clone(&host);
    let thread_dir = dir.clone();
    let join = std::thread::Builder::new()
        .name("lserver-mods".into())
        .spawn(move || mod_thread_loop(thread_host, thread_dir, rx, watcher));

    match join {
        Ok(join) => ModThreadHandle {
            tx,
            join: Some(join),
        },
        Err(err) => {
            // El SO no pudo crear el hilo: el servidor sigue sin mods
            // (logueado). El sender existe pero su receptor murió: los
            // envíos posteriores fallarán y se loguean.
            warn!(%err, dir = %dir.display(), "no se pudo lanzar el hilo de mods; el servidor sigue sin mods");
            ModThreadHandle { tx, join: None }
        }
    }
}

/// Crea el watcher de hot reload: notify 9 y, si falla, polling.
fn spawn_watcher(dir: &std::path::Path) -> Option<ModWatcher> {
    match ModWatcher::spawn(dir.to_path_buf()) {
        Ok(watcher) => Some(watcher),
        Err(err) => {
            warn!(%err, "el watcher event-driven falló; se intenta el de polling");
            match ModWatcher::spawn_polling(dir.to_path_buf(), DEFAULT_POLL_INTERVAL) {
                Ok(watcher) => {
                    info!("hot reload de mods activo con polling");
                    Some(watcher)
                }
                Err(err) => {
                    warn!(%err, "sin watcher de archivos: hot reload desactivado");
                    None
                }
            }
        }
    }
}

/// Construye el backend de runtime elegido por [`ServerConfig::mod_runtime`]
/// (fase 6, ola 2; ajuste `mods.runtime`).
///
/// Selección (decisión de `lserver`, la única fuente de verdad del runtime
/// en ejecución):
///
/// * `"wasm"` → [`WasmRuntime`] (wasmtime 51 + *fuel* como límite duro de
///   instrucciones; ve [`lmods::wasm`]).
/// * `"luau"` → [`LuauRuntime`] (default del proyecto; ve [`lmods::luau`]).
/// * Cualquier otro valor → `tracing::warn!` + fallback `"luau"`: el
///   arranque nunca falla por un ajuste mal escrito (misma política que
///   `bind_addr` inválido en `ServerConfig::from_settings`).
///
/// # Scripts incompatibles con el runtime elegido
///
/// El registro de `lmods` clasifica los scripts por extensión
/// (`*.wasm` → binario; el resto → texto, ver
/// [`lmods::registry::ModRegistry`] / `lmods::runtime::ScriptSource`) y cada
/// runtime acepta solo su tipo: un mod con scripts de texto (`.lua`/`.luau`)
/// cargado con `"wasm"` hace fallar SU carga con un error claro
/// (`lmods::Error::Wasm`, mensaje "is a text script; WasmRuntime only loads
/// .wasm modules"), y [`ModRegistry::load_all`] loguea el fallo y CONTINÚA
/// con los demás mods (política de aislamiento de `lmods`, verificada en
/// `crates/lmods/src/registry.rs` y `crates/lmods/src/wasm.rs`): el servidor
/// NO se tumba, solo arranca con los mods que sí cargaron. Lo mismo al revés
/// (`.wasm` con `"luau"`). Por eso aquí no hace falta filtrar nada: la
/// compatibilidad la gestiona `lmods` con error claro + skip.
fn build_runtime(name: &str) -> Arc<dyn ModRuntime> {
    match name {
        "wasm" => Arc::new(WasmRuntime::new()),
        "luau" => Arc::new(LuauRuntime::default()),
        other => {
            warn!(
                runtime = %other,
                fallback = "luau",
                "runtime de mods desconocido (ajuste mods.runtime); se usa luau"
            );
            Arc::new(LuauRuntime::default())
        }
    }
}

/// Bucle del hilo dedicado de mods: carga, lifecycle y tareas.
///
/// `host` mantiene vivo el estado compartido del servidor (mapa, timers,
/// difusión) que las VMs tocan a través de [`ModHostAccess`]; el registro
/// (y las VMs Luau, atadas a este hilo) nace y muere aquí. El backend de
/// scripts lo elige [`ServerConfig::mod_runtime`] vía [`build_runtime`]
/// (fase 6: `"luau"` o `"wasm"`; valor desconocido → fallback `"luau"` con
/// warn).
fn mod_thread_loop(
    host: Arc<ServerHost>,
    dir: PathBuf,
    rx: Receiver<ModTask>,
    watcher: Option<ModWatcher>,
) {
    let mut registry = ModRegistry::new(
        build_runtime(&host.inner.config.mod_runtime),
        Arc::clone(&host) as Arc<dyn ModHostAccess>,
        dir.clone(),
    );
    // Ola A3: consentimiento explícito para capacidades peligrosas
    // (engine_hooks / raw_shaders), alimentado por el ajuste del usuario /
    // servidor `[mods].dangerous_capabilities` (default apagado = seguro).
    // Sin él, un mod que declare una capacidad peligrosa se rechaza al
    // cargar (Error::DangerousCapabilityDenied, logueado y saltado).
    registry.set_dangerous_consent(host.inner.config.dangerous_capabilities);
    if host.inner.config.dangerous_capabilities {
        warn!(
            "consentimiento de capacidades PELIGROSAS de mods ACTIVADO \
             ([mods].dangerous_capabilities): los mods con engine_hooks/raw_shaders cargarán"
        );
    }

    // Carga inicial: un directorio ausente/ilegible o un mod roto se
    // loguean y el servidor sigue (con los mods que sí cargaron).
    match registry.load_all() {
        Ok(count) => info!(
            count,
            runtime = registry.runtime_name(),
            "mods cargados del directorio"
        ),
        Err(err) => warn!(
            %err,
            dir = %dir.display(),
            "no se pudo leer el directorio de mods; el servidor sigue sin mods"
        ),
    }
    let names = registry.loaded_names();
    info!(mods = ?names, "mods activos");
    for name in &names {
        if let Some(loaded) = registry.get(name) {
            host.remember_capabilities(name, loaded.manifest().capabilities.clone());
        }
    }

    // Init a todos + drenaje de las órdenes encoladas por on_init.
    if let Err(err) = registry.dispatch_event(&ModEvent::Init) {
        warn!(%err, "errores despachando ModEvent::Init");
    }
    drain_and_execute(&mut registry, &host);

    // Bucle de tareas: recv con corto para sondea el watcher.
    loop {
        let mut quit = false;
        match rx.recv_timeout(MOD_THREAD_SLICE) {
            Ok(ModTask::Timer { pos }) => {
                if let Err(err) = registry.dispatch_event(&ModEvent::Timer { pos }) {
                    warn!(%pos, %err, "errores despachando ModEvent::Timer");
                }
                drain_and_execute(&mut registry, &host);
            }
            Ok(ModTask::Generate { positions, ack }) => {
                for pos in &positions {
                    if let Err(err) = registry.dispatch_event(&ModEvent::Generate { pos: *pos }) {
                        warn!(%pos, %err, "errores despachando ModEvent::Generate");
                    }
                }
                // Un solo drenaje para todo el lote: las órdenes de los mods
                // se aplican al mapa compartido ANTES del streaming.
                drain_and_execute(&mut registry, &host);
                let _ = ack.send(());
            }
            Ok(ModTask::NodeChange {
                pos,
                old,
                new,
                player,
            }) => {
                if let Err(err) = registry.dispatch_event(&ModEvent::NodeChange {
                    pos,
                    old,
                    new,
                    player,
                }) {
                    warn!(%pos, %err, "errores despachando ModEvent::NodeChange");
                }
                drain_and_execute(&mut registry, &host);
            }
            // Ola A3: eventos de entidad (IA / daño) a los mods con capacidad
            // `entities`; el drenaje aplica sus comandos (set_velocity,
            // damage, teleport…) contra el registro compartido.
            Ok(ModTask::EntityTick {
                name,
                pos,
                on_ground,
                health,
            }) => {
                if let Err(err) = registry.dispatch_event(&ModEvent::EntityTick {
                    name,
                    pos,
                    on_ground,
                    health,
                }) {
                    warn!(%err, "errores despachando ModEvent::EntityTick");
                }
                drain_and_execute(&mut registry, &host);
            }
            Ok(ModTask::EntityDamage {
                name,
                amount,
                health,
            }) => {
                if let Err(err) = registry.dispatch_event(&ModEvent::EntityDamage {
                    name,
                    amount,
                    health,
                }) {
                    warn!(%err, "errores despachando ModEvent::EntityDamage");
                }
                drain_and_execute(&mut registry, &host);
            }
            // Ola A3: eventos de engine hook a los mods con capacidad
            // `engine_hooks` (peligrosa, gated por consentimiento).
            Ok(ModTask::EngineHook {
                subsystem,
                hook,
                target,
            }) => {
                if let Err(err) = registry.dispatch_event(&ModEvent::EngineHook {
                    subsystem,
                    hook,
                    target,
                }) {
                    warn!(%err, "errores despachando ModEvent::EngineHook");
                }
                drain_and_execute(&mut registry, &host);
            }
            // Ola A4: eventos visuales del tick (partículas, cámaras) a los
            // handlers del hilo de mods; el drenaje aplica los comandos que
            // encolen (y despacha los eventos visuales que generen).
            Ok(ModTask::VisualEvents { events }) => {
                for event in &events {
                    dispatch_visual_event(&mut registry, event);
                }
                drain_and_execute(&mut registry, &host);
            }
            Ok(ModTask::Shutdown) => {
                debug!("shutdown recibido en el hilo de mods");
                quit = true;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                debug!("canal de tareas cerrado; el hilo de mods termina");
                quit = true;
            }
        }

        // Hot reload: el watcher reporta mods cambiados (su propio hilo
        // trae el debounce); se procesan aquí, en el hilo que posee el
        // registro.
        if let Some(watcher) = &watcher {
            while let Some(name) = watcher.try_recv() {
                reload_mod(&mut registry, &host, &name);
            }
        }

        if quit {
            break;
        }
    }

    // Shutdown: best effort a los scripts (el error se loguea; las
    // instancias mueran o no, el estado del mundo vive en Rust).
    if let Err(err) = registry.dispatch_event(&ModEvent::Shutdown) {
        warn!(%err, "errores despachando ModEvent::Shutdown");
    }
    info!("hilo de mods detenido");
    // `host` se suelta aquí: el registro (y las VMs Luau) mueren con el
    // hilo, que es su único hilo legítimo.
}

/// Recarga un mod (hot reload) y despacha [`ModEvent::Reload`] a la nueva
/// instancia (convención documentada en la cabecera del módulo).
///
/// Si el reload falla (archivos rotos o script que no compila), la instancia
/// anterior queda intacta (garantía de [`ModRegistry::reload`]) y el error se
/// loguea. Después del drenaje, las capacidades declaradas se actualizan.
fn reload_mod(registry: &mut ModRegistry, host: &ServerHost, name: &str) {
    info!(mod = name, "recargando mod (hot reload)");
    if let Err(err) = registry.reload(name) {
        warn!(mod = name, %err, "reload fallido; se conserva la instancia anterior");
        return;
    }
    if let Some(loaded) = registry.get(name) {
        host.remember_capabilities(name, loaded.manifest().capabilities.clone());
    }
    // Convención: Reload (no Init) a la instancia NUEVA tras el swap.
    if let Some(instance) = registry.instance_mut(name) {
        if let Err(err) = instance.dispatch_event(&ModEvent::Reload) {
            warn!(mod = name, %err, "errores despachando ModEvent::Reload");
        }
    }
    drain_and_execute(registry, host);
}

/// Tope de rondas de drenaje por evento: los comandos visuales generan
/// eventos (`TextureLoaded`, `CameraMoved`, …) cuyos handlers pueden encolar
/// más comandos; el tope corta cadenas entre mods sin fin.
const MAX_DRAIN_ROUNDS: usize = 8;

/// Despacha un evento visual a los mods (logueando el fallo sin tumbar el
/// hilo: un handler roto no para el resto).
fn dispatch_visual_event(registry: &mut ModRegistry, event: &ModEvent) {
    if let Err(err) = registry.dispatch_event(event) {
        // `ParticleEmitted` puede llegar a ráfagas (hasta
        // MAX_EMIT_EVENTS_PER_TICK por tick): se loguea en debug para no
        // inundar el log; los demás eventos van con warn.
        if matches!(event, ModEvent::ParticleEmitted { .. }) {
            debug!(%err, "errores despachando ModEvent::ParticleEmitted");
        } else {
            warn!(?event, %err, "errores despachando evento visual");
        }
    }
}

/// Drena la cola de comandos de todos los mods y ejecuta cada orden con el
/// host (que revalida la capacidad: segunda barrera). Ola A4: tras aplicar
/// los comandos, despacha los eventos visuales pendientes en
/// [`lmods::visual::VisualState`] y vuelve a drenar lo que encolen sus
/// handlers (hasta [`MAX_DRAIN_ROUNDS`] rondas).
fn drain_and_execute(registry: &mut ModRegistry, host: &ServerHost) {
    for _ in 0..MAX_DRAIN_ROUNDS {
        for (mod_name, cmd, capability) in registry.drain_all_commands() {
            if let Err(err) = host.execute_command(&mod_name, cmd) {
                warn!(mod = %mod_name, %capability, %err, "error ejecutando comando de mod");
            }
        }
        let events = lock_visual(&host.inner.visual).take_events();
        if events.is_empty() {
            break;
        }
        for event in &events {
            dispatch_visual_event(registry, event);
        }
    }
    // Fase 13: despacha eventos pendientes de metadatos de nodo y clima
    // acumulados por `execute_command`.
    let mut pending = lock_shared("eventos pendientes", &host.pending_events);
    let pending: Vec<ModEvent> = pending.drain(..).collect();
    for event in &pending {
        if let Err(err) = registry.dispatch_event(event) {
            warn!(?event, %err, "errores despachando evento de fase 13");
        }
    }
}

/// Envia [`ModTask::EntityDamage`] al hilo de mods (ola A3): el comando
/// `damage_entity` de un mod aplica el daño al registro y notifica el evento
/// por el canal (se despacha a los mods con capacidad `entities` en la
/// próxima iteración del bucle). `mod_tx = None` (tests sin hilo de mods) o
/// canal caído → no-op logueado (el daño ya está aplicado al registro).
fn send_entity_damage(inner: &Inner, name: &str, amount: u16, health: u16) {
    let guard = lock_shared("canal de mods", &inner.mod_tx);
    let Some(tx) = guard.as_ref() else {
        return;
    };
    if let Err(err) = tx.send(ModTask::EntityDamage {
        name: name.to_string(),
        amount,
        health,
    }) {
        debug!(%err, %name, "el hilo de mods ya no acepta eventos EntityDamage");
    }
}

// ---------------------------------------------------------------------------
// API de contenido (ola A1): contenido declarado por mods en mod.toml
// ---------------------------------------------------------------------------

/// Parsea un drawtype por nombre (case-insensitive; nombres de cable de
/// [`DrawType::from_name`]). Desconocido → `None` (el llamador degrada a
/// `Solid` con warning: el contenido existe, se dibuja como cubo sólido).
fn parse_drawtype(name: &str) -> Option<DrawType> {
    DrawType::from_name(name)
}

/// Registra en `contents` el contenido DECLARADO por los mods de `mods_dir`
/// (API de contenido, ola A1 de la directiva del propietario 2026-12-19).
///
/// Se llama UNA vez al arrancar ([`crate::Inner::new`]), ANTES de compartir
/// el registro (`Arc<ContentDefinitions>`) y de que conecte ningún cliente:
/// el sync `TOCLIENT_CONTENTS_SYNC` manda el registro completo al conectar,
/// así que todo lo registrado aquí viaja a todos. Subset v1 documentado:
/// estático por sesión (cambiar el contenido requiere reiniciar; el registro
/// dinámico en runtime es una ola posterior).
///
/// Política (nunca falla el arranque por mods — misma política que el hilo
/// de mods): nombre duplicado (worldgen o mod anterior) → primero gana +
/// warning; drawtype desconocido → `Solid` + warning; `drops` irreconciliable
/// → `None` (suelta el mismo contenido) + warning; ids agotados (u16) → para
/// el barrido + warning.
///
/// Devuelve cuántos contenidos se registraron.
pub(crate) fn register_mod_contents(
    contents: &mut ContentDefinitions,
    mods_dir: &std::path::Path,
) -> usize {
    let manifests = lmods::registry::load_manifests(mods_dir);
    if manifests.is_empty() {
        return 0;
    }

    // Passe 0: preasignar ids a TODO el contenido de mods (orden
    // determinista: manifiestos por nombre, contenidos por BTreeMap =
    // nombre). El pre-mapa permite resolver `drops` con referencias
    // hacia delante (un contenido puede soltar otro declarado más abajo).
    let mut next_id: u32 = contents
        .ids()
        .map(|id| u32::from(id.0))
        .max()
        .map(|max| max + 1)
        .unwrap_or(1);
    let mut mod_id_by_name: HashMap<String, NodeId> = HashMap::new();
    let mut planned: Vec<(NodeId, String, lmods::manifest::ContentSpec)> = Vec::new();
    // Break etiquetado: con los ids agotados se detiene TODO el barrido
    // (un `break` sin etiquetar solo saldría del bucle interno y el
    // externo seguiría reintentando manifiestos que ya no pueden
    // registrar nada).
    'content_sweep: for manifest in &manifests {
        for (name, spec) in &manifest.contents {
            if contents.find_by_name(name).is_some() || mod_id_by_name.contains_key(name) {
                warn!(
                    mod = %manifest.name,
                    content = %name,
                    "contenido duplicado; se ignora (primera gana)"
                );
                continue;
            }
            let Ok(id_u16) = u16::try_from(next_id) else {
                warn!("ids de contenido agotados (u16); el resto del contenido de mods se ignora");
                break 'content_sweep;
            };
            let id = NodeId(id_u16);
            next_id += 1;
            mod_id_by_name.insert(name.clone(), id);
            planned.push((id, name.clone(), spec.clone()));
        }
    }

    // Passe 1: registrar cada definición (drops resuelto contra el registro
    // existente + el pre-mapa de mods).
    let mut registered = 0usize;
    for (id, name, spec) in &planned {
        let drops = spec.drops.as_deref().and_then(|drops_name| {
            contents
                .find_by_name(drops_name)
                .map(|(drops_id, _)| drops_id)
                .or_else(|| mod_id_by_name.get(drops_name).copied())
                .or_else(|| {
                    warn!(
                        content = %name,
                        drops = %drops_name,
                        "drop con nombre irreconciliable; el contenido soltará el mismo"
                    );
                    None
                })
        });
        let drawtype = match spec.drawtype.as_deref() {
            Some(drawtype) => match parse_drawtype(drawtype) {
                Some(parsed) => parsed,
                None => {
                    warn!(
                        content = %name,
                        drawtype = %drawtype,
                        "drawtype desconocido; se degrada a Solid"
                    );
                    DrawType::Solid
                }
            },
            None => DrawType::Solid,
        };
        let definition = ContentDefinition {
            name: name.clone(),
            description: spec.description.clone(),
            solid: spec.solid,
            walkable: spec.walkable,
            pointable: spec.pointable,
            diggable: spec.diggable,
            drawtype,
            light_source: spec.light_source.min(llight::LIGHT_MAX),
            color: spec.parsed_color().unwrap_or(lmap::DEFAULT_COLOR),
            hardness: spec.hardness,
            drops,
        };
        match contents.register(*id, definition) {
            Ok(()) => registered += 1,
            Err(err) => {
                // Inalcanzable con el pre-asignado (ids nuevos), pero el
                // registro manda: se loguea y se continúa (nunca pánico).
                warn!(content = %name, %err, "no se pudo registrar el contenido de mod");
            }
        }
    }
    if registered > 0 {
        info!(count = registered, "contenido de mods registrado");
    }
    registered
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_mod_contents_registers_declared_content_with_drops() {
        // API de contenido (ola A1): dos mods declaran contenido; el drop
        // de ruby apunta a glass (referencia HACIA ADELANTE: resuelta por el
        // pre-mapa de ids) y un "stone" duplicado cede al de worldgen.
        let dir = std::env::temp_dir().join("lserver-mods-content-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("aaa")).expect("dir aaa");
        std::fs::write(
            dir.join("aaa/mod.toml"),
            r##"name = "aaa"
scripts = []

[contents.ruby]
description = "Red gem"
color = "#e0344e"
hardness = 2.0
drops = "glass"
light_source = 3
"##,
        )
        .expect("write aaa");
        std::fs::create_dir_all(dir.join("zzz")).expect("dir zzz");
        std::fs::write(
            dir.join("zzz/mod.toml"),
            r##"name = "zzz"
scripts = []

[contents.glass]
color = "#aaddff"
drawtype = "glasslike"
solid = false

[contents.stone]
color = "#ff0000"
"##,
        )
        .expect("write zzz");

        let mut contents = ContentDefinitions::new();
        lworldgen::register_contents(&mut contents).expect("worldgen contents");
        let registered = register_mod_contents(&mut contents, &dir);
        assert_eq!(registered, 2, "ruby + glass (el stone duplicado se salta)");

        // ruby: id posterior a worldgen, color/hardness/luz, drop resuelto.
        let (ruby_id, ruby) = contents.find_by_name("ruby").expect("ruby registrado");
        assert!(
            ruby_id.0 > 15,
            "id después de worldgen (10..=15): {}",
            ruby_id.0
        );
        assert_eq!(ruby.color, [0xe0, 0x34, 0x4e]);
        assert!((ruby.hardness - 2.0).abs() < 1e-6);
        assert_eq!(ruby.light_source, 3);
        let (glass_id, _) = contents.find_by_name("glass").expect("glass registrado");
        assert_eq!(ruby.drops, Some(glass_id), "drop hacia delante resuelto");

        // glass: Glasslike + no sólido (banderas del spec).
        let (_, glass) = contents.find_by_name("glass").expect("glass registrado");
        assert_eq!(glass.drawtype, DrawType::Glasslike);
        assert!(!glass.solid);

        // El "stone" duplicado: gana el de worldgen (no se pone rojo).
        let (_, stone) = contents.find_by_name("stone").expect("stone de worldgen");
        assert_ne!(stone.color, [0xff, 0x00, 0x00]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn register_mod_contents_defaults_pin_lmap_default_hardness() {
        // Hallazgo QA: la dureza por defecto de un contenido de mod sin
        // `hardness` declarada (serde default en lmods, 1.0) debe coincidir
        // con `lmap::DEFAULT_HARDNESS` — lmods no puede depender de lmap
        // (capas), así que este test (lserver ve los dos) fija la
        // consistencia: si alguien cambia uno de los dos valores, falla aquí.
        let dir = std::env::temp_dir().join("lserver-mods-hardness-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("soft")).expect("dir soft");
        std::fs::write(
            dir.join("soft/mod.toml"),
            r##"name = "soft"
scripts = []

[contents.pillow]
color = "#ffffff"
"##,
        )
        .expect("write mod.toml");

        let mut contents = ContentDefinitions::new();
        lworldgen::register_contents(&mut contents).expect("worldgen contents");
        assert_eq!(
            register_mod_contents(&mut contents, &dir),
            1,
            "pillow registrado"
        );

        let (_, pillow) = contents.find_by_name("pillow").expect("pillow");
        assert!(
            (pillow.hardness - lmap::DEFAULT_HARDNESS).abs() < f32::EPSILON,
            "hardness por defecto {} debe ser lmap::DEFAULT_HARDNESS {}",
            pillow.hardness,
            lmap::DEFAULT_HARDNESS
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn register_mod_contents_accepts_variant_drawtype_names() {
        // Hallazgo QA: `drawtype` acepta los nombres serde de variante
        // (PascalCase), no solo el cable snake_case — `"GlasslikeFramed"`
        // y `"PlantlikeRooted"` parsean (vía `DrawType::from_name`).
        let dir = std::env::temp_dir().join("lserver-mods-drawtype-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("shapes")).expect("dir shapes");
        std::fs::write(
            dir.join("shapes/mod.toml"),
            r##"name = "shapes"
scripts = []

[contents.frame]
color = "#123456"
drawtype = "GlasslikeFramed"

[contents.root]
color = "#654321"
drawtype = "PlantlikeRooted"
"##,
        )
        .expect("write mod.toml");

        let mut contents = ContentDefinitions::new();
        lworldgen::register_contents(&mut contents).expect("worldgen contents");
        assert_eq!(register_mod_contents(&mut contents, &dir), 2);

        let (_, frame) = contents.find_by_name("frame").expect("frame");
        assert_eq!(frame.drawtype, DrawType::GlasslikeFramed);
        let (_, root) = contents.find_by_name("root").expect("root");
        assert_eq!(root.drawtype, DrawType::PlantlikeRooted);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn register_mod_contents_stops_safely_when_ids_are_exhausted() {
        // Hallazgo QA (break etiquetado): con el registro lleno hasta el
        // tope u16, el barrido de contenido de mods se detiene SIN pánico y
        // sin registrar nada (el `break 'content_sweep` para TODO el
        // barrido, no solo el manifiesto en curso).
        let dir = std::env::temp_dir().join("lserver-mods-exhausted-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("aaa")).expect("dir aaa");
        std::fs::write(
            dir.join("aaa/mod.toml"),
            r##"name = "aaa"
scripts = []

[contents.one]
color = "#000000"
"##,
        )
        .expect("write aaa");
        std::fs::create_dir_all(dir.join("bbb")).expect("dir bbb");
        std::fs::write(
            dir.join("bbb/mod.toml"),
            r##"name = "bbb"
scripts = []

[contents.two]
color = "#ffffff"
"##,
        )
        .expect("write bbb");

        // Registro lleno: ids 1..=u16::MAX ocupados (el 0 es IGNORE, se
        // omite a propósito para que el max + 1 desborde u16).
        let mut contents = ContentDefinitions::new();
        for id in 1..=u16::MAX {
            contents
                .register(
                    NodeId(id),
                    ContentDefinition::new(format!("fill_{id}"), "", DrawType::Solid),
                )
                .expect("register fill");
        }
        assert_eq!(
            register_mod_contents(&mut contents, &dir),
            0,
            "nada registrable"
        );
        assert!(contents.find_by_name("one").is_none());
        assert!(contents.find_by_name("two").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn register_mod_contents_missing_dir_or_broken_mods_is_safe() {
        // Directorio ausente: no-op (el arranque nunca falla por mods).
        let mut contents = ContentDefinitions::new();
        lworldgen::register_contents(&mut contents).expect("worldgen contents");
        let n = register_mod_contents(
            &mut contents,
            std::path::Path::new("/nonexistent-mods-dir-ola-a1"),
        );
        assert_eq!(n, 0);

        // Mod con manifiesto roto: se salta, lo válido entra.
        let dir = std::env::temp_dir().join("lserver-mods-content-broken");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("broken")).expect("dir broken");
        std::fs::write(dir.join("broken/mod.toml"), "name = [unclosed").expect("write");
        std::fs::create_dir_all(dir.join("ok")).expect("dir ok");
        std::fs::write(
            dir.join("ok/mod.toml"),
            "name = \"ok\"\nscripts = []\n\n[contents.okblock]\ncolor = \"#123456\"\n",
        )
        .expect("write ok");
        let n = register_mod_contents(&mut contents, &dir);
        assert_eq!(n, 1, "solo el mod válido");
        assert!(contents.find_by_name("okblock").is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }
    use crate::config::ServerConfig;
    use lcore::NodeId;

    /// `Inner` de prueba sin mods (registro vacío).
    fn test_inner() -> Arc<Inner> {
        Arc::new(Inner::new(ServerConfig::with_port(0)))
    }

    /// Segunda barrera: un mod SIN la capacidad `node_edit` que intente
    /// `SetNode` queda denegado (logueado, `Ok`) y el mapa no cambia.
    #[test]
    fn host_denies_set_node_without_capability() {
        let inner = test_inner();
        let host = ServerHost::new(Arc::clone(&inner));
        host.remember_capabilities("sin_edit", vec![Capability::ServerLog]);

        host.execute_command(
            "sin_edit",
            ModCommand::SetNode {
                pos: V3S::new(1, 2, 3),
                content: "stone".to_owned(),
            },
        )
        .expect("la denegación no es un error del host");

        // El mapa quedó intacto (ningún bloque creado).
        assert_eq!(lock_map(&inner.map).block_count(), 0);
    }

    /// Un mod cuyo nombre no está registrado (capacidades desconocidas) se
    /// deniega por defecto (default seguro).
    #[test]
    fn host_denies_unknown_mod() {
        let inner = test_inner();
        let host = ServerHost::new(inner);
        host.execute_command(
            "fantasma",
            ModCommand::SetNode {
                pos: V3S::ZERO,
                content: "stone".to_owned(),
            },
        )
        .expect("denegado sin pánico");
    }

    /// Con la capacidad correcta, `SetNode` aplica el nodo al mapa Y difunde
    /// el frame ADDNODE por el canal del servidor.
    #[test]
    fn host_set_node_applies_and_broadcasts() {
        let inner = test_inner();
        let host = ServerHost::new(Arc::clone(&inner));
        host.remember_capabilities("editor", vec![Capability::NodeEdit]);
        let mut rx = inner.broadcast.subscribe();

        let pos = V3S::new(8, 60, 8);
        host.execute_command(
            "editor",
            ModCommand::SetNode {
                pos,
                content: "stone".to_owned(),
            },
        )
        .expect("comando con capacidad");

        // El nodo quedó en el mapa.
        let (block_pos, local) = split_node_position(pos);
        let block = lock_map(&inner.map)
            .get_block(block_pos)
            .expect("bloque creado");
        assert_eq!(
            read_block(&block)
                .get_node(local)
                .expect("coordenada")
                .content(),
            lworldgen::ID_STONE
        );
        // Y se difundió el ADDNODE.
        let frame = rx.try_recv().expect("ADDNODE difundido");
        let (cmd, payload) = lnet::decode_frame(&frame).expect("frame");
        assert_eq!(cmd, lnet::TOCLIENT_ADDNODE);
        let message: lnet::ToClientAddNode = lnet::decode_message(&payload).expect("payload");
        assert_eq!(message.pos, pos);
        assert_eq!(NodeId(message.param0), lworldgen::ID_STONE);
    }

    /// `SetNode` con contenido desconocido: denegado (mapa intacto, nada
    /// difundido) sin paniquear.
    #[test]
    fn host_set_node_rejects_unknown_content() {
        let inner = test_inner();
        let host = ServerHost::new(Arc::clone(&inner));
        host.remember_capabilities("editor", vec![Capability::NodeEdit]);
        let mut rx = inner.broadcast.subscribe();

        host.execute_command(
            "editor",
            ModCommand::SetNode {
                pos: V3S::ZERO,
                content: "contenido_fantasma".to_owned(),
            },
        )
        .expect("denegado sin pánico");
        assert_eq!(lock_map(&inner.map).block_count(), 0);
        assert!(rx.try_recv().is_err(), "nada difundido");
    }

    /// `ScheduleTimer` con capacidad `timers` programa en el registro de
    /// node timers del servidor.
    #[test]
    fn host_schedule_timer_adds_node_timer() {
        let inner = test_inner();
        let host = ServerHost::new(Arc::clone(&inner));
        host.remember_capabilities("timerito", vec![Capability::Timers]);

        host.execute_command(
            "timerito",
            ModCommand::ScheduleTimer {
                pos: V3S::new(1, 1, 1),
                delay: 2.0,
            },
        )
        .expect("comando con capacidad");
        assert_eq!(lock_timers(&inner.timers).len(), 1);
    }

    /// Consulta `GetTime`: el reloj de mundo de `NodeTimers`.
    #[test]
    fn host_query_get_time_reads_world_clock() {
        let inner = test_inner();
        let host = ServerHost::new(Arc::clone(&inner));
        lock_timers(&inner.timers)
            .advance(1.5)
            .expect("delta válido");
        assert_eq!(
            host.query("cualquiera", &ModQuery::GetTime),
            ModQueryResult::Time(1.5)
        );
    }

    /// Consulta `GetNode`: nombre del contenido en el mapa; `NotFound` si el
    /// bloque no existe o el nodo es IGNORE.
    #[test]
    fn host_query_get_node_reads_map() {
        let inner = test_inner();
        let host = ServerHost::new(Arc::clone(&inner));

        // Bloque inexistente → NotFound.
        assert_eq!(
            host.query(
                "lector",
                &ModQuery::GetNode {
                    pos: V3S::new(9, 9, 9)
                }
            ),
            ModQueryResult::NotFound
        );

        // Bloque con piedra en (0,0,0) → el nombre sale del registro.
        let block = {
            let mut map = lock_map(&inner.map);
            map.get_or_create_block(V3S::ZERO)
        };
        crate::server::write_block(&block)
            .set_node(V3S::ZERO, lmap::MapNode::new(lworldgen::ID_STONE))
            .expect("coordenada válida");
        assert_eq!(
            host.query("lector", &ModQuery::GetNode { pos: V3S::ZERO }),
            ModQueryResult::Node("stone".to_owned())
        );

        // Nodo IGNORE → NotFound.
        crate::server::write_block(&block)
            .set_node(V3S::new(1, 0, 0), lmap::MapNode::IGNORE)
            .expect("coordenada válida");
        assert_eq!(
            host.query(
                "lector",
                &ModQuery::GetNode {
                    pos: V3S::new(1, 0, 0)
                }
            ),
            ModQueryResult::NotFound
        );
    }

    /// Fase 5 (gate chat.enabled): con el flag ACTIVO, un `Chat` de mod con
    /// la capacidad se difunde como `TOCLIENT_CHAT_MESSAGE` con
    /// `sender` = nombre del mod (decisión documentada).
    #[test]
    fn host_chat_command_broadcasts_when_enabled() {
        let inner = Arc::new(Inner::new(
            ServerConfig::with_port(0).with_chat_enabled(true),
        ));
        let host = ServerHost::new(Arc::clone(&inner));
        host.remember_capabilities("altavoz", vec![Capability::Chat]);
        let mut rx = inner.broadcast.subscribe();

        host.execute_command(
            "altavoz",
            ModCommand::Chat {
                message: "hola desde el mod".to_owned(),
            },
        )
        .expect("comando con capacidad");

        let frame = rx.try_recv().expect("el chat del mod se difunde");
        let (cmd, payload) = lnet::decode_frame(&frame).expect("frame válido");
        assert_eq!(cmd, lnet::TOCLIENT_CHAT_MESSAGE);
        let message: lnet::ToClientChatMessage = lnet::decode_message(&payload).expect("payload");
        assert_eq!(message.sender, "altavoz", "sender = nombre del mod");
        assert_eq!(message.content, "hola desde el mod");
    }

    /// Fase 5 (gate chat.enabled): con el flag INACTIVO (default), el
    /// `Chat` de mod solo se loguea (comportamiento de la fase 4): nada se
    /// difunde y el comando no es un error.
    #[test]
    fn host_chat_command_disabled_flag_only_logs() {
        let inner = Arc::new(Inner::new(ServerConfig::with_port(0))); // chat off
        let host = ServerHost::new(Arc::clone(&inner));
        host.remember_capabilities("altavoz", vec![Capability::Chat]);
        let mut rx = inner.broadcast.subscribe();

        host.execute_command(
            "altavoz",
            ModCommand::Chat {
                message: "hola".to_owned(),
            },
        )
        .expect("logueado sin error");
        assert!(
            rx.try_recv().is_err(),
            "con chat.enabled = false no debe difundirse nada"
        );
    }

    /// Fase 6: [`build_runtime`] honra `mods.runtime` ("wasm" →
    /// [`WasmRuntime`], "luau" → [`LuauRuntime`]) y un valor desconocido
    /// degrada a "luau" con warn (sin pánico). El backend en uso lo reporta
    /// [`ModRegistry::runtime_name`].
    #[test]
    fn runtime_selection_honors_config_and_falls_back() {
        let inner = Arc::new(Inner::new(
            ServerConfig::with_port(0).with_mod_runtime("wasm"),
        ));
        let host = ServerHost::new(Arc::clone(&inner));
        let registry = ModRegistry::new(
            build_runtime(&inner.config.mod_runtime),
            Arc::clone(&host) as Arc<dyn ModHostAccess>,
            "/tmp/lserver-test-runtime-selection",
        );
        assert_eq!(registry.runtime_name(), "wasm");

        // Valor desconocido → fallback "luau" (logueado, sin pánico).
        let inner = Arc::new(Inner::new(
            ServerConfig::with_port(0).with_mod_runtime("perl"),
        ));
        let host = ServerHost::new(Arc::clone(&inner));
        let registry = ModRegistry::new(
            build_runtime(&inner.config.mod_runtime),
            Arc::clone(&host) as Arc<dyn ModHostAccess>,
            "/tmp/lserver-test-runtime-selection",
        );
        assert_eq!(registry.runtime_name(), "luau");
    }

    /// Fase 6: con runtime "wasm", un mod con scripts de texto
    /// (`.lua`/`.luau`) hace fallar SU carga con un error CLARO de `lmods`
    /// y [`ModRegistry::load_all`] lo loguea y salta SIN tumbar el servidor
    /// (política de aislamiento de `lmods`: WasmRuntime rechaza scripts de
    /// texto con `Error::Wasm`; el registro continúa con los demás —
    /// verificado en `crates/lmods/src/registry.rs` y `wasm.rs`).
    #[test]
    fn wasm_runtime_skips_text_mods_without_crashing() {
        let dir =
            std::env::temp_dir().join(format!("lserver-wasm-text-mod-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("textito")).expect("crear dir del mod");
        std::fs::write(
            dir.join("textito/mod.toml"),
            "name = \"textito\"\nscripts = [\"init.luau\"]",
        )
        .expect("escribir manifest");
        std::fs::write(dir.join("textito/init.luau"), "return {}").expect("escribir script");

        let inner = test_inner();
        let host = ServerHost::new(Arc::clone(&inner));
        let mut registry = ModRegistry::new(
            build_runtime("wasm"),
            Arc::clone(&host) as Arc<dyn ModHostAccess>,
            dir.clone(),
        );

        // Carga directa: error CLARO de lmods (no pánico) y el mod NO queda.
        let err = registry
            .load("textito")
            .expect_err("un mod de texto con runtime wasm debe fallar");
        assert!(matches!(err, lmods::Error::Wasm { .. }), "err = {err}");
        assert!(!registry.contains("textito"));

        // load_all: loguea y salta el mod incompatible; el barrido NO falla
        // (el servidor seguiría con los mods que sí cargaran).
        let loaded = registry
            .load_all()
            .expect("load_all no falla por mods incompatibles con el runtime");
        assert_eq!(loaded, 0);
        assert!(registry.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// El hilo dedicado de mods completo con un mod Luau real: `on_init`
    /// encola `schedule_timer`, el hilo lo ejecuta contra los node timers;
    /// después un `ModTask::Timer` dispara `on_timer`, que encola `set_node`,
    /// y el nodo queda en el mapa + difundido.
    #[test]
    fn mod_thread_lifecycle_with_real_luau_mod() {
        let dir = std::env::temp_dir().join(format!("lserver-mods-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("timerito")).expect("crear dir del mod");
        std::fs::write(
            dir.join("timerito/mod.toml"),
            "name = \"timerito\"\ncapabilities = [\"node_edit\", \"timers\", \"server_log\"]\nscripts = [\"init.luau\"]",
        )
        .expect("escribir manifest");
        std::fs::write(
            dir.join("timerito/init.luau"),
            r#"
return {
    on_init = function()
        host.command("log", "timerito listo")
        host.command("schedule_timer", 3, 4, 5, 0.5)
    end,
    on_timer = function(x, y, z)
        host.command("set_node", x, y, z, "stone")
    end,
}
"#,
        )
        .expect("escribir script");

        let inner = test_inner();
        // Sin watcher (el test controla los eventos a mano).
        let (tx, rx) = mpsc::channel();
        let host = ServerHost::new(Arc::clone(&inner));
        let cleanup_dir = dir.clone();
        let handle_thread = std::thread::spawn({
            let host = Arc::clone(&host);
            move || mod_thread_loop(host, dir, rx, None)
        });

        // El hilo carga el mod y ejecuta el schedule_timer de on_init.
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while lock_timers(&inner.timers).is_empty() {
            assert!(
                std::time::Instant::now() < deadline,
                "el schedule_timer de on_init nunca llegó a los node timers"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(lock_timers(&inner.timers).len(), 1);

        // Suscripción a la difusión ANTES de disparar el timer: así el
        // frame del set_node de on_timer llega seguro (sin carrera de
        // subscribe-vs-send).
        let pos = V3S::new(3, 4, 5);
        let mut rx_broadcast = inner.broadcast.subscribe();
        tx.send(ModTask::Timer { pos }).expect("tarea enviada");

        // on_timer encola set_node → el hilo lo aplica y difunde. El test
        // es un `#[test]` normal (no async), así que sondea con try_recv.
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let frame = loop {
            match rx_broadcast.try_recv() {
                Ok(frame) => break frame,
                Err(_) => {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "el set_node de on_timer nunca se difundió"
                    );
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        };
        let (cmd, payload) = lnet::decode_frame(&frame).expect("frame");
        assert_eq!(cmd, lnet::TOCLIENT_ADDNODE);
        let message: lnet::ToClientAddNode = lnet::decode_message(&payload).expect("payload");
        assert_eq!(message.pos, pos);
        assert_eq!(NodeId(message.param0), lworldgen::ID_STONE);
        // Y el nodo quedó aplicado en el mapa del servidor.
        let (block_pos, local) = split_node_position(pos);
        let block = lock_map(&inner.map)
            .get_block(block_pos)
            .expect("bloque creado por el mod");
        assert_eq!(
            read_block(&block)
                .get_node(local)
                .expect("coordenada")
                .content(),
            lworldgen::ID_STONE
        );

        // Parada coordinada: Shutdown despacha on_shutdown y el hilo muere.
        drop(rx_broadcast);
        tx.send(ModTask::Shutdown).expect("shutdown enviado");
        handle_thread.join().expect("el hilo no debe paniquear");
        let _ = std::fs::remove_dir_all(&cleanup_dir);
    }

    /// Puente de gameplay: la lista que viaja por nombre se resuelve contra
    /// `main`/`craft`; `"craftresult"` (lo gestiona el crafteo) y nombres
    /// desconocidos se deniegan con log (el inventario no cambia).
    #[test]
    fn gameplay_commands_validate_the_list_name() {
        let inner = test_inner();
        let host = ServerHost::new(Arc::clone(&inner));
        host.remember_capabilities(
            "inventariante",
            vec![Capability::Inventory, Capability::Craft],
        );

        // Lista válida: el ítem entra en el main.
        host.execute_command(
            "inventariante",
            ModCommand::InventoryAdd {
                player: "alice".to_owned(),
                item: "default:dirt".to_owned(),
                count: 3,
                list: "main".to_owned(),
                slot: None,
            },
        )
        .expect("comando con capacidad");
        assert_eq!(
            gameplay::inventory_snapshot(&inner, "alice").count_total("default:dirt"),
            3
        );

        // "craftresult" denegado (lo gestiona el crafteo).
        host.execute_command(
            "inventariante",
            ModCommand::InventoryAdd {
                player: "alice".to_owned(),
                item: "default:dirt".to_owned(),
                count: 1,
                list: "craftresult".to_owned(),
                slot: None,
            },
        )
        .expect("denegado sin pánico");
        // Lista desconocida: denegada.
        host.execute_command(
            "inventariante",
            ModCommand::InventoryRemove {
                player: "alice".to_owned(),
                item: "default:dirt".to_owned(),
                count: 1,
                list: "hand".to_owned(),
            },
        )
        .expect("denegado sin pánico");
        assert_eq!(
            gameplay::inventory_snapshot(&inner, "alice").count_total("default:dirt"),
            3,
            "las denegaciones no mutaron el inventario"
        );

        // La consulta get_inventory responde el listado (jugador conocido).
        assert_eq!(
            host.query(
                "inventariante",
                &ModQuery::GetInventory {
                    player: "alice".to_owned()
                }
            ),
            ModQueryResult::Inventory(vec![("default:dirt".to_owned(), 3)])
        );
        // Jugador sin inventario: listado vacío (la consulta no lo crea).
        assert_eq!(
            host.query(
                "inventariante",
                &ModQuery::GetInventory {
                    player: "fantasma".to_owned()
                }
            ),
            ModQueryResult::Inventory(vec![])
        );
    }
}
