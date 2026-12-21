//! Definición de fluidos y sistema de simulación.
//!
//! Subset de la semántica de fluidos de motores de voxeles (Luanti/Minecraft):
//! source blocks que fluyen hacia abajo y hacia los lados, evaporation,
//! interacción agua+lava → obsidiana, daño por contacto con lava.

use lcore::V3S;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Tipo de fluido: determina el comportamiento y propiedades.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FluidType {
    /// Agua: fluye, no daña, se evapora lentamente, solidifica lava en obsidiana.
    Water,
    /// Lava: fluye más lento, daña por contacto, se solidifica en piedra/obsidiana.
    Lava,
    /// Magma: como lava pero más denso, fluye muy lento, daña más.
    Magma,
}

/// Definición de un tipo de fluido: propiedades compartidas.
///
/// No deriva Eq porque contiene f32 (viscosidad), que no implementa Eq.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FluidDef {
    /// Tipo de fluido.
    pub fluid_type: FluidType,
    /// Viscosidad: 1.0 = normal (agua), 0.5 = más rápido, 2.0 = más lento (lava).
    pub viscosity: f32,
    /// Daño por contacto por tick (lava y magma dañan, agua no).
    pub contact_damage: u16,
    /// ¿Es una fuente (no se agota al tomar con cubo)?
    pub is_source: bool,
    /// Nivel máximo de propagación (cuántos nodos se extiende el flujo).
    pub max_flow_distance: u8,
}

impl Default for FluidDef {
    fn default() -> Self {
        Self {
            fluid_type: FluidType::Water,
            viscosity: 1.0,
            contact_damage: 0,
            is_source: true,
            max_flow_distance: 7,
        }
    }
}

impl FluidDef {
    /// Crea un fluido con tipo y viscosidad.
    ///
    /// El daño por contacto por defecto es 0 para el agua, 4 para la lava
    /// y 6 para el magma (los fluidos que dañan al contacto).
    #[must_use]
    pub fn new(fluid_type: FluidType, viscosity: f32) -> Self {
        let contact_damage = match fluid_type {
            FluidType::Water => 0,
            FluidType::Lava => 4,
            FluidType::Magma => 6,
        };
        Self {
            fluid_type,
            viscosity,
            contact_damage,
            is_source: true,
            max_flow_distance: 7,
        }
    }

    /// ¿Es el fluido agua?
    #[must_use]
    pub fn is_water(&self) -> bool {
        self.fluid_type == FluidType::Water
    }

    /// ¿Es el fluido lava?
    #[must_use]
    pub fn is_lava(&self) -> bool {
        self.fluid_type == FluidType::Lava
    }

    /// ¿Es el fluido magma?
    #[must_use]
    pub fn is_magma(&self) -> bool {
        self.fluid_type == FluidType::Magma
    }

    /// ¿Daña al contacto?
    #[must_use]
    pub fn damages(&self) -> bool {
        self.contact_damage > 0
    }
}

/// Estado de un fluido en una posición de nodo.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FluidState {
    /// Tipo de fluido presente.
    pub fluid_type: FluidType,
    /// Nivel del fluido: source (máximo) o flowing (decreciente).
    /// Para fluidos no-source, indica cuánto queda de flujo.
    pub level: u8,
    /// Dirección de flujo principal (para partículas y render).
    pub flow_direction: Option<FlowDirection>,
}

/// Dirección de flujo para partículas y render.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FlowDirection {
    /// Flujo hacia abajo (gravedad).
    Down,
    /// Flujo hacia el norte (z-).
    North,
    /// Flujo hacia el sur (z+).
    South,
    /// Flujo hacia el oeste (x-).
    West,
    /// Flujo hacia el este (x+).
    East,
}

/// Resultado de simulación de un tick de fluidos.
#[derive(Clone, Debug, Default)]
pub struct FluidSimulationResult {
    /// Cambios de estado de fluido aplicados (pos → nuevo estado).
    pub updates: Vec<(V3S, FluidState)>,
    /// Daño total infligido a entidades este tick.
    pub total_damage: u16,
    /// Si se formó obsidiana (agua + lava).
    pub obsidian_formed: Vec<V3S>,
}

