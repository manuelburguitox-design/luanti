//! Definición de combustible: tiempo de quemado en horno.
//!
//! Subset de la definición de combustible upstream: cada combustible
//! arde durante una cantidad de segundos en un horno.

use serde::{Deserialize, Serialize};

/// Definición de combustible: segundos de quemado por unidad.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FuelDef {
    /// Segundos que arde una unidad de este combustible.
    pub burn_time_secs: u32,
}

impl Default for FuelDef {
    fn default() -> Self {
        Self {
            burn_time_secs: 0,
        }
    }
}

impl FuelDef {
    /// Crea combustible con tiempo de quemado.
    #[must_use]
    pub fn new(burn_time_secs: u32) -> Self {
        Self { burn_time_secs }
    }

    /// ¿Es combustible válido (tiempo > 0)?
    #[must_use]
    pub fn is_valid(&self) -> bool {
        self.burn_time_secs > 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coal_fuel() {
        let coal = FuelDef::new(80);
        assert_eq!(coal.burn_time_secs, 80);
        assert!(coal.is_valid());
    }

    #[test]
    fn wood_fuel() {
        let wood = FuelDef::new(15);
        assert_eq!(wood.burn_time_secs, 15);
        assert!(wood.is_valid());
    }

    #[test]
    fn invalid_fuel() {
        let invalid = FuelDef::new(0);
        assert!(!invalid.is_valid());
    }

    #[test]
    fn default_fuel_invalid() {
        let fuel = FuelDef::default();
        assert!(!fuel.is_valid());
    }
}
