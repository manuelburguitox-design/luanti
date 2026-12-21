//! Tipos de la API de mods: comandos, consultas, resultados y eventos.
//!
//! Contrato central de `lmods`: **Luau solo da órdenes y Rust las ejecuta**.
//! Los scripts encolan [`ModCommand`]s (órdenes de escritura) que el servidor
//! drena y ejecuta FUERA del VM en el tick; las lecturas son [`ModQuery`]s
//! síncronas con comprobación de capacidades. El contenido de los nodos viaja
//! por NOMBRE (`String`); el host lo resuelve a `NodeId` con su registro.

use lcore::{V3F, V3S};
use serde::{Deserialize, Serialize};

use crate::manifest::Capability;

// Capa Visual 2 (fase 7): tipos de texturas, modelos, partículas, UI y cámaras
pub use lcamera::{
    CameraId, CameraKeyframe, CameraMode, CameraSequence, CameraState, ProjectionDef,
};
pub use lmodels::{AnimId, AnimSequence, BoneDef, BoneFrame, ModelDef, ModelFormat, ModelId};
pub use lparticles::{
    EmitterDef, EmitterId, EmitterType, ParticlePack, ParticlePackId, ParticleProps,
    ParticleVariance,
};
pub use ltextures::{
    FilterMode, MaterialDef, PixelFormat, TextureEntry, TextureId, TexturePack, TexturePackId,
    TextureSize, WrapMode,
};
pub use luiform::{
    FormDef, FormId, UiColor, UiElementDef, UiElementId, UiElementType, UiEvent as UiFormEvent,
    UiRect,
};

