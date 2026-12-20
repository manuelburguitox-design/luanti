//! Parámetros de la física ([`PhysicsConfig`]).
//!
//! Subset configurable del `set_physics_override` de Luanti (upstream
//! `doc/lua_api.md`: gravity, jump, speed, acceleration, fluidity…). Los
//! defaults son jugables y estables; [`PhysicsConfig::sanitized`] reconduce
//! cualquier valor no finito o fuera de rango a un default seguro (una
//! config corrupta nunca deja la física inutilizable ni produce NaN).

/// Parámetros de la física de un cuerpo (jugador o entidad).
///
/// Inmutable por tick: el host lo construye una vez (o lo deriva de los
/// overrides del mod) y lo pasa a [`Body::simulate`](crate::Body::simulate).
/// Todas las unidades son del sistema métrico del motor: distancias en
/// bloques, tiempos en segundos, velocidades en bloques/segundo y
/// aceleraciones en bloques/segundo².
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PhysicsConfig {
    /// Magnitud de la gravedad (bloques/segundo², tira hacia −Y). Default
    /// `9.81` (la de Luanti). `0` = gravedad cero (macro).
    pub gravity: f32,
    /// Velocidad de caída máxima (bloques/segundo, hacia −Y). Default `50`
    /// (estabilidad: acota la energía cinética y el tunneling).
    pub terminal_velocity: f32,
    /// Velocidad vertical inicial de un salto (bloques/segundo, +Y). Default
    /// `5.0` → altura de salto ≈ `jump²/(2·gravity)` ≈ 1.27 bloques (salta
    /// un bloque de terrain, como el jugador de Luanti).
    pub jump_velocity: f32,
    /// Velocidad horizontal objetivo caminando (bloques/segundo). Default
    /// `4.0` (velocidad de caminhada de Luanti).
    pub walk_speed: f32,
    /// Fricción del suelo sin input (desaceleración hacia 0,
    /// bloques/segundo²). Default `12.0` (se frena en ~0.33 s).
    pub ground_friction: f32,
    /// Aceleración del control aéreo (bloques/segundo² hacia el wish). Default
    /// `2.0` (poca control en el aire, como Luanti).
    pub air_acceleration: f32,
    /// Arrastre aéreo sin input (desaceleración hacia 0). Default `0.0`
    /// (sin arrastre aéreo: el impulso del salto se conserva).
    pub air_friction: f32,
    /// Semiancho de la AABB del cuerpo en X/Z (bloques). Default `0.3`
    /// (ancho total 0.6, como el jugador de Luanti ~0.5–0.6).
    pub half_width: f32,
    /// Alto de la AABB del cuerpo (bloques, de los pies a la cabeza). Default
    /// `1.8` (el jugador de Luanti mide 1.92; 1.8 deja margen bajo techos).
    pub height: f32,
    /// Altura de los ojos sobre los pies (bloques) para la cámara. Default
    /// `1.62`.
    pub eye_height: f32,
    /// Distancia de caída mínima para empezar a hacer daño (bloques). Default
    /// `4.0` (caídas de hasta 4 bloques no duelen, como Luanti).
    pub fall_damage_min: f32,
    /// Punto de vida por bloque de caída por encima de
    /// [`fall_damage_min`](Self::fall_damage_min). Default `2`.
    pub fall_damage_per_block: u16,
    /// Vida máxima del cuerpo. Default `20` (los 20 HP del jugador de
    /// Luanti).
    pub max_health: u16,
}

impl Default for PhysicsConfig {
    /// Defaults jugables y estables (ver los doc comments de cada campo).
    fn default() -> Self {
        Self {
            gravity: 9.81,
            terminal_velocity: 50.0,
            jump_velocity: 5.0,
            walk_speed: 4.0,
            ground_friction: 12.0,
            air_acceleration: 2.0,
            air_friction: 0.0,
            half_width: 0.3,
            height: 1.8,
            eye_height: 1.62,
            fall_damage_min: 4.0,
            fall_damage_per_block: 2,
            max_health: 20,
        }
    }
}

impl PhysicsConfig {
    /// Reconduce la config a valores seguros: cualquier componente no finito
    /// (NaN/inf) o fuera de rango físico toma su default. Así un
    /// `PhysicsConfig` construido desde datos de un mod (overrides) nunca
    /// produce NaN en la simulación ni una AABB de tamaño degenerado.
    #[must_use]
    pub fn sanitized(self) -> Self {
        let defaults = PhysicsConfig::default();
        Self {
            gravity: finite_or(self.gravity, defaults.gravity, 0.0, 100.0),
            terminal_velocity: finite_or(
                self.terminal_velocity,
                defaults.terminal_velocity,
                0.1,
                500.0,
            ),
            jump_velocity: finite_or(self.jump_velocity, defaults.jump_velocity, 0.0, 50.0),
            walk_speed: finite_or(self.walk_speed, defaults.walk_speed, 0.0, 50.0),
            ground_friction: finite_or(self.ground_friction, defaults.ground_friction, 0.0, 200.0),
            air_acceleration: finite_or(
                self.air_acceleration,
                defaults.air_acceleration,
                0.0,
                200.0,
            ),
            air_friction: finite_or(self.air_friction, defaults.air_friction, 0.0, 200.0),
            half_width: finite_or(self.half_width, defaults.half_width, 0.05, 5.0),
            height: finite_or(self.height, defaults.height, 0.1, 10.0),
            eye_height: finite_or(self.eye_height, defaults.eye_height, 0.0, 10.0),
            fall_damage_min: finite_or(self.fall_damage_min, defaults.fall_damage_min, 0.0, 1000.0),
            fall_damage_per_block: self.fall_damage_per_block,
            max_health: if self.max_health == 0 {
                defaults.max_health
            } else {
                self.max_health
            },
        }
    }
}

/// `value` si es finito y cae en `[min, max]`; si no, `fallback`.
fn finite_or(value: f32, fallback: f32, min: f32, max: f32) -> f32 {
    if value.is_finite() && value >= min && value <= max {
        value
    } else {
        fallback
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_sane() {
        let cfg = PhysicsConfig::default();
        assert!((cfg.gravity - 9.81).abs() < 1e-4);
        assert!(cfg.half_width > 0.0 && cfg.height > 0.0);
        assert_eq!(cfg.max_health, 20);
        // La config por defecto ya está sanitizada (idempotente).
        assert_eq!(cfg.sanitized(), cfg);
    }

    #[test]
    fn sanitized_reconduces_nan_and_out_of_range() {
        let cfg = PhysicsConfig {
            gravity: f32::NAN,
            terminal_velocity: f32::INFINITY,
            jump_velocity: -5.0,
            walk_speed: f32::NAN,
            half_width: 0.0, // degenerado (<= 0.05)
            height: 1e9,
            max_health: 0,
            ..PhysicsConfig::default()
        };
        let s = cfg.sanitized();
        let d = PhysicsConfig::default();
        assert!(s.gravity.is_finite());
        assert!(s.terminal_velocity.is_finite());
        assert!(s.jump_velocity >= 0.0);
        assert!(s.walk_speed.is_finite());
        assert!(s.half_width > 0.0);
        assert!(s.height <= 10.0);
        assert_eq!(s.max_health, d.max_health, "max_health 0 → default");
        // Los campos válidos se conservan.
        assert_eq!(s.fall_damage_min, d.fall_damage_min);
    }

    #[test]
    fn sanitized_is_idempotent() {
        let cfg = PhysicsConfig::default();
        assert_eq!(cfg.sanitized().sanitized(), cfg.sanitized());
    }
}
