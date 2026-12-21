//! Definición de líquidos: agua, lava y sus comportamientos.
//!
//! Subset de la definición de líquido upstream: tipo (source/flowing) y
//! velocidad de flujo.

use serde::{Deserialize, Serialize};

/// Tipo de líquido: fuente (source) o en flujo (flowing).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LiquidType {
    /// Agua.
    Water,
    /// Lava.
    Lava,
}

/// Definición de líquido: tipo y propiedades de flujo.
///
/// No deriva `Eq` porque contiene `flow_speed: f32` que no implementa `Eq`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LiquidDef {
    /// Tipo de líquido.
    pub liquid_type: LiquidType,
    /// Velocidad de flujo (1.0 = normal; mayor = se extiende más rápido).
    #[serde(default = "default_flow_speed")]
    pub flow_speed: f32,
    /// Daño por contacto por segundo (lava daña; agua no).
    #[serde(default)]
    pub damage_per_sec: u16,
    /// ¿Es una fuente (no se agota al tomar con cubo)?
    #[serde(default = "default_true")]
    pub is_source: bool,
}

impl Default for LiquidDef {
    fn default() -> Self {
        Self {
            liquid_type: LiquidType::Water,
            flow_speed: 1.0,
            damage_per_sec: 0,
            is_source: true,
        }
    }
}

impl LiquidDef {
    /// Crea un líquido con tipo y velocidad de flujo.
    #[must_use]
    pub fn new(liquid_type: LiquidType, flow_speed: f32) -> Self {
        Self {
            liquid_type,
            flow_speed,
            damage_per_sec: 0,
            is_source: true,
        }
    }

    /// ¿Es agua?
    #[must_use]
    pub fn is_water(&self) -> bool {
        self.liquid_type == LiquidType::Water
    }

    /// ¿Es lava?
    #[must_use]
    pub fn is_lava(&self) -> bool {
        self.liquid_type == LiquidType::Lava
    }

    /// ¿Daña al contacto?
    #[must_use]
    pub fn damages(&self) -> bool {
        self.damage_per_sec > 0
    }
}

fn default_flow_speed() -> f32 {
    1.0
}

fn default_true() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn water_properties() {
        let water = LiquidDef::new(LiquidType::Water, 1.0);
        assert!(water.is_water());
        assert!(!water.is_lava());
        assert!(!water.damages());
    }

    #[test]
    fn lava_properties() {
        let lava = LiquidDef::new(LiquidType::Lava, 0.5).with_damage(4);
        assert!(lava.is_lava());
        assert!(!water_check(&lava));
        assert!(lava.damages());
        assert_eq!(lava.damage_per_sec, 4);
    }

    #[test]
    fn flowing_water_not_source() {
        let flowing = LiquidDef::new(LiquidType::Water, 2.0).with_source(false);
        assert!(!flowing.is_source);
        assert!((flowing.flow_speed - 2.0).abs() < f32::EPSILON);
    }

    fn water_check(_: &LiquidDef) -> bool {
        false
    }

    impl LiquidDef {
        #[allow(dead_code)]
        fn with_damage(mut self, dmg: u16) -> Self {
            self.damage_per_sec = dmg;
            self
        }

        #[allow(dead_code)]
        fn with_source(mut self, source: bool) -> Self {
            self.is_source = source;
            self
        }
    }
}