/// Orden de escritura que un script encola para que Rust la ejecute.
///
/// Los comandos NUNCA se ejecutan dentro del VM: el runtime los encola
/// ([`ModInstance::drain_commands`](crate::runtime::ModInstance::drain_commands))
/// y el servidor los valida y aplica en el tick llamando a
/// [`ModHostAccess::execute_command`](crate::runtime::ModHostAccess::execute_command).
/// Cada comando exige una [`Capability`]; sin ella se deniega y se loguea.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ModCommand {
    /// Coloca/reemplaza el contenido en una posición.
    ///
    /// `content` es el NOMBRE del contenido (p. ej. `"stone"`); el host lo
    /// resuelve contra su registro de contenidos.
    SetNode {
        /// Posición del nodo a modificar.
        pos: V3S,
        /// Nombre del contenido a colocar.
        content: String,
    },
    /// Difunde un mensaje de chat a los jugadores.
    Chat {
        /// Texto del mensaje.
        message: String,
    },
    /// Escribe en el log del servidor.
    Log {
        /// Texto a loguear.
        message: String,
    },
    /// Programa un node timer en una posición (ver `lmap::NodeTimers`).
    ScheduleTimer {
        /// Posición asociada al timer.
        pos: V3S,
        /// Retardo en segundos; debe ser finito y positivo.
        delay: f32,
    },
    /// Añade ítems al inventario de un jugador (puente de gameplay: lo
    /// consume el servidor, `lserver::inventory`).
    ///
    /// La lista viaja por NOMBRE (mismo patrón que el `content` de
    /// [`SetNode`](Self::SetNode)): el host la resuelve y solo acepta
    /// `"main"` y `"craft"` (`"craftresult"` lo gestiona el crafteo). Con
    /// `slot` se coloca en el slot CONCRETO (llenar el grid de crafteo un
    /// ítem por celda); sin él, colocación automática con apilado. Lo que
    /// no cabe se descarta (el host lo loguea).
    InventoryAdd {
        /// Nombre del jugador dueño del inventario (lo crea el host lazy).
        player: String,
        /// Nombre del ítem (p. ej. `"default:wood"`).
        item: String,
        /// Cantidad a añadir (≥ 1).
        count: u16,
        /// Lista destino por nombre: `"main"` o `"craft"`.
        list: String,
        /// Slot concreto dentro de la lista (`None` = colocación automática).
        slot: Option<u16>,
    },
    /// Quita ítems del inventario de un jugador (puente de gameplay).
    ///
    /// Operación atómica en el host: si no hay suficiente, no se quita nada
    /// (la denegación se loguea; el mod sigue vivo). La lista viaja por
    /// NOMBRE (ver [`InventoryAdd`](Self::InventoryAdd)).
    InventoryRemove {
        /// Nombre del jugador dueño del inventario.
        player: String,
        /// Nombre del ítem a quitar.
        item: String,
        /// Cantidad a quitar (≥ 1).
        count: u16,
        /// Lista origen por nombre: `"main"` o `"craft"`.
        list: String,
    },
    /// Solicita el crafteo del grid de un jugador (puente de gameplay: lo
    /// consume el servidor, `lserver::crafting`).
    ///
    /// Si el grid casa una receta registrada, se consume 1 de cada celda no
    /// vacía y el resultado se coloca en el slot `craftresult` del
    /// inventario (semántica upstream verificada); si no casa (o el slot de
    /// resultado está bloqueado), no ocurre nada y el host lo loguea.
    Craft {
        /// Nombre del jugador cuyo grid de crafteo se resuelve.
        player: String,
    },
    // -- Ola A3: física y entidades (host: lserver / landroid contra lphys) --
    /// Ajusta los parámetros de física de un jugador o entidad (ola A3).
    ///
    /// `target` es el nombre del jugador o de la entidad. Los campos son el
    /// OVERRIDE COMPLETO (no parciales): el host los aplica al [`Body`] de
    /// `lphys` de ese target. Para preservar un valor, el mod lo lee antes
    /// con [`ModQuery::GetEntity`] y lo re-escribe. `gravity` en bloques/seg²
    /// (positivo = hacia abajo; 0 = flotante; negativo = "lluvia hacia
    /// arriba"), `jump`/`speed` en bloques/segundo, `flying` activa el vuelo
    /// (sin gravedad, movimiento 3D). Capability: [`Capability::Physics`].
    SetPhysics {
        /// Nombre del jugador o entidad objetivo.
        target: String,
        /// Gravedad (bloques/seg², + hacia abajo).
        gravity: f32,
        /// Velocidad de salto (bloques/segundo).
        jump: f32,
        /// Velocidad de caminhada (bloques/segundo).
        speed: f32,
        /// ¿Vuelo (sin gravedad, 3D directo)?
        flying: bool,
    },
    /// Spawnnea una entidad nombrada (ola A3).
    ///
    /// `name` es el identificador único que el mod usa para referenciarla
    /// (otras órdenes/consultas la buscan por este nombre); `kind` es una
    /// etiqueta libre del host/gameplay (p. ej. `"mobs:stone_golem"`) que el
    /// host puede usar para dar forma/comportamiento por defecto. La entidad
    /// nace con el cuerpo físico estándar del host (vida máxima, en el suelo
    /// tras caer). Si `name` ya existe, el host lo deniega y lo loguea.
    /// Capability: [`Capability::Entities`].
    SpawnEntity {
        /// Identificador único de la entidad (lo elige el mod).
        name: String,
        /// Etiqueta de tipo (la interpreta el host; libre).
        kind: String,
        /// Posición de spawn (coordenadas de bloque; el host coloca los pies).
        pos: V3S,
    },
    /// Elimina una entidad (ola A3). Capability: [`Capability::Entities`].
    RemoveEntity {
        /// Nombre de la entidad a eliminar.
        name: String,
    },
    /// Teletransporta una entidad a una posición (ola A3). Capability:
    /// [`Capability::Entities`].
    TeleportEntity {
        /// Nombre de la entidad.
        name: String,
        /// Posición destino (los pies).
        pos: V3S,
    },
    /// Fija la velocidad de una entidad (ola A3, impulso directo). Capability:
    /// [`Capability::Entities`].
    SetEntityVelocity {
        /// Nombre de la entidad.
        name: String,
        /// Velocidad X (bloques/segundo).
        vx: f32,
        /// Velocidad Y (bloques/segundo; + arriba).
        vy: f32,
        /// Velocidad Z (bloques/segundo).
        vz: f32,
    },
    /// Aplica daño a una entidad (ola A3). Dispara el evento
    /// [`ModEvent::EntityDamage`] a los mods con capacidad `entities`.
    /// Capability: [`Capability::Entities`].
    DamageEntity {
        /// Nombre de la entidad.
        name: String,
        /// Punto de vida a quitar (satura a 0; a 0 la entidad "muere" —el
        /// host decide si la elimina o la deja inertes, subset documentado).
        amount: u16,
    },
    // -- Ola A3: engine hooks (capacidad peligrosa, gated por consentimiento) --
    /// Registra un hook de motor: el host invocará al mod en el punto de
    /// integración del subsistema dado (ola A3). El mod responde encolando
    /// comandos (p. ej. `set_physics`, `set_entity_velocity`) para controlar
    /// o sustituir el comportamiento del motor. Capability:
    /// [`Capability::EngineHooks`] (peligrosa: requiere consentimiento
    /// explícito del usuario/servidor).
    RegisterEngineHook {
        /// Subsistema del motor: "physics", "movement", "ai", "render",
        /// "camera", "particles", "audio", "input".
        subsystem: String,
        /// Nombre del hook dentro del subsistema (p. ej. "on_step" para
        /// física, "on_frame" para render).
        hook: String,
    },
    // -- Ola A4: Capa visual 2 (capacidad peligrosa: requiere consentimiento explícito) --
    /// Registra un paquete de texturas y materiales. Capability: [`Capability::TexturePacks`].
    SetTexturePack {
        /// Paquete de texturas completo (entradas + materiales).
        pack: TexturePack,
    },
    /// Registra un modelo 3D con sus animaciones. Capability: [`Capability::Models`].
    SetModel {
        /// Definición del modelo 3D.
        model: ModelDef,
    },
    /// Registra un pack de partículas. Capability: [`Capability::Particles`].
    SetParticlePack {
        /// Pack de partículas con definiciones de emisores.
        pack: ParticlePack,
    },
    /// Registra un formulario de UI (formspec). Capability: [`Capability::Ui`].
    SetUiForm {
        /// Definición del formulario de UI.
        form: FormDef,
    },
    /// Crea una cámara para un jugador. Capability: [`Capability::Camera`].
    CreateCamera {
        /// ID único de la cámara.
        id: CameraId,
        /// Modo de cámara (1ª persona, 3ª, libre, cinemática).
        mode: CameraMode,
        /// Configuración de proyección (FOV, near, far, aspect).
        projection: ProjectionDef,
    },
    /// Actualiza posición y rotación de una cámara. Capability: [`Capability::Camera`].
    UpdateCamera {
        /// ID de la cámara.
        id: CameraId,
        /// Nueva posición (X, Y, Z en bloques).
        position: V3F,
        /// Nueva rotación (cuaternión w, x, y, z).
        rotation: [f32; 4],
    },
    /// Vincula una cámara a una entidad (3ª persona, seguir jugador). Capability: [`Capability::Camera`].
    BindCameraToEntity {
        /// ID de la cámara.
        id: CameraId,
        /// Nombre de la entidad objetivo.
        entity: String,
        /// Distancia de la cámara a la entidad.
        distance: f32,
    },
    /// Registra una secuencia cinemática (keyframes) que luego se inicia con
    /// [`StartCameraSequence`](Self::StartCameraSequence). Capability:
    /// [`Capability::Camera`].
    RegisterCameraSequence {
        /// Secuencia cinemática completa (nombre, duración y keyframes).
        sequence: CameraSequence,
    },
    /// Inicia una secuencia cinemática en una cámara. Capability: [`Capability::Camera`].
    StartCameraSequence {
        /// ID de la cámara.
        id: CameraId,
        /// Nombre de la secuencia registrada.
        sequence_name: String,
    },
    /// Crea un emisor de partículas activo. Capability: [`Capability::Particles`].
    SpawnEmitter {
        /// Definición del emisor.
        def: EmitterDef,
    },
    /// Elimina un emisor de partículas activo. Capability: [`Capability::Particles`].
    RemoveEmitter {
        /// ID del emisor a eliminar.
        id: EmitterId,
    },
    /// Abre un formulario de UI para un jugador. Capability: [`Capability::Ui`].
    OpenForm {
        /// ID del formulario.
        form_id: FormId,
        /// Nombre del jugador.
        player: String,
    },
    /// Cierra un formulario de UI para un jugador. Capability: [`Capability::Ui`].
    CloseForm {
        /// ID del formulario.
        form_id: FormId,
        /// Nombre del jugador.
        player: String,
    },
    // -- Fase 13: metadatos de nodo y clima --
    /// Escribe un campo de metadatos de nodo (dueño, infotexto, inventario
    /// serializado…). El valor viaja como String; el host lo guarda en
    /// [`lmap::Map::set_metadata`]. Capability: [`Capability::NodeMetadata`].
    SetNodeMetadata {
        /// Posición del nodo.
        pos: V3S,
        /// Clave del metadato (p. ej. `"owner"`, `"infotext"`).
        key: String,
        /// Valor del metadato.
        value: String,
    },
    /// Elimina un campo de metadatos de nodo. Capability:
    /// [`Capability::NodeMetadata`].
    RemoveNodeMetadata {
        /// Posición del nodo.
        pos: V3S,
        /// Clave del metadato a eliminar.
        key: String,
    },
    /// Fija el clima del mundo (p. ej. `"clear"`, `"rain"`, `"snow"`).
    /// Capability: [`Capability::NodeMetadata`] (reusa la misma puerta: es
    /// estado global del mundo, no de un nodo concreto).
    SetWeather {
        /// Nombre del clima.
        weather: String,
    },
    // -- Fase 14: ítems, herramientas, armaduras, comida --
    /// Registra un ítem en el registro del servidor (nombre, tipo, stack_max,
    /// grupo, definición dedicada). Capability: [`Capability::NodeEdit`]
    /// (reusa la puerta de edición de mundo: registrar ítems afecta al mundo).
    RegisterItem {
        /// Definición del ítem a registrar.
        def: litems::ItemDef,
    },
    /// Placeholder para mantener el enum exhaustivo en hosts que no usan
    /// ítems directamente.
    _ItemPlaceholder,
}

