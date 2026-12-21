//! Definición de comida: hambre y saturación que restaura.
//!
//! Subset de la definición de comida upstream: cada comida restaura una
//! cantidad de hambre y saturación al comerla.

use serde::{Deserialize, Serialize};

/// Definición de comida: valores de hambre y saturación.
///
/// No deriva `Eq` porque contiene `saturation: f32` que no implementa `Eq`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FoodDef {
    /// Puntos de hambre restaurados al comer (1..=20 típicamente).
    pub hunger: u16,
    /// Puntos de saturación restaurados (afecta cuánto dura la saciedad).
    #[serde(default)]
    pub saturation: f32,
    /// ¿Puede apagar fuego (p. ej. sandía)? Default falso.
    #[serde(default)]
    pub extinguishes_fire: bool,
}

impl Default for FoodDef {
    fn default() -> Self {
        Self {
            hunger: 1,
            saturation: 0.3,
            extinguishes_fire: false,
        }
    }
}

impl FoodDef {
    /// Crea comida con hambre y saturación.
    #[must_use]
    pub fn new(hunger: u16, saturation: f32) -> Self {
        Self {
            hunger,
            saturation,
            extinguishes_fire: false,
        }
    }

    /// ¿Es comida "rica" (alta saturación)?
    #[must_use]
    pub fn is_rich(&self) -> bool {
        self.saturation > 0.6
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bread_food_values() {
        let bread = FoodDef::new(5, 0.6);
        assert_eq!(bread.hunger, 5);
        assert!((bread.saturation - 0.6).abs() < f32::EPSILON);
        assert!(!bread.extinguishes_fire);
    }

    #[test]
    fn apple_food_values() {
        let apple = FoodDef::new(4, 0.5);
        assert_eq!(apple.hunger, 4);
        assert!(!apple.is_rich());
    }

    #[test]
    fn golden_apple_is_rich() {
        let golden = FoodDef::new(4, 0.8);
        assert!(golden.is_rich());
    }

    #[test]
    fn default_food_is_basic() {
        let food = FoodDef::default();
        assert_eq!(food.hunger, 1);
        assert!((food.saturation - 0.3).abs() < f32::EPSILON);
    }
}