/// Errores del sistema de fluidos.
#[derive(Debug, Error)]
pub enum FluidSystemError {
    /// Posición fuera de rango del mundo.
    #[error("posición fuera de rango: {0:?}")]
    OutOfBounds(V3S),
    /// El nodo en esa posición no es un fluido válido.
    #[error("no hay fluido en {0:?}")]
    NotAFluid(V3S),
}

/// Sistema de fluidos: gestiona la simulación de agua, lava y magma.
///
/// Lleva el estado de todos los fluidos activos en el mundo y avanza
/// la simulación tick a tick. Es pura lógica: no depende del render ni
/// del backend de audio.
#[derive(Clone, Debug, Default)]
pub struct FluidSystem {
    /// Estados de fluido por posición de nodo.
    fluids: std::collections::HashMap<V3S, FluidState>,
    /// Definiciones de fluidos registradas.
    definitions: std::collections::HashMap<FluidType, FluidDef>,
}

impl FluidSystem {
    /// Sistema vacío sin fluidos registrados.
    #[must_use]
    pub fn new() -> Self {
        Self {
            fluids: std::collections::HashMap::new(),
            definitions: std::collections::HashMap::new(),
        }
    }

    /// Registra la definición de un tipo de fluido.
    pub fn register_definition(&mut self, def: FluidDef) {
        self.definitions.insert(def.fluid_type, def);
    }

    /// Devuelve la definición de un tipo de fluido, si está registrada.
    #[must_use]
    pub fn definition(&self, fluid_type: FluidType) -> Option<&FluidDef> {
        self.definitions.get(&fluid_type)
    }

    /// Establece el estado de fluido en una posición.
    pub fn set_fluid(&mut self, pos: V3S, state: FluidState) {
        self.fluids.insert(pos, state);
    }

    /// Elimina el fluido en una posición.
    pub fn remove_fluid(&mut self, pos: &V3S) {
        self.fluids.remove(pos);
    }

    /// Devuelve el estado de fluido en una posición, si existe.
    #[must_use]
    pub fn fluid_at(&self, pos: &V3S) -> Option<&FluidState> {
        self.fluids.get(pos)
    }