/// Consulta síncrona de solo lectura sobre el mundo.
impl ModCommand {
    /// Capacidad que el mod necesita para ejecutar este comando.
    pub fn capability(&self) -> Capability {
        match self {
            Self::SetNode { .. } => Capability::NodeEdit,
            Self::Chat { .. } => Capability::Chat,
            Self::Log { .. } => Capability::ServerLog,
            Self::ScheduleTimer { .. } => Capability::Timers,
            Self::InventoryAdd { .. } | Self::InventoryRemove { .. } => Capability::Inventory,
            Self::Craft { .. } => Capability::Craft,
            Self::SetPhysics { .. } => Capability::Physics,
            Self::SpawnEntity { .. }
            | Self::RemoveEntity { .. }
            | Self::TeleportEntity { .. }
            | Self::SetEntityVelocity { .. }
            | Self::DamageEntity { .. } => Capability::Entities,
            Self::RegisterEngineHook { .. } => Capability::EngineHooks,
            // Ola A4: capa visual 2
            Self::SetTexturePack { .. } => Capability::TexturePacks,
            Self::SetModel { .. } => Capability::Models,
            Self::SetParticlePack { .. } => Capability::Particles,
            Self::SetUiForm { .. } => Capability::Ui,
            Self::CreateCamera { .. } => Capability::Camera,
            Self::UpdateCamera { .. } => Capability::Camera,
            Self::BindCameraToEntity { .. } => Capability::Camera,
            Self::RegisterCameraSequence { .. } => Capability::Camera,
            Self::StartCameraSequence { .. } => Capability::Camera,
            Self::SpawnEmitter { .. } => Capability::Particles,
            Self::RemoveEmitter { .. } => Capability::Particles,
            Self::OpenForm { .. } => Capability::Ui,
            Self::CloseForm { .. } => Capability::Ui,
            // Fase 13: metadatos y clima
            Self::SetNodeMetadata { .. }
            | Self::RemoveNodeMetadata { .. }
            | Self::SetWeather { .. } => Capability::NodeMetadata,
            // Fase 14: ítems
            Self::RegisterItem { .. } => Capability::NodeEdit,
            Self::_ItemPlaceholder => Capability::NodeEdit,
        }
    }
}

/// Consulta síncrona de solo lectura sobre el mundo.
impl ModCommand {
    /// Capacidad que el mod necesita para ejecutar este comando.
    ///
    /// El runtime la empareja con el comando al encolarlo
    /// (`drain_commands` devuelve `(ModCommand, Capability)`) para que el
    /// servidor pueda revalidarla antes de aplicar la orden.
    pub fn capability(&self) -> Capability {
        match self {
            Self::SetNode { .. } => Capability::NodeEdit,
            Self::Chat { .. } => Capability::Chat,
            Self::Log { .. } => Capability::ServerLog,
            Self::ScheduleTimer { .. } => Capability::Timers,
            Self::InventoryAdd { .. } | Self::InventoryRemove { .. } => Capability::Inventory,
            Self::Craft { .. } => Capability::Craft,
            Self::SetPhysics { .. } => Capability::Physics,
            Self::SpawnEntity { .. }
            | Self::RemoveEntity { .. }
            | Self::TeleportEntity { .. }
            | Self::SetEntityVelocity { .. }
            | Self::DamageEntity { .. } => Capability::Entities,
            Self::RegisterEngineHook { .. } => Capability::EngineHooks,
            // Ola A4: capa visual 2
            Self::SetTexturePack { .. } => Capability::TexturePacks,
            Self::SetModel { .. } => Capability::Models,
            Self::SetParticlePack { .. } => Capability::Particles,
            Self::SetUiForm { .. } => Capability::Ui,
            Self::CreateCamera { .. } => Capability::Camera,
            Self::UpdateCamera { .. } => Capability::Camera,
            Self::BindCameraToEntity { .. } => Capability::Camera,
            Self::RegisterCameraSequence { .. } => Capability::Camera,
            Self::StartCameraSequence { .. } => Capability::Camera,
            Self::SpawnEmitter { .. } => Capability::Particles,
            Self::RemoveEmitter { .. } => Capability::Particles,
            Self::OpenForm { .. } => Capability::Ui,
            Self::CloseForm { .. } => Capability::Ui,
        }
    }
}

