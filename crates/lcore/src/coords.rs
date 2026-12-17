//! Coordenadas usadas por todo el motor.
//!
//! Refleja el `v3s16` de Luanti (coordenadas de bloque, enteros de 16 bits)
//! y el `v3f` (posiciones de mundo, flotantes de 32 bits). Ver upstream
//! `src/irr_v3d.h`.

use std::fmt;
use std::ops::{Add, Mul, Sub};

use serde::{Deserialize, Serialize};

/// Vector 3D de enteros de 16 bits.
///
/// Se usa para coordenadas que deben ser compactas y comparables, como la
/// posición de un MapBlock dentro del mapa. Equivale al `v3s16` de Luanti.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
pub struct V3S {
    /// Eje X (este-oeste).
    pub x: i16,
    /// Eje Y (arriba-abajo, vertical).
    pub y: i16,
    /// Eje Z (norte-sur).
    pub z: i16,
}

impl V3S {
    /// Crea un vector a partir de sus componentes.
    pub const fn new(x: i16, y: i16, z: i16) -> Self {
        Self { x, y, z }
    }

    /// Vector en el origen `(0, 0, 0)`.
    pub const ZERO: Self = Self::new(0, 0, 0);

    /// Convierte a vector de punto flotante ([`V3F`]).
    pub fn to_vec3f(self) -> V3F {
        V3F::new(self.x as f32, self.y as f32, self.z as f32)
    }
}

impl Add for V3S {
    type Output = Self;

    fn add(self, rhs: Self) -> Self {
        Self::new(self.x + rhs.x, self.y + rhs.y, self.z + rhs.z)
    }
}

impl Sub for V3S {
    type Output = Self;

    fn sub(self, rhs: Self) -> Self {
        Self::new(self.x - rhs.x, self.y - rhs.y, self.z - rhs.z)
    }
}

impl fmt::Display for V3S {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "({},{},{})", self.x, self.y, self.z)
    }
}

/// Vector 3D de flotantes de 32 bits.
///
/// Equivale al `v3f` de Luanti: posiciones de mundo, distancias y
/// velocidades.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct V3F {
    /// Eje X.
    pub x: f32,
    /// Eje Y.
    pub y: f32,
    /// Eje Z.
    pub z: f32,
}

impl V3F {
    /// Crea un vector a partir de sus componentes.
    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }

    /// Vector en el origen `(0.0, 0.0, 0.0)`.
    pub const ZERO: Self = Self::new(0.0, 0.0, 0.0);

    /// Producto punto (dot product).
    pub fn dot(self, rhs: Self) -> f32 {
        self.x * rhs.x + self.y * rhs.y + self.z * rhs.z
    }

    /// Cuadrado de la longitud; evita la raíz cuadrada al comparar distancias.
    pub fn length_sq(self) -> f32 {
        self.dot(self)
    }
}

impl Add for V3F {
    type Output = Self;

    fn add(self, rhs: Self) -> Self {
        Self::new(self.x + rhs.x, self.y + rhs.y, self.z + rhs.z)
    }
}

impl Sub for V3F {
    type Output = Self;

    fn sub(self, rhs: Self) -> Self {
        Self::new(self.x - rhs.x, self.y - rhs.y, self.z - rhs.z)
    }
}

impl Mul<f32> for V3F {
    type Output = Self;

    fn mul(self, rhs: f32) -> Self {
        Self::new(self.x * rhs, self.y * rhs, self.z * rhs)
    }
}

impl fmt::Display for V3F {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "({},{},{})", self.x, self.y, self.z)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v3s_arithmetic() {
        let a = V3S::new(1, 2, 3);
        let b = V3S::new(10, 20, 30);
        assert_eq!(a + b, V3S::new(11, 22, 33));
        assert_eq!(b - a, V3S::new(9, 18, 27));
    }

    #[test]
    fn v3s_display_and_hash() {
        assert_eq!(V3S::new(1, -2, 3).to_string(), "(1,-2,3)");
        let mut set = std::collections::HashSet::new();
        set.insert(V3S::ZERO);
        set.insert(V3S::ZERO);
        assert_eq!(set.len(), 1);
    }

    #[test]
    fn v3s_conversion() {
        assert_eq!(V3S::new(1, 2, 3).to_vec3f(), V3F::new(1.0, 2.0, 3.0));
    }

    #[test]
    fn v3f_basics() {
        let a = V3F::new(1.0, 2.0, 3.0);
        let b = V3F::new(4.0, 5.0, 6.0);
        assert!((a.dot(b) - 32.0).abs() < 1e-6);
        assert!((a.length_sq() - 14.0).abs() < 1e-6);
        assert_eq!(a * 2.0, V3F::new(2.0, 4.0, 6.0));
        assert_eq!(a + b, V3F::new(5.0, 7.0, 9.0));
        assert_eq!(b - a, V3F::new(3.0, 3.0, 3.0));
    }
}