    /// Avanza la simulación un tick.
    ///
    /// Aplica gravedad, propagación lateral, evaporación, interacción
    /// agua-lava y daño por contacto. Devuelve los cambios de estado y
    /// los eventos de daño/obsidiana generados.
    pub fn tick(&mut self) -> FluidSimulationResult {
        let mut result = FluidSimulationResult::default();
        let mut new_states = std::collections::HashMap::new();

        // Primero: aplicar interacción agua-lava, gravedad y propagación.
        for (pos, state) in self.fluids.iter() {
            let def = match self.definitions.get(&state.fluid_type) {
                Some(d) => d,
                None => continue,
            };

            let neighbors = [
                V3S::new(pos.x - 1, pos.y, pos.z),
                V3S::new(pos.x + 1, pos.y, pos.z),
                V3S::new(pos.x, pos.y, pos.z - 1),
                V3S::new(pos.x, pos.y, pos.z + 1),
            ];

            // Interacción agua-lava: si hay lava adyacente y este es agua,
            // o viceversa, formar obsidiana (ambos nodos se solidifican y
            // dejan de ser fluido). Se comprueba ANTES de la gravedad para
            // que el agua/lava que va a caer también reaccione.
            let mut forms_obsidian = false;
            for neighbor in neighbors {
                if let Some(neighbor_state) = self.fluids.get(&neighbor) {
                    if let Some(neighbor_def) = self.definitions.get(&neighbor_state.fluid_type) {
                        if (def.is_water() && neighbor_def.is_lava())
                            || (def.is_lava() && neighbor_def.is_water())
                        {
                            forms_obsidian = true;
                            if !result.obsidian_formed.contains(pos) {
                                result.obsidian_formed.push(*pos);
                            }
                            if !result.obsidian_formed.contains(&neighbor) {
                                result.obsidian_formed.push(neighbor);
                            }
                        }
                    }
                }
            }
            if forms_obsidian {
                new_states.insert(
                    *pos,
                    FluidState {
                        fluid_type: state.fluid_type,
                        level: 0,
                        flow_direction: None,
                    },
                );
                continue;
            }

            // Gravedad: el fluido cae hacia abajo si hay aire debajo.
            let below = V3S::new(pos.x, pos.y - 1, pos.z);
            if !self.fluids.contains_key(&below) {
                // Caer hacia abajo.
                new_states.insert(
                    below,
                    FluidState {
                        fluid_type: state.fluid_type,
                        level: state.level.saturating_sub(1),
                        flow_direction: Some(FlowDirection::Down),
                    },
                );
                new_states.insert(
                    *pos,
                    FluidState {
                        fluid_type: state.fluid_type,
                        level: 0,
                        flow_direction: None,
                    },
                );
                continue;
            }

            // Propagación lateral: extender hacia los lados si hay espacio.
            for neighbor in neighbors {
                if !self.fluids.contains_key(&neighbor) && state.level > 0 && state.level < 8 {
                    new_states.insert(
                        neighbor,
                        FluidState {
                            fluid_type: state.fluid_type,
                            level: state.level - 1,
                            flow_direction: Some(self::direction_to(pos, &neighbor)),
                        },
                    );
                }
            }

            // Daño por contacto: si el fluido daña, registrar daño.
            if def.damages() {
                result.total_damage = result.total_damage.saturating_add(def.contact_damage);
            }

            new_states.insert(*pos, *state);
        }

        // Diffs para el host (Fase 17, cableado al runtime): todo lo que
        // cambia de estado este tick, en orden determinista (posición).
        // `level == 0` significa "eliminado" (el host pone aire); el resto
        // es un fluido que debe escribirse en el mundo. Las posiciones cuyo
        // estado no cambia NO se reportan (el host no reescribe nodos
        // idénticos: evita marcar chunks sucios sin motivo).
        let mut updates: Vec<(V3S, FluidState)> = Vec::new();
        for (pos, state) in &new_states {
            if self.fluids.get(pos) != Some(state) {
                updates.push((*pos, *state));
            }
        }
        for (pos, state) in &self.fluids {
            if !new_states.contains_key(pos) {
                updates.push((
                    *pos,
                    FluidState {
                        fluid_type: state.fluid_type,
                        level: 0,
                        flow_direction: None,
                    },
                ));
            }
        }
        updates.sort_by_key(|(pos, _)| (pos.x, pos.y, pos.z));
        result.updates = updates;

        // Aplicar los nuevos estados.
        for (pos, state) in new_states {
            if state.level == 0 {
                self.fluids.remove(&pos);
            } else {
                self.fluids.insert(pos, state);
            }
        }

        result
    }

    /// Devuelve todas las posiciones con fluido activo.
    #[must_use]
    pub fn fluid_positions(&self) -> Vec<V3S> {
        self.fluids.keys().copied().collect()
    }

    /// Número de fluidos activos.
    #[must_use]
    pub fn len(&self) -> usize {
        self.fluids.len()
    }

    /// ¿Está vacío el sistema?
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.fluids.is_empty()
    }
}