/// Consulta síncrona de solo lectura sobre el mundo.
///
/// A diferencia de los comandos, las consultas se responden al momento
/// (vía [`ModHostAccess::query`](crate::runtime::ModHostAccess::query)) con
/// comprobación de capacidad: un mod sin la capacidad requerida obtiene
/// [`ModQueryResult::Denied`] y el intento se loguea.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ModQuery {
    /// Lee el nombre del contenido en una posición.
    GetNode {
        /// Posición consultada.
        pos: V3S,
    },
    /// Lee el tiempo de mundo en segundos (el reloj de `lmap::NodeTimers`).
    GetTime,
    /// Lee el inventario de un jugador (puente de gameplay: lo responde el
    /// servidor, `lserver::inventory`).
    ///
    /// Devuelve los stacks NO vacíos de las listas `main`, `craft` y
    /// `craftresult` en ese orden canónico (dentro de cada lista, por índice
    /// ascendente). Un jugador sin inventario creado devuelve un listado
    /// vacío (la consulta NO crea inventarios).
    GetInventory {
        /// Nombre del jugador consultado.
        player: String,
    },
    /// Lee el estado de una entidad nombrada (ola A3): posición, velocidad,
    /// vida y contacto con el suelo. `NotFound` si no existe. Capability:
    /// [`Capability::Entities`].
    GetEntity {
        /// Nombre de la entidad.
        name: String,
    },
    // -- Fase 13: metadatos de nodo y clima --
    /// Lee un campo de metadatos de nodo (dueño, infotexto…). Capability:
    /// [`Capability::NodeMetadata`].
    GetNodeMetadata {
        /// Posición del nodo.
        pos: V3S,
        /// Clave del metadato.
        key: String,
    },
    /// Lee el clima actual del mundo. No requiere capacidad (información
    /// pública).
    GetWeather,
    // -- Fase 14: ítems --
    /// Lee la definición de un ítem por nombre. No requiere capacidad.
    GetItem {
        /// Nombre del ítem consultado.
        name: String,
    },
}

impl ModQuery {
    /// Capacidad requerida por la consulta, si alguna.
    ///
    /// `GetNode` requiere [`Capability::NodeRead`]; `GetTime` es información
    /// pública del reloj y no requiere capacidad; `GetInventory` requiere
    /// [`Capability::Inventory`]; `GetEntity` requiere [`Capability::Entities`];
    /// `GetNodeMetadata` requiere [`Capability::NodeMetadata`]; `GetWeather`
    /// es pública; `GetItem` es pública.
    pub fn capability(&self) -> Option<Capability> {
        match self {
            Self::GetNode { .. } => Some(Capability::NodeRead),
            Self::GetTime => None,
            Self::GetInventory { .. } => Some(Capability::Inventory),
            Self::GetEntity { .. } => Some(Capability::Entities),
            Self::GetNodeMetadata { .. } => Some(Capability::NodeMetadata),
            Self::GetWeather => None,
            Self::GetItem { .. } => None,
        }
    }
}

/// Snapshot de solo lectura del estado de una entidad (ola A3). Lo devuelve
/// [`ModQuery::GetEntity`] y lo consume el script (el backend Luau lo entrega
/// como una tabla con estos campos).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EntityState {
    /// Identificador de la entidad.
    pub name: String,
    /// Etiqueta de tipo (la dio el host al spawnear).
    pub kind: String,
    /// Posición de los pies (coordenadas de bloque).
    pub pos: V3S,
    /// Velocidad (bloques/segundo).
    pub vel: V3F,
    /// Vida actual.
    pub health: u16,
    /// ¿Apoyada en el suelo?
    pub on_ground: bool,
}

/// Resultado de una [`ModQuery`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ModQueryResult {
    /// Nombre del contenido en la posición consultada.
    Node(String),
    /// No existe nada en la posición consultada.
    NotFound,
    /// Tiempo de mundo en segundos.
    Time(f32),
    /// Stacks no vacíos del inventario de un jugador (resultado de
    /// [`ModQuery::GetInventory`], puente de gameplay): pares
    /// `(item, count)` en orden main → craft → craftresult. El backend
    /// Luau lo entrega al script como una tabla de `{item, count}`; el ABI
    /// WASM aún no expone esta consulta (diferida, documentada en
    /// [`wasm::abi`](crate::wasm::abi)).
    Inventory(Vec<(String, u16)>),
    /// Estado de una entidad (resultado de [`ModQuery::GetEntity`], ola A3):
    /// posición, velocidad, vida y contacto con el suelo.
    Entity(Box<EntityState>),
    /// Valor de un campo de metadatos de nodo (resultado de
    /// [`ModQuery::GetNodeMetadata`], Fase 13): `None` si la clave no existe.
    NodeMetadata(Option<String>),
    /// Clima actual del mundo (resultado de [`ModQuery::GetWeather`], Fase 13).
    Weather(String),
    /// Definición de un ítem (resultado de [`ModQuery::GetItem`], Fase 14).
    Item(Box<litems::ItemDef>),
    /// Drop de un nodo (resultado de consulta de drop, Fase 14): `None` si el
    /// nodo no suelta nada.
    ItemDrop(Option<litems::NodeDrop>),
    /// El mod no tiene la capacidad requerida por la consulta.
    ///
    /// Se loguea; el script que consultó vía `host.query` recibe `nil`.
    Denied(Capability),
}

