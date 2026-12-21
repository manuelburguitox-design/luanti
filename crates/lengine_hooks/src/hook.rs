//! Definición de engine hooks y sistema de disparo.
//!
//! Los engine hooks permiten a los mods interceptar puntos de integración
//! del motor: paso de física, frame de render, generación de chunks, etc.
//! Los hooks son server-authoritative: el host los dispara y los mods
//! responden con comandos válidos.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Tipo de hook de motor: determina cuándo se dispara.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum HookType {
    /// Paso de física: se dispara cada tick de física del mundo.
    /// Los mods pueden modificar velocidad, posición, aplicar daño, etc.
    PhysicsStep,
    /// Frame de render: se dispara cada frame de renderizado.
    /// Los mods pueden modificar cámaras, añadir efectos visuales, etc.
    RenderFrame,
    /// Generación de chunk: se dispara cuando se genera un nuevo chunk de
    /// mundo. Los mods pueden decorar, añadir estructuras, modificar terreno.
    ChunkGenerated,
    /// Cambio de nodo: se dispara cuando un jugador coloca/cava un nodo.
    /// Los mods pueden reaccionar, rechazar el cambio o modificar el nodo.
    NodeChanged,
    /// Tick de mundo: se dispara cada tick de servidor (10 Hz).
    /// Los mods pueden ejecutar lógica periódica.
    WorldTick,
    /// Daño a entidad: se dispara cuando una entidad recibe daño.
    /// Los mods pueden reducir, cancelar o modificar el daño.
    EntityDamage,
    /// Inicio de día/noche: se dispara cuando cambia el ciclo día/noche.
    DayNightCycle,
}

impl HookType {
    /// ¿Es un hook de paso de física?
    #[must_use]
    pub fn is_physics(self) -> bool {
        self == Self::PhysicsStep
    }

    /// ¿Es un hook de frame de render?
    #[must_use]
    pub fn is_render(self) -> bool {
        self == Self::RenderFrame
    }

    /// ¿Es un hook de generación de chunk?
    #[must_use]
    pub fn is_chunk_generated(self) -> bool {
        self == Self::ChunkGenerated
    }

    /// ¿Es un hook de cambio de nodo?
    #[must_use]
    pub fn is_node_changed(self) -> bool {
        self == Self::NodeChanged
    }

    /// ¿Es un hook de tick de mundo?
    #[must_use]
    pub fn is_world_tick(self) -> bool {
        self == Self::WorldTick
    }

    /// ¿Es un hook de daño a entidad?
    #[must_use]
    pub fn is_entity_damage(self) -> bool {
        self == Self::EntityDamage
    }

    /// ¿Es un hook de ciclo día/noche?
    #[must_use]
    pub fn is_day_night(self) -> bool {
        self == Self::DayNightCycle
    }
}

/// Definición de un engine hook: qué subsistema y tipo de hook.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineHookDef {
    /// Tipo de hook.
    pub hook_type: HookType,
    /// Nombre del subsistema al que se suscribe (físicas, render, mundo, etc.).
    pub subsystem: String,
    /// Prioridad del hook: menor valor = mayor prioridad (se ejecuta primero).
    pub priority: i32,
    /// ¿El hook está activo?
    pub enabled: bool,
}

impl Default for EngineHookDef {
    fn default() -> Self {
        Self {
            hook_type: HookType::WorldTick,
            subsystem: "gameplay".into(),
            priority: 0,
            enabled: true,
        }
    }
}

impl EngineHookDef {
    /// Crea un engine hook con tipo y subsistema.
    #[must_use]
    pub fn new(hook_type: HookType, subsystem: String) -> Self {
        Self {
            hook_type,
            subsystem,
            ..Default::default()
        }
    }

    /// ¿Es un hook de física?
    #[must_use]
    pub fn is_physics(&self) -> bool {
        self.hook_type == HookType::PhysicsStep
    }

    /// ¿Es un hook de render?
    #[must_use]
    pub fn is_render(&self) -> bool {
        self.hook_type == HookType::RenderFrame
    }

    /// ¿Es un hook de generación de chunk?
    #[must_use]
    pub fn is_chunk_generated(&self) -> bool {
        self.hook_type == HookType::ChunkGenerated
    }

    /// ¿Es un hook de cambio de nodo?
    #[must_use]
    pub fn is_node_changed(&self) -> bool {
        self.hook_type == HookType::NodeChanged
    }

    /// ¿Es un hook de tick de mundo?
    #[must_use]
    pub fn is_world_tick(&self) -> bool {
        self.hook_type == HookType::WorldTick
    }

    /// ¿Es un hook de daño a entidad?
    #[must_use]
    pub fn is_entity_damage(&self) -> bool {
        self.hook_type == HookType::EntityDamage
    }

    /// ¿Es un hook de día/noche?
    #[must_use]
    pub fn is_day_night(&self) -> bool {
        self.hook_type == HookType::DayNightCycle
    }
}

/// Evento de engine hook: se despacha a los mods cuando se dispara un hook.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EngineHookEvent {
    /// Tipo de hook.
    pub hook_type: HookType,
    /// Subsistema del hook.
    pub subsystem: String,
    /// Datos del hook (opcional, depende del tipo).
    /// Para PhysicsStep: [f32; 3] = posición, [f32; 3] = velocidad.
    /// Para ChunkGenerated: V3S = posición del chunk.
    /// Para NodeChanged: V3S = posición, u16 = nodo viejo, u16 = nodo nuevo.
    /// Para EntityDamage: u16 = cantidad de daño, u16 = vida restante.
    pub data: Option<Vec<u8>>,
}