/// Calcula la dirección de flujo desde `from` hacia `to`.
fn direction_to(from: &V3S, to: &V3S) -> FlowDirection {
    let dx = to.x - from.x;
    let dy = to.y - from.y;
    let dz = to.z - from.z;

    if dy < 0 {
        FlowDirection::Down
    } else if dx > 0 {
        FlowDirection::East
    } else if dx < 0 {
        FlowDirection::West
    } else if dz > 0 {
        FlowDirection::South
    } else if dz < 0 {
        FlowDirection::North
    } else {
        FlowDirection::Down
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fluid_def_defaults() {
        let def = FluidDef::default();
        assert_eq!(def.fluid_type, FluidType::Water);
        assert!((def.viscosity - 1.0).abs() < f32::EPSILON);
        assert_eq!(def.contact_damage, 0);
        assert!(def.is_source);
        assert_eq!(def.max_flow_distance, 7);
    }

    #[test]
    fn lava_damages_water_does_not() {
        let lava = FluidDef::new(FluidType::Lava, 2.0);
        assert!(lava.damages());

        let water = FluidDef::new(FluidType::Water, 1.0);
        assert!(!water.damages());
    }

    #[test]
    fn fluid_system_add_and_remove() {
        let mut system = FluidSystem::new();
        system.register_definition(FluidDef::new(FluidType::Water, 1.0));

        let pos = V3S::new(0, 0, 0);
        system.set_fluid(
            pos,
            FluidState {
                fluid_type: FluidType::Water,
                level: 8,
                flow_direction: None,
            },
        );

        assert_eq!(system.len(), 1);
        assert!(system.fluid_at(&pos).is_some());

        system.remove_fluid(&pos);
        assert_eq!(system.len(), 0);
        assert!(system.fluid_at(&pos).is_none());
    }

    #[test]
    fn fluid_system_tick_gravity() {
        let mut system = FluidSystem::new();
        system.register_definition(FluidDef::new(FluidType::Water, 1.0));

        // Agua en (0, 5, 0), nada abajo.
        system.set_fluid(
            V3S::new(0, 5, 0),
            FluidState {
                fluid_type: FluidType::Water,
                level: 8,
                flow_direction: None,
            },
        );

        let _result = system.tick();

        // Después del tick, el agua debería haber caído a (0, 4, 0).
        assert!(system.fluid_at(&V3S::new(0, 4, 0)).is_some());
        assert!(system.fluid_at(&V3S::new(0, 5, 0)).is_none());
    }

    #[test]
    fn fluid_system_tick_reports_updates() {
        // Fase 17 (cableado al runtime): `tick` debe poblar `result.updates`
        // con los diffs del tick (el host los aplica al mundo). Agua en
        // (0,5,0) con aire debajo: cae a (0,4,0) y (0,5,0) queda eliminado.
        let mut system = FluidSystem::new();
        system.register_definition(FluidDef::new(FluidType::Water, 1.0));
        system.set_fluid(
            V3S::new(0, 5, 0),
            FluidState {
                fluid_type: FluidType::Water,
                level: 8,
                flow_direction: None,
            },
        );

        let result = system.tick();
        assert!(
            !result.updates.is_empty(),
            "tick con cambio debe reportar updates"
        );
        let below = result
            .updates
            .iter()
            .find(|(pos, _)| *pos == V3S::new(0, 4, 0))
            .expect("update de la celda de abajo");
        assert_eq!(below.1.fluid_type, FluidType::Water);
        assert_ne!(below.1.level, 0);
        let origin = result
            .updates
            .iter()
            .find(|(pos, _)| *pos == V3S::new(0, 5, 0))
            .expect("update de la celda de origen");
        assert_eq!(origin.1.level, 0, "el origen queda eliminado");
        // Orden determinista (por posición).
        let mut sorted = result.updates.clone();
        sorted.sort_by_key(|(pos, _)| (pos.x, pos.y, pos.z));
        assert_eq!(sorted, result.updates);
    }

    #[test]
    fn water_and_lava_form_obsidian() {
        let mut system = FluidSystem::new();
        system.register_definition(FluidDef::new(FluidType::Water, 1.0));
        system.register_definition(FluidDef::new(FluidType::Lava, 2.0));

        // Agua en (0, 0, 0), lava en (1, 0, 0).
        system.set_fluid(
            V3S::new(0, 0, 0),
            FluidState {
                fluid_type: FluidType::Water,
                level: 8,
                flow_direction: None,
            },
        );
        system.set_fluid(
            V3S::new(1, 0, 0),
            FluidState {
                fluid_type: FluidType::Lava,
                level: 8,
                flow_direction: None,
            },
        );

        let result = system.tick();
        assert!(!result.obsidian_formed.is_empty());
        assert!(result.obsidian_formed.contains(&V3S::new(0, 0, 0)));
        assert!(result.obsidian_formed.contains(&V3S::new(1, 0, 0)));
    }
}