/// Evento de ciclo de vida que Rust despacha a los scripts.
///
/// Convención Luau: el chunk de un script puede devolver una tabla con
/// handlers opcionales `on_init`, `on_shutdown`, `on_reload` y `on_timer`;
/// [`ModInstance::dispatch_event`](crate::runtime::ModInstance::dispatch_event)
/// los invoca si existen. `on_timer` recibe la posición como tres enteros
/// `(x, y, z)`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ModEvent {
    /// El mod se ha cargado (o recargado): inicializar.
    Init,
    /// El mod va a descargarse: limpiar (best effort).
    Shutdown,
    /// Los scripts del mod fueron reemplazados (hot reload).
    Reload,
    /// Un node timer disparó en la posición dada.
    Timer {
        /// Posición del nodo cuyo timer expiró.
        pos: V3S,
    },
    /// Se ha generado un bloque (ola A2b): el mod puede decorarlo encolando
    /// comandos `SetNode` (con capacidad `NodeEdit`). Handler Luau:
    /// `on_generate(x, y, z)` (posición de BLOQUE).
    Generate {
        /// Posición de bloque generada (coordenadas de bloque).
        pos: V3S,
    },
    /// Un jugador colocó/cavó un nodo (ola A2b). Handler Luau:
    /// `on_node_change(x, y, z, old, new, player)`.
    NodeChange {
        /// Posición mundial del nodo cambiado.
        pos: V3S,
        /// Id de contenido anterior.
        old: u16,
        /// Id de contenido nuevo.
        new: u16,
        /// Nombre del jugador autor del cambio.
        player: String,
    },
    /// Tick de una entidad (ola A3): el host la simuló (física de `lphys`) y
    /// avisa a los mods con capacidad `entities` para que su IA decida.
    /// Handler Luau: `on_entity_tick(name, x, y, z, on_ground, health)`. El
    /// mod puede leer más estado con [`ModQuery::GetEntity`] y actuar con
    /// comandos (velocidad, daño, teletransporte…).
    EntityTick {
        /// Nombre de la entidad.
        name: String,
        /// Posición de los pies.
        pos: V3S,
        /// ¿Apoyada en el suelo?
        on_ground: bool,
        /// Vida actual.
        health: u16,
    },
    /// Una entidad recibió daño (ola A3). Handler Luau:
    /// `on_damage(name, amount, health)`. Capability: `entities`.
    EntityDamage {
        /// Nombre de la entidad dañada.
        name: String,
        /// Punto de vida quitado.
        amount: u16,
        /// Vida restante tras el daño.
        health: u16,
    },
    /// Hook de motor (ola A3): el host lo dispara en el punto de integración
    /// de un subsistema (física, movimiento, IA, render…). El mod lo recibe
    /// si declara `engine_hooks` (capacidad peligrosa, gated por
    /// consentimiento) y puede responder encolando comandos
    /// (`set_physics`, `set_entity_velocity`, …) para controlar o sustituir
    /// el comportamiento del motor. Handler Luau:
    /// `on_engine_hook(subsystem, hook, target)`. Capability: `engine_hooks`.
    EngineHook {
        /// Subsistema del motor: "physics", "movement", "ai", "render",
        /// "camera", "particles", "audio", "input".
        subsystem: String,
        /// Nombre del hook dentro del subsistema (p. ej. "on_step").
        hook: String,
        /// Entidad objetivo del hook (None para hooks globales del subsistema).
        target: Option<String>,
    },
    // -- Ola A4: eventos de capa visual 2 --
    /// Un paquete de texturas se cargó exitosamente. Capability: [`Capability::TexturePacks`].
    TextureLoaded {
        /// ID del paquete de texturas.
        pack: TexturePackId,
    },
    /// Un modelo 3D se cargó exitosamente. Capability: [`Capability::Models`].
    ModelLoaded {
        /// ID del modelo.
        id: ModelId,
    },
    /// Un emisor de partículas emitió una partícula. Capability: [`Capability::Particles`].
    ParticleEmitted {
        /// ID del emisor.
        id: EmitterId,
    },
    /// Un elemento de UI fue activado por el jugador. Capability: [`Capability::Ui`].
    FormEvent {
        /// ID del formulario.
        form_id: FormId,
        /// ID del elemento de UI activado.
        element: UiElementId,
    },
    /// La cámara se movió o cambió de estado. Capability: [`Capability::Camera`].
    CameraMoved {
        /// ID de la cámara.
        id: CameraId,
    },
    // -- Fase 13: metadatos de nodo y clima --
    /// Un campo de metadatos de nodo cambió (dueño, infotexto…). Handler Luau:
    /// `on_node_metadata_change(pos, key, old_value, new_value, player)`.
    /// Capability: [`Capability::NodeMetadata`].
    NodeMetadataChange {
        /// Posición del nodo.
        pos: V3S,
        /// Clave del metadato cambiado.
        key: String,
        /// Valor anterior (None si no existía).
        old_value: Option<String>,
        /// Valor nuevo (None si se eliminó).
        new_value: Option<String>,
        /// Nombre del jugador autor del cambio.
        player: String,
    },
    /// El clima del mundo cambió. Handler Luau: `on_weather_change(weather)`.
    /// No requiere capacidad (evento público).
    WeatherChange {
        /// Nuevo nombre del clima (p. ej. `"clear"`, `"rain"`).
        weather: String,
    },
}