/// Resultado de ejecución de un engine hook.
#[derive(Clone, Debug, Default)]
pub struct HookExecutionResult {
    /// ¿El hook fue manejado por un mod?
    pub handled: bool,
    /// ¿El mod canceló la operación original?
    pub cancelled: bool,
    /// Datos de salida del hook (opcional).
    pub output: Option<Vec<u8>>,
}

/// Errores del sistema de engine hooks.
#[derive(Debug, Error)]
pub enum EngineHookSystemError {
    /// El tipo de hook no está registrado.
    #[error("hook type {0:?} not registered")]
    HookNotRegistered(HookType),
    /// El subsistema no existe.
    #[error("subsystem {0} not found")]
    SubsystemNotFound(String),
}

/// Sistema de engine hooks: gestiona el registro y disparo de hooks de motor.
#[derive(Clone, Debug, Default)]
pub struct EngineHookSystem {
    /// Hooks registrados por tipo de hook.
    hooks: std::collections::HashMap<HookType, Vec<EngineHookDef>>,
    /// Eventos pendientes de despachar.
    pending_events: Vec<EngineHookEvent>,
}

impl EngineHookSystem {
    /// Sistema vacío sin hooks registrados.
    #[must_use]
    pub fn new() -> Self {
        Self {
            hooks: std::collections::HashMap::new(),
            pending_events: Vec::new(),
        }
    }

    /// Registra un engine hook.
    pub fn register_hook(&mut self, def: EngineHookDef) {
        self.hooks.entry(def.hook_type).or_default().push(def);
    }

    /// Elimina todos los hooks de un tipo de hook.
    pub fn unregister_hook(&mut self, hook_type: HookType) {
        self.hooks.remove(&hook_type);
    }

    /// Devuelve los hooks registrados para un tipo de hook.
    #[must_use]
    pub fn hooks_for(&self, hook_type: HookType) -> Vec<&EngineHookDef> {
        self.hooks
            .get(&hook_type)
            .map(|v| v.iter().collect())
            .unwrap_or_default()
    }

    /// Despacha un evento de hook a todos los mods registrados para ese tipo.
    ///
    /// Los hooks se ejecutan en orden de prioridad (menor = primero).
    /// Si un hook cancela la operación, los siguientes no se ejecutan.
    pub fn dispatch_hook(
        &mut self,
        hook_type: HookType,
        subsystem: String,
        data: Option<Vec<u8>>,
    ) -> HookExecutionResult {
        let mut result = HookExecutionResult::default();

        let mut hooks = self.hooks.get(&hook_type).cloned().unwrap_or_default();
        hooks.sort_by_key(|h| h.priority);

        for hook_def in &hooks {
            if !hook_def.enabled {
                continue;
            }

            if hook_def.subsystem != subsystem && hook_def.subsystem != "all" {
                continue;
            }

            let event = EngineHookEvent {
                hook_type,
                subsystem: hook_def.subsystem.clone(),
                data: data.clone(),
            };

            self.pending_events.push(event);

            result.handled = true;

            // Aquí el mod respondería con comandos. Por ahora, asumimos que
            // no cancela a menos que el mod lo indique explícitamente.
            // En una implementación completa, el mod podría devolver
            // cancelled = true para bloquear la operación original.
        }

        result
    }

    /// Devuelve los eventos de hook pendientes de despachar a los mods.
    #[must_use]
    pub fn pending_events(&self) -> Vec<&EngineHookEvent> {
        self.pending_events.iter().collect()
    }

    /// Limpia los eventos pendientes después de despacharlos.
    pub fn clear_pending_events(&mut self) {
        self.pending_events.clear();
    }

    /// Número de hooks registrados.
    #[must_use]
    pub fn len(&self) -> usize {
        self.hooks.values().map(|v| v.len()).sum()
    }

    /// ¿Está vacío el sistema?
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.hooks.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hook_def_defaults() {
        let def = EngineHookDef::default();
        assert_eq!(def.hook_type, HookType::WorldTick);
        assert_eq!(def.subsystem, "gameplay");
        assert_eq!(def.priority, 0);
        assert!(def.enabled);
    }

    #[test]
    fn hook_type_flags() {
        assert!(HookType::PhysicsStep.is_physics());
        assert!(!HookType::WorldTick.is_physics());
        assert!(HookType::RenderFrame.is_render());
        assert!(!HookType::PhysicsStep.is_render());
        assert!(HookType::ChunkGenerated.is_chunk_generated());
        assert!(!HookType::RenderFrame.is_chunk_generated());
        assert!(HookType::NodeChanged.is_node_changed());
        assert!(HookType::WorldTick.is_world_tick());
        assert!(HookType::EntityDamage.is_entity_damage());
        assert!(HookType::DayNightCycle.is_day_night());
    }

    #[test]
    fn hook_system_register_and_dispatch() {
        let mut system = EngineHookSystem::new();

        system.register_hook(EngineHookDef::new(HookType::WorldTick, "gameplay".into()));
        system.register_hook(EngineHookDef::new(HookType::PhysicsStep, "physics".into()));

        assert_eq!(system.len(), 2);
        assert_eq!(system.hooks_for(HookType::WorldTick).len(), 1);
        assert_eq!(system.hooks_for(HookType::PhysicsStep).len(), 1);

        let result = system.dispatch_hook(HookType::WorldTick, "gameplay".into(), None);
        assert!(result.handled);
        assert_eq!(system.pending_events().len(), 1);

        system.clear_pending_events();
        assert_eq!(system.pending_events().len(), 0);
    }

    #[test]
    fn hook_system_unregister() {
        let mut system = EngineHookSystem::new();
        system.register_hook(EngineHookDef::new(HookType::WorldTick, "gameplay".into()));

        system.unregister_hook(HookType::WorldTick);
        assert_eq!(system.len(), 0);
        assert_eq!(system.hooks_for(HookType::WorldTick).len(), 0);
    }
}