impl ModEvent {
    /// Nombre estable del evento (para logs y mensajes de error).
    pub fn name(&self) -> &'static str {
        match self {
            Self::Init => "Init",
            Self::Shutdown => "Shutdown",
            Self::Reload => "Reload",
            Self::Timer { .. } => "Timer",
            Self::Generate { .. } => "Generate",
            Self::NodeChange { .. } => "NodeChange",
            Self::EntityTick { .. } => "EntityTick",
            Self::EntityDamage { .. } => "EntityDamage",
            Self::EngineHook { .. } => "EngineHook",
            // Ola A4: capa visual 2
            Self::TextureLoaded { .. } => "TextureLoaded",
            Self::ModelLoaded { .. } => "ModelLoaded",
            Self::ParticleEmitted { .. } => "ParticleEmitted",
            Self::FormEvent { .. } => "FormEvent",
            Self::CameraMoved { .. } => "CameraMoved",
            // Fase 13: metadatos y clima
            Self::NodeMetadataChange { .. } => "NodeMetadataChange",
            Self::WeatherChange { .. } => "WeatherChange",
        }
    }

    /// Capacidad que un mod debe declarar en su manifiesto para recibir
    /// este evento (ola A2b/A3).
    ///
    /// [`ModRegistry::dispatch_event`](crate::ModRegistry::dispatch_event)
    /// omite a los mods que no la declaran: `Generate` exige
    /// [`Capability::Generation`], `NodeChange` exige
    /// [`Capability::NodeEvents`], y `EntityTick`/`EntityDamage` exigen
    /// [`Capability::Entities`]. Los eventos de ciclo de vida y de timer
    /// devuelven `None` (los recibe todo el mundo; su filtrado vive en los
    /// comandos/consultas que el handler intente encolar).
    #[must_use]
    pub fn required_capability(&self) -> Option<Capability> {
        match self {
            Self::Generate { .. } => Some(Capability::Generation),
            Self::NodeChange { .. } => Some(Capability::NodeEvents),
            Self::EntityTick { .. } | Self::EntityDamage { .. } => Some(Capability::Entities),
            Self::EngineHook { .. } => Some(Capability::EngineHooks),
            // Ola A4: capa visual 2
            Self::TextureLoaded { .. } => Some(Capability::TexturePacks),
            Self::ModelLoaded { .. } => Some(Capability::Models),
            Self::ParticleEmitted { .. } => Some(Capability::Particles),
            Self::FormEvent { .. } => Some(Capability::Ui),
            Self::CameraMoved { .. } => Some(Capability::Camera),
            // Fase 13: metadatos y clima
            Self::NodeMetadataChange { .. } => Some(Capability::NodeMetadata),
            Self::WeatherChange { .. } => None,
            Self::Init | Self::Shutdown | Self::Reload | Self::Timer { .. } => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_capabilities() {
        assert_eq!(
            ModCommand::SetNode {
                pos: V3S::ZERO,
                content: "stone".into(),
            }
            .capability(),
            Capability::NodeEdit
        );
        assert_eq!(
            ModCommand::Chat {
                message: "hi".into()
            }
            .capability(),
            Capability::Chat
        );
        assert_eq!(
            ModCommand::Log {
                message: "hi".into()
            }
            .capability(),
            Capability::ServerLog
        );
        assert_eq!(
            ModCommand::ScheduleTimer {
                pos: V3S::ZERO,
                delay: 1.0,
            }
            .capability(),
            Capability::Timers
        );
        // Puente de gameplay: añadir/quitar exigen `inventory`; craftea,
        // `craft`.
        assert_eq!(
            ModCommand::InventoryAdd {
                player: "alice".into(),
                item: "default:dirt".into(),
                count: 1,
                list: "main".into(),
                slot: None,
            }
            .capability(),
            Capability::Inventory
        );
        assert_eq!(
            ModCommand::InventoryRemove {
                player: "alice".into(),
                item: "default:dirt".into(),
                count: 1,
                list: "craft".into(),
            }
            .capability(),
            Capability::Inventory
        );
        assert_eq!(
            ModCommand::Craft {
                player: "alice".into()
            }
            .capability(),
            Capability::Craft
        );
        // Ola A3: set_physics exige `physics`; el resto de entidad, `entities`.
        assert_eq!(
            ModCommand::SetPhysics {
                target: "alice".into(),
                gravity: 9.81,
                jump: 5.0,
                speed: 4.0,
                flying: false,
            }
            .capability(),
            Capability::Physics
        );
        assert_eq!(
            ModCommand::SpawnEntity {
                name: "golem".into(),
                kind: "mobs:stone".into(),
                pos: V3S::ZERO,
            }
            .capability(),
            Capability::Entities
        );
        assert_eq!(
            ModCommand::RemoveEntity {
                name: "golem".into()
            }
            .capability(),
            Capability::Entities
        );
        assert_eq!(
            ModCommand::TeleportEntity {
                name: "golem".into(),
                pos: V3S::ZERO,
            }
            .capability(),
            Capability::Entities
        );
        assert_eq!(
            ModCommand::SetEntityVelocity {
                name: "golem".into(),
                vx: 0.0,
                vy: 1.0,
                vz: 0.0,
            }
            .capability(),
            Capability::Entities
        );
        assert_eq!(
            ModCommand::DamageEntity {
                name: "golem".into(),
                amount: 3,
            }
            .capability(),
            Capability::Entities
        );
        // Ola A3: register_engine_hook exige `engine_hooks` (peligrosa).
        assert_eq!(
            ModCommand::RegisterEngineHook {
                subsystem: "physics".into(),
                hook: "on_step".into()
            }
            .capability(),
            Capability::EngineHooks
        );
        // Fase 13: metadatos de nodo y clima.
        assert_eq!(
            ModCommand::SetNodeMetadata {
                pos: V3S::ZERO,
                key: "owner".into(),
                value: "alice".into()
            }
            .capability(),
            Capability::NodeMetadata
        );
        assert_eq!(
            ModCommand::RemoveNodeMetadata {
                pos: V3S::ZERO,
                key: "owner".into()
            }
            .capability(),
            Capability::NodeMetadata
        );
        assert_eq!(
            ModCommand::SetWeather {
                weather: "rain".into()
            }
            .capability(),
            Capability::NodeMetadata
        );
    }

    #[test]
    fn query_capabilities() {
        assert_eq!(
            ModQuery::GetNode { pos: V3S::ZERO }.capability(),
            Some(Capability::NodeRead)
        );
        assert_eq!(ModQuery::GetTime.capability(), None);
        assert_eq!(
            ModQuery::GetInventory {
                player: "alice".into()
            }
            .capability(),
            Some(Capability::Inventory)
        );
        // Ola A3: get_entity exige `entities`.
        assert_eq!(
            ModQuery::GetEntity {
                name: "golem".into()
            }
            .capability(),
            Some(Capability::Entities)
        );
        // Fase 13: metadatos y clima.
        assert_eq!(
            ModQuery::GetNodeMetadata {
                pos: V3S::ZERO,
                key: "owner".into()
            }
            .capability(),
            Some(Capability::NodeMetadata)
        );
        assert_eq!(ModQuery::GetWeather.capability(), None);
    }

    #[test]
    fn event_names() {
        assert_eq!(ModEvent::Init.name(), "Init");
        assert_eq!(ModEvent::Shutdown.name(), "Shutdown");
        assert_eq!(ModEvent::Reload.name(), "Reload");
        assert_eq!(ModEvent::Timer { pos: V3S::ZERO }.name(), "Timer");
        assert_eq!(ModEvent::Generate { pos: V3S::ZERO }.name(), "Generate");
        assert_eq!(
            ModEvent::NodeChange {
                pos: V3S::ZERO,
                old: 1,
                new: 2,
                player: "alice".into(),
            }
            .name(),
            "NodeChange"
        );
        // Ola A3.
        assert_eq!(
            ModEvent::EntityTick {
                name: "golem".into(),
                pos: V3S::ZERO,
                on_ground: true,
                health: 20,
            }
            .name(),
            "EntityTick"
        );
        assert_eq!(
            ModEvent::EntityDamage {
                name: "golem".into(),
                amount: 3,
                health: 17,
            }
            .name(),
            "EntityDamage"
        );
        // Ola A3: engine hook.
        assert_eq!(
            ModEvent::EngineHook {
                subsystem: "physics".into(),
                hook: "on_step".into(),
                target: Some("golem".into()),
            }
            .name(),
            "EngineHook"
        );
        // Fase 13: metadatos y clima.
        assert_eq!(
            ModEvent::NodeMetadataChange {
                pos: V3S::ZERO,
                key: "owner".into(),
                old_value: None,
                new_value: Some("alice".into()),
                player: "bob".into(),
            }
            .name(),
            "NodeMetadataChange"
        );
        assert_eq!(
            ModEvent::WeatherChange {
                weather: "rain".into()
            }
            .name(),
            "WeatherChange"
        );
    }

    #[test]
    fn event_required_capabilities() {
        // Ola A2b: Generate/NodeChange exigen capacidad declarada; el resto
        // de eventos los recibe todo mod.
        assert_eq!(
            ModEvent::Generate { pos: V3S::ZERO }.required_capability(),
            Some(Capability::Generation)
        );
        assert_eq!(
            ModEvent::NodeChange {
                pos: V3S::ZERO,
                old: 1,
                new: 2,
                player: "alice".into(),
            }
            .required_capability(),
            Some(Capability::NodeEvents)
        );
        // Ola A3: EntityTick/EntityDamage exigen `entities`.
        assert_eq!(
            ModEvent::EntityTick {
                name: "golem".into(),
                pos: V3S::ZERO,
                on_ground: true,
                health: 20,
            }
            .required_capability(),
            Some(Capability::Entities)
        );
        assert_eq!(
            ModEvent::EntityDamage {
                name: "golem".into(),
                amount: 3,
                health: 17,
            }
            .required_capability(),
            Some(Capability::Entities)
        );
        // Ola A3: EngineHook exige `engine_hooks`.
        assert_eq!(
            ModEvent::EngineHook {
                subsystem: "physics".into(),
                hook: "on_step".into(),
                target: None,
            }
            .required_capability(),
            Some(Capability::EngineHooks)
        );
        assert_eq!(ModEvent::Init.required_capability(), None);
        assert_eq!(ModEvent::Shutdown.required_capability(), None);
        assert_eq!(ModEvent::Reload.required_capability(), None);
        assert_eq!(
            ModEvent::Timer { pos: V3S::ZERO }.required_capability(),
            None
        );
        // Fase 13: metadatos y clima.
        assert_eq!(
            ModEvent::NodeMetadataChange {
                pos: V3S::ZERO,
                key: "owner".into(),
                old_value: None,
                new_value: Some("alice".into()),
                player: "bob".into(),
            }
            .required_capability(),
            Some(Capability::NodeMetadata)
        );
        assert_eq!(
            ModEvent::WeatherChange {
                weather: "rain".into()
            }
            .required_capability(),
            None
        );
    }

    #[test]
    fn new_capabilities_round_trip() {
        for capability in [
            Capability::Generation,
            Capability::NodeEvents,
            // Ola A3: física, entidades y las peligrosas gated por
            // consentimiento.
            Capability::Physics,
            Capability::Entities,
            Capability::EngineHooks,
            Capability::RawShaders,
            // Fase 13: metadatos de nodo y clima.
            Capability::NodeMetadata,
        ] {
            assert_eq!(
                Capability::parse(capability.as_str()),
                Ok(capability),
                "round-trip de {capability}"
            );
        }
        assert_eq!(Capability::ALL.len(), 19);
        // Todas las de ALL parsean desde su nombre de cable.
        for capability in Capability::ALL {
            assert_eq!(Capability::parse(capability.as_str()), Ok(capability));
        }
    }

    #[test]
    fn dangerous_capabilities_are_flagged() {
        // Ola A4: peligrosas = engine_hooks y raw_shaders (A3) +
        // texture_packs y models (capa visual 2, activos externos).
        assert!(Capability::EngineHooks.is_dangerous());
        assert!(Capability::RawShaders.is_dangerous());
        assert!(!Capability::Physics.is_dangerous());
        assert!(!Capability::Entities.is_dangerous());
        assert!(!Capability::NodeEdit.is_dangerous());
        assert_eq!(Capability::DANGEROUS.len(), 4);
        for capability in Capability::DANGEROUS {
            assert!(capability.is_dangerous());
        }
    }

    #[test]
    fn visual_layer_command_capabilities() {
        // Ola A4: capa visual 2 requiere capacidades declaradas.
        assert_eq!(
            ModCommand::SetTexturePack {
                pack: TexturePack {
                    id: TexturePackId("test".into()),
                    entries: vec![],
                    materials: vec![],
                },
            }
            .capability(),
            Capability::TexturePacks
        );
        assert_eq!(
            ModCommand::SetModel {
                model: ModelDef {
                    id: ModelId("test".into()),
                    format: ModelFormat::Dsl,
                    data: vec![],
                    bones: vec![],
                    animations: vec![],
                    collision_box: None,
                    lods: vec![],
                },
            }
            .capability(),
            Capability::Models
        );
        assert_eq!(
            ModCommand::SetParticlePack {
                pack: ParticlePack {
                    id: ParticlePackId("test".into()),
                    emitters: vec![],
                },
            }
            .capability(),
            Capability::Particles
        );
        assert_eq!(
            ModCommand::SetUiForm {
                form: FormDef {
                    id: FormId("test".into()),
                    title: "Test".into(),
                    rect: UiRect {
                        x: 0.0,
                        y: 0.0,
                        width: 1.0,
                        height: 1.0,
                        relative: true
                    },
                    elements: vec![],
                    modal: false,
                    closable: true,
                },
            }
            .capability(),
            Capability::Ui
        );
        assert_eq!(
            ModCommand::CreateCamera {
                id: CameraId("test".into()),
                mode: CameraMode::FirstPerson,
                projection: ProjectionDef {
                    fov_deg: 75.0,
                    near: 0.1,
                    far: 1000.0,
                    aspect_ratio: 16.0 / 9.0
                },
            }
            .capability(),
            Capability::Camera
        );
        assert_eq!(
            ModCommand::SpawnEmitter {
                def: EmitterDef {
                    id: EmitterId(1),
                    emitter_type: EmitterType::Point,
                    position: Default::default(),
                    rotation: Default::default(),
                    rate: 1.0,
                    initial_props: ParticleProps {
                        position: Default::default(),
                        velocity: Default::default(),
                        color: [1.0, 1.0, 1.0, 1.0],
                        size: 1.0,
                        life_sec: 1.0,
                        max_life_sec: 1.0,
                        gravity: 0.0,
                        friction: 0.0
                    },
                    variance: Default::default(),
                    max_particles: 10,
                    attach_entity: None,
                    attach_node: None,
                }
            }
            .capability(),
            Capability::Particles
        );
        assert_eq!(
            ModCommand::RemoveEmitter { id: EmitterId(1) }.capability(),
            Capability::Particles
        );
        assert_eq!(
            ModCommand::OpenForm {
                form_id: FormId("test".into()),
                player: "alice".into()
            }
            .capability(),
            Capability::Ui
        );
        assert_eq!(
            ModCommand::CloseForm {
                form_id: FormId("test".into()),
                player: "alice".into()
            }
            .capability(),
            Capability::Ui
        );
        assert_eq!(
            ModCommand::UpdateCamera {
                id: CameraId("test".into()),
                position: V3F::ZERO,
                rotation: [1.0, 0.0, 0.0, 0.0]
            }
            .capability(),
            Capability::Camera
        );
        assert_eq!(
            ModCommand::BindCameraToEntity {
                id: CameraId("test".into()),
                entity: "e1".into(),
                distance: 3.0
            }
            .capability(),
            Capability::Camera
        );
        assert_eq!(
            ModCommand::StartCameraSequence {
                id: CameraId("test".into()),
                sequence_name: "intro".into()
            }
            .capability(),
            Capability::Camera
        );
    }

    #[test]
    fn visual_layer_event_names_and_caps() {
        assert_eq!(
            ModEvent::TextureLoaded {
                pack: TexturePackId("test".into())
            }
            .name(),
            "TextureLoaded"
        );
        assert_eq!(
            ModEvent::ModelLoaded {
                id: ModelId("test".into())
            }
            .name(),
            "ModelLoaded"
        );
        assert_eq!(
            ModEvent::ParticleEmitted { id: EmitterId(1) }.name(),
            "ParticleEmitted"
        );
        assert_eq!(
            ModEvent::FormEvent {
                form_id: FormId("test".into()),
                element: UiElementId("btn".into())
            }
            .name(),
            "FormEvent"
        );
        assert_eq!(
            ModEvent::CameraMoved {
                id: CameraId("test".into())
            }
            .name(),
            "CameraMoved"
        );

        assert_eq!(
            ModEvent::TextureLoaded {
                pack: TexturePackId("test".into())
            }
            .required_capability(),
            Some(Capability::TexturePacks)
        );
        assert_eq!(
            ModEvent::ModelLoaded {
                id: ModelId("test".into())
            }
            .required_capability(),
            Some(Capability::Models)
        );
        assert_eq!(
            ModEvent::ParticleEmitted { id: EmitterId(1) }.required_capability(),
            Some(Capability::Particles)
        );
        assert_eq!(
            ModEvent::FormEvent {
                form_id: FormId("test".into()),
                element: UiElementId("btn".into())
            }
            .required_capability(),
            Some(Capability::Ui)
        );
        assert_eq!(
            ModEvent::CameraMoved {
                id: CameraId("test".into())
            }
            .required_capability(),
            Some(Capability::Camera)
        );
    }
}
