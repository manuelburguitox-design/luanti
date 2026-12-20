//! El cuerpo físico ([`Body`]), su entrada de movimiento ([`MoveInput`]) y
//! el resultado de un paso de simulación ([`StepResult`]).
//!
//! # Modelo
//!
//! Un [`Body`] es una AABB axis-aligned (pies = centro inferior de la caja)
//! con posición, velocidad, vida y bandera de vuelo. [`Body::simulate`]
//! integra un paso de `dt`: aplica control (gravedad, salto, fricción,
//! movimiento horizontal), resuelve la colisión contra el mundo eje a eje
//! con **substeps** (ningún subpaso recorre más de [`MAX_SUBSTEP`] bloques,
//! así no hay tunneling ni a alta velocidad) y actualiza `on_ground`, el
//! ápice de la caída y el daño por caída.
//!
//! Determinista: mismo estado + misma entrada + mismo mundo → misma salida
//! (sin azar, sin reloj, sin orden de HashMap). Sin pánicos: toda entrada
//! inválida (NaN, `dt` ≤ 0, config degenerada) se reconduce a un resultado
//! seguro.
//!
//! # Subset documentado (ola A3)
//!
//! - Sin física de fluidos (agua/nada): el líquido no frena ni flota aún
//!   (llega con la capa de líquidos). [`ContentDefinition.solid`](lmap::
//!   ContentDefinition::solid) es el único criterio de colisión.
//! - Sin `step_height` (subir escalones automáticamente): el jugador salta
//!   los escalones de 1 bloque. Diferido.
//! - Sin empuje ni载体 (portadores/movimiento de plataformas): diferido.

use lcore::V3F;

use crate::collision::{aabb_solid, ground_below, SolidProvider};
use crate::config::PhysicsConfig;

/// Desplazamiento máximo por subpaso de colisión (bloques). Debe ser < 1
/// (un vóxel) para que ningún subpaso salte por encima de un muro o del
/// suelo; `0.4` deja margen con la AABB de 0.6 de ancho.
const MAX_SUBSTEP: f32 = 0.4;

/// Tope defensivo de substeps por paso (paranoia: con `dt` acotado a 0.1 s
/// y velocidad terminal 50, el máximo real son ~13).
const MAX_SUBSTEPS: usize = 64;

/// Vida máxima por defecto de un cuerpo nuevo.
pub const DEFAULT_MAX_HEALTH: u16 = 20;

/// Entrada de movimiento de un tick (la produce el controlador: joystick en
/// `landroid`, IA del mod en `lserver`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MoveInput {
    /// Dirección horizontal deseada (se usan `x`/`z`; `y` se ignora salvo en
    /// vuelo, donde `up` manda). Magnitud `0..=1` (input parcial = velocidad
    /// parcial); fuera de rango se recorta.
    pub wish: V3F,
    /// Pide un salto (solo tiene efecto si el cuerpo está en el suelo y no
    /// vuela).
    pub jump: bool,
    /// Input vertical en vuelo (`-1..=1`, abajo/arriba); ignorado si no se
    /// vuela.
    pub up: f32,
}

impl MoveInput {
    /// Sin entrada: quieto, sin salto, sin vertical.
    pub const NONE: Self = Self {
        wish: V3F::ZERO,
        jump: false,
        up: 0.0,
    };

    /// Entrada con solo dirección horizontal (camina sin saltar).
    #[must_use]
    pub const fn walk(wish: V3F) -> Self {
        Self {
            wish,
            jump: false,
            up: 0.0,
        }
    }
}

/// Resultado de [`Body::simulate`].
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct StepResult {
    /// El cuerpo está en el suelo tras el paso.
    pub on_ground: bool,
    /// Transición aire→suelo en este paso (aterrizó).
    pub just_landed: bool,
    /// Distancia de caída de este aterrizaje (bloques; 0 si no hubo caída).
    pub fall_distance: f32,
    /// Daño por caída aplicado en este paso (0 si la caída fue segura o se
    /// volaba).
    pub damage: u16,
    /// Choque horizontal (contra una pared) en este paso.
    pub hit_wall: bool,
    /// Choque vertical hacia arriba (techo) en este paso.
    pub hit_ceiling: bool,
}

/// Un cuerpo físico: AABB + estado de movimiento.
///
/// [`position`](Self::position) son los **pies** (centro inferior de la
/// caja): la AABB ocupa `[x-hw, x+hw] × [y, y+height] × [z-hw, z+hw]`.
#[derive(Clone, Debug, PartialEq)]
pub struct Body {
    /// Posición de los pies (centro inferior de la AABB).
    pub position: V3F,
    /// Velocidad (bloques/segundo).
    pub velocity: V3F,
    /// ¿Apoyado en el suelo en el último paso?
    pub on_ground: bool,
    /// Vida actual (0..=[`PhysicsConfig::max_health`]).
    pub health: u16,
    /// Vuelo (creativo): sin gravedad, movimiento 3D directo; la colisión
    /// sigue activa (no se atraviesan muros).
    pub flying: bool,
    /// Y del ápice de la caída actual (estado interno; `None` en el suelo o
    /// sin caída). Lo gestiona [`Body::simulate`].
    apex_y: Option<f32>,
}

impl Body {
    /// Cuerpo nuevo en `position`, de pie, con [`DEFAULT_MAX_HEALTH`] de
    /// vida y sin volar.
    #[must_use]
    pub fn new(position: V3F) -> Self {
        Self {
            position,
            velocity: V3F::ZERO,
            on_ground: false,
            health: DEFAULT_MAX_HEALTH,
            flying: false,
            apex_y: None,
        }
    }

    /// Posición de los ojos (cámara): los pies + [`PhysicsConfig::eye_height`].
    #[must_use]
    pub fn eye_position(&self, cfg: &PhysicsConfig) -> V3F {
        V3F::new(
            self.position.x,
            self.position.y + cfg.eye_height,
            self.position.z,
        )
    }

    /// Aplica daño (satura a 0). Lo usa el host (daño por caída, daño de
    /// mod, proyectiles…).
    pub fn hurt(&mut self, amount: u16) {
        self.health = self.health.saturating_sub(amount);
    }

    /// Cura hasta `max` (satura).
    pub fn heal(&mut self, amount: u16, max: u16) {
        self.health = (self.health + amount).min(max);
    }

    /// ¿Está muerto (vida 0)?
    #[must_use]
    pub fn is_dead(&self) -> bool {
        self.health == 0
    }

    /// Un paso de simulación: control → integración con colisión → suelo y
    /// caída. Ver la doc del módulo para el subset.
    ///
    /// `cfg` se sanitiza internamente (una config con NaN de un mod no
    /// puede corromper la simulación). `dt` se acota a `(0, 0.1]` s.
    pub fn simulate(
        &mut self,
        input: &MoveInput,
        cfg: &PhysicsConfig,
        solid: &dyn SolidProvider,
        dt: f32,
    ) -> StepResult {
        let cfg = cfg.sanitized();
        let dt = if dt.is_finite() && dt > 0.0 {
            dt.min(0.1)
        } else {
            0.0
        };
        let was_on_ground = self.on_ground;
        let mut result = StepResult::default();

        if dt == 0.0 {
            // Sin tiempo: solo refresca el contacto con el suelo.
            self.on_ground = ground_below(
                self.position.x,
                self.position.y,
                self.position.z,
                cfg.half_width,
                cfg.height,
                GROUND_PROBE,
                solid,
            );
            result.on_ground = self.on_ground;
            return result;
        }

        // 1. Control: velocidad horizontal + gravedad + salto.
        self.apply_control(input, &cfg, dt);

        // 2. Integración con colisión (substeps anti-tunneling).
        let displacement = self.velocity * dt;
        let max_comp = displacement
            .x
            .abs()
            .max(displacement.y.abs())
            .max(displacement.z.abs());
        let n = if max_comp <= MAX_SUBSTEP {
            1
        } else {
            ((max_comp / MAX_SUBSTEP).ceil() as usize).clamp(1, MAX_SUBSTEPS)
        };
        let inv = 1.0 / n as f32;
        let sub = V3F::new(
            displacement.x * inv,
            displacement.y * inv,
            displacement.z * inv,
        );
        for _ in 0..n {
            self.move_x(sub.x, &cfg, solid, &mut result);
            self.move_z(sub.z, &cfg, solid, &mut result);
            self.move_y(sub.y, &cfg, solid, &mut result);
        }

        // 3. Contacto con el suelo + tracking de caída/daño.
        let grounded = ground_below(
            self.position.x,
            self.position.y,
            self.position.z,
            cfg.half_width,
            cfg.height,
            GROUND_PROBE,
            solid,
        );
        self.on_ground = grounded;
        result.on_ground = grounded;

        if self.flying {
            // En vuelo no hay daño por caída ni tracking de ápice.
            self.apex_y = None;
            return result;
        }

        if !grounded {
            // En el aire: actualiza el ápice de la caída actual.
            let y = self.position.y;
            self.apex_y = Some(self.apex_y.map_or(y, |a| a.max(y)));
        } else if let Some(apex) = self.apex_y.take() {
            // En el suelo tras una caída: daño si supera el umbral.
            let fall = apex - self.position.y;
            if fall > 0.0 {
                result.fall_distance = fall;
                result.just_landed = !was_on_ground;
                if fall > cfg.fall_damage_min {
                    let extra = fall - cfg.fall_damage_min;
                    let dmg = (extra * cfg.fall_damage_per_block as f32).ceil();
                    if dmg.is_finite() && dmg > 0.0 {
                        result.damage = dmg.min(u16::MAX as f32) as u16;
                        self.hurt(result.damage);
                    }
                }
            }
        }

        result
    }

    /// Control de velocidad: horizontal (suelo directo / aire con aceleración
    /// / fricción) + gravedad + salto.
    fn apply_control(&mut self, input: &MoveInput, cfg: &PhysicsConfig, dt: f32) {
        let mut wish = input.wish;
        wish.y = 0.0;
        let wish_len = (wish.x * wish.x + wish.z * wish.z).sqrt();
        let wish_len = if wish_len.is_finite() { wish_len } else { 0.0 };

        if self.flying {
            // Vuelo: movimiento 3D directo y responsivo.
            let speed = cfg.walk_speed;
            let (wx, wz) = if wish_len > 1e-6 {
                let s = (wish_len.min(1.0) / wish_len) * speed;
                (wish.x * s, wish.z * s)
            } else {
                (0.0, 0.0)
            };
            let up = if input.up.is_finite() {
                input.up.clamp(-1.0, 1.0)
            } else {
                0.0
            };
            self.velocity = V3F::new(wx, up * speed, wz);
            return;
        }

        // Objetivo horizontal (dirección normalizada × velocidad × input).
        let target_speed = cfg.walk_speed * wish_len.min(1.0);
        let (tx, tz) = if wish_len > 1e-6 {
            let s = target_speed / wish_len;
            (wish.x * s, wish.z * s)
        } else {
            (0.0, 0.0)
        };

        if self.on_ground {
            if wish_len > 1e-6 {
                // Suelo con input: movimiento directo (responsivo).
                self.velocity.x = tx;
                self.velocity.z = tz;
            } else {
                // Suelo sin input: fricción hasta pararse.
                self.velocity.x = move_toward(self.velocity.x, 0.0, cfg.ground_friction * dt);
                self.velocity.z = move_toward(self.velocity.z, 0.0, cfg.ground_friction * dt);
            }
        } else {
            // Aire: control limitado hacia el objetivo.
            self.velocity.x = move_toward(self.velocity.x, tx, cfg.air_acceleration * dt);
            self.velocity.z = move_toward(self.velocity.z, tz, cfg.air_acceleration * dt);
            if wish_len <= 1e-6 {
                self.velocity.x = move_toward(self.velocity.x, 0.0, cfg.air_friction * dt);
                self.velocity.z = move_toward(self.velocity.z, 0.0, cfg.air_friction * dt);
            }
        }

        // Gravedad (salvo vuelo, ya tratado arriba).
        self.velocity.y -= cfg.gravity * dt;
        if self.velocity.y < -cfg.terminal_velocity {
            self.velocity.y = -cfg.terminal_velocity;
        }

        // Salto (solo desde el suelo).
        if input.jump && self.on_ground {
            self.velocity.y = cfg.jump_velocity;
        }
    }

    /// Mueve en X amount (con clamp a la cara del vóxel bloqueante).
    fn move_x(
        &mut self,
        amount: f32,
        cfg: &PhysicsConfig,
        solid: &dyn SolidProvider,
        result: &mut StepResult,
    ) {
        if amount == 0.0 {
            return;
        }
        let old = self.position.x;
        let new = old + amount;
        if aabb_solid(
            new,
            self.position.y,
            self.position.z,
            cfg.half_width,
            cfg.height,
            solid,
        ) {
            let eps = crate::collision::COLLIDE_EPS;
            let hw = cfg.half_width;
            if amount > 0.0 {
                let vx = (new + hw - eps).floor() as i32;
                self.position.x = vx as f32 - hw;
            } else {
                let vx = (new - hw + eps).floor() as i32;
                self.position.x = vx as f32 + 1.0 + hw;
            }
            self.velocity.x = 0.0;
            result.hit_wall = true;
            // Verificación: si el clamp no despejó (esquina patológica),
            // revierte el eje (reintentará el próximo subpaso).
            if aabb_solid(
                self.position.x,
                self.position.y,
                self.position.z,
                cfg.half_width,
                cfg.height,
                solid,
            ) {
                self.position.x = old;
            }
        } else {
            self.position.x = new;
        }
    }

    /// Mueve en Z amount (igual patrón que [`Body::move_x`]).
    fn move_z(
        &mut self,
        amount: f32,
        cfg: &PhysicsConfig,
        solid: &dyn SolidProvider,
        result: &mut StepResult,
    ) {
        if amount == 0.0 {
            return;
        }
        let old = self.position.z;
        let new = old + amount;
        if aabb_solid(
            self.position.x,
            self.position.y,
            new,
            cfg.half_width,
            cfg.height,
            solid,
        ) {
            let eps = crate::collision::COLLIDE_EPS;
            let hw = cfg.half_width;
            if amount > 0.0 {
                let vz = (new + hw - eps).floor() as i32;
                self.position.z = vz as f32 - hw;
            } else {
                let vz = (new - hw + eps).floor() as i32;
                self.position.z = vz as f32 + 1.0 + hw;
            }
            self.velocity.z = 0.0;
            result.hit_wall = true;
            if aabb_solid(
                self.position.x,
                self.position.y,
                self.position.z,
                cfg.half_width,
                cfg.height,
                solid,
            ) {
                self.position.z = old;
            }
        } else {
            self.position.z = new;
        }
    }

    /// Mueve en Y amount: aterrizar (suelo) o chocar la cabeza (techo).
    fn move_y(
        &mut self,
        amount: f32,
        cfg: &PhysicsConfig,
        solid: &dyn SolidProvider,
        result: &mut StepResult,
    ) {
        if amount == 0.0 {
            return;
        }
        let old = self.position.y;
        let new = old + amount;
        if aabb_solid(
            self.position.x,
            new,
            self.position.z,
            cfg.half_width,
            cfg.height,
            solid,
        ) {
            let eps = crate::collision::COLLIDE_EPS;
            if amount < 0.0 {
                // Cayendo: apoya los pies sobre la cara superior del vóxel.
                let vy = (new + eps).floor() as i32;
                self.position.y = vy as f32 + 1.0;
                self.velocity.y = 0.0;
            } else {
                // Subiendo: la cabeza queda bajo la cara inferior del vóxel.
                let vy = (new + cfg.height - eps).floor() as i32;
                self.position.y = vy as f32 - cfg.height;
                self.velocity.y = 0.0;
                result.hit_ceiling = true;
            }
            if aabb_solid(
                self.position.x,
                self.position.y,
                self.position.z,
                cfg.half_width,
                cfg.height,
                solid,
            ) {
                self.position.y = old;
                self.velocity.y = 0.0;
            }
        } else {
            self.position.y = new;
        }
    }
}

/// Sonda de suelo (bloques): tolerancia de "apoyado" (snapping).
const GROUND_PROBE: f32 = 0.1;

/// Move `current` hacia `target` como máximo `max_delta` (sin pasar).
fn move_toward(current: f32, target: f32, max_delta: f32) -> f32 {
    if !max_delta.is_finite() || max_delta <= 0.0 {
        return current;
    }
    let diff = target - current;
    if diff.abs() <= max_delta {
        target
    } else if diff > 0.0 {
        current + max_delta
    } else {
        current - max_delta
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lcore::V3S;

    /// Provider de prueba: vóxeles sólidos dados + un suelo infinito en
    /// `floor_y` (para pruebas de caída/aterrizaje sin construir bloques).
    struct TestWorld {
        solids: Vec<V3S>,
        floor_y: Option<i16>,
    }
    impl SolidProvider for TestWorld {
        fn is_solid(&self, pos: V3S) -> bool {
            if self.solids.contains(&pos) {
                return true;
            }
            if let Some(fy) = self.floor_y {
                if pos.y == fy {
                    return true;
                }
            }
            false
        }
    }

    fn floor_world(floor_y: i16) -> TestWorld {
        TestWorld {
            solids: vec![],
            floor_y: Some(floor_y),
        }
    }

    #[test]
    fn body_new_is_standing_with_full_health() {
        let b = Body::new(V3F::new(0.5, 5.0, 0.5));
        assert_eq!(b.health, DEFAULT_MAX_HEALTH);
        assert!(!b.on_ground);
        assert!(!b.flying);
        assert_eq!(b.velocity, V3F::ZERO);
    }

    #[test]
    fn gravity_pulls_down_and_lands_on_floor() {
        let cfg = PhysicsConfig::default();
        let world = floor_world(0); // suelo: vóxeles con y == 0 (cara superior y=1)
        let mut b = Body::new(V3F::new(0.5, 5.0, 0.5));
        // Simula hasta aterrizar (o timeout).
        let mut landed = false;
        for _ in 0..200 {
            let r = b.simulate(&MoveInput::NONE, &cfg, &world, 0.05);
            if r.on_ground {
                landed = true;
                break;
            }
        }
        assert!(landed, "el cuerpo debe caer y aterrizar");
        // Los pies quedan sobre la cara superior del suelo (y = 1).
        assert!(
            (b.position.y - 1.0).abs() < 0.11,
            "pies en la cara del suelo: y={}",
            b.position.y
        );
        assert!(b.on_ground);
        assert_eq!(b.velocity.y, 0.0, "velocidad vertical nula al aterrizar");
    }

    #[test]
    fn no_tunneling_at_high_speed() {
        let cfg = PhysicsConfig::default();
        let world = floor_world(0);
        let mut b = Body::new(V3F::new(0.5, 30.0, 0.5));
        // Velocidad inicial enorme hacia abajo (más allá de terminal): el
        // substep no debe atravesar el suelo de 1 vóxel.
        b.velocity.y = -200.0;
        let mut landed = false;
        for _ in 0..400 {
            let r = b.simulate(&MoveInput::NONE, &cfg, &world, 0.1);
            if r.on_ground {
                landed = true;
                break;
            }
            // Seguridad: no debe atravesar y < 0.
            assert!(b.position.y > -1.0, "tunneling: y={}", b.position.y);
        }
        assert!(landed, "debe aterrizar sin atravesar el suelo");
        assert!(
            b.position.y >= 0.9,
            "quedó sobre el suelo: y={}",
            b.position.y
        );
    }

    #[test]
    fn wall_blocks_horizontal_movement() {
        let cfg = PhysicsConfig::default();
        // Muro en el vóxel (1, 1, 0) —la fila SOBRE el suelo— (cara izquierda
        // x=1); suelo en y=0 (cara superior y=1). El cuerpo (pies en y=1)
        // choca con el muro al caminar hacia +X.
        let world = TestWorld {
            solids: vec![V3S::new(1, 1, 0)],
            floor_y: Some(0),
        };
        let mut b = Body::new(V3F::new(0.5, 1.0, 0.5));
        b.on_ground = true;
        // Empuja hacia +X durante mucho tiempo.
        let input = MoveInput::walk(V3F::new(1.0, 0.0, 0.0));
        let mut hit = false;
        for _ in 0..100 {
            let r = b.simulate(&input, &cfg, &world, 0.05);
            if r.hit_wall {
                hit = true;
            }
            // La cara derecha (x + hw) no debe pasar de x=1.
            assert!(
                b.position.x + cfg.half_width <= 1.0 + 1e-3,
                "atravesó el muro: x={}",
                b.position.x
            );
        }
        assert!(hit, "debe reportar golpe con el muro");
    }

    #[test]
    fn ceiling_stops_upward_movement() {
        let cfg = PhysicsConfig::default();
        // Techo en el vóxel (0, 3, 0) (cara inferior y=3); suelo en y=0.
        let world = TestWorld {
            solids: vec![V3S::new(0, 3, 0)],
            floor_y: Some(0),
        };
        let mut b = Body::new(V3F::new(0.5, 1.0, 0.5));
        b.on_ground = true;
        // Salta repetidamente; la cabeza (y + height = 1+1.8=2.8) no debe
        // pasar del techo (y=3).
        let input = MoveInput {
            jump: true,
            ..MoveInput::NONE
        };
        let mut hit = false;
        for _ in 0..200 {
            let r = b.simulate(&input, &cfg, &world, 0.05);
            if r.hit_ceiling {
                hit = true;
            }
            assert!(
                b.position.y + cfg.height <= 3.0 + 1e-3,
                "cabeza atraviesa el techo: y={}",
                b.position.y
            );
        }
        assert!(hit, "debe reportar golpe con el techo");
    }

    #[test]
    fn jump_reaches_about_expected_height_and_lands() {
        let cfg = PhysicsConfig::default();
        let world = floor_world(0);
        let mut b = Body::new(V3F::new(0.5, 1.0, 0.5));
        b.on_ground = true;
        // Salta.
        let r = b.simulate(
            &MoveInput {
                jump: true,
                ..MoveInput::NONE
            },
            &cfg,
            &world,
            0.05,
        );
        assert!(r.on_ground || b.velocity.y > 0.0, "el salto despegó");
        // Sube hasta ~1.27 bloques (jump²/2g) y vuelve a aterrizar.
        let mut max_y = b.position.y;
        let mut landed_again = false;
        for _ in 0..200 {
            let r = b.simulate(&MoveInput::NONE, &cfg, &world, 0.05);
            max_y = max_y.max(b.position.y);
            if r.on_ground {
                landed_again = true;
                break;
            }
        }
        let height = max_y - 1.0;
        assert!(
            (0.8..1.8).contains(&height),
            "altura de salto razonable (~1.27): {height}"
        );
        assert!(landed_again, "debe volver a aterrizar");
    }

    #[test]
    fn fall_damage_above_threshold() {
        let cfg = PhysicsConfig {
            fall_damage_min: 4.0,
            fall_damage_per_block: 2,
            ..PhysicsConfig::default()
        };
        let world = floor_world(0);
        // Caye desde y=20 (caída ~19 bloques > 4): daño = (19-4)*2 = 30 → satura a la vida.
        let mut b = Body::new(V3F::new(0.5, 20.0, 0.5));
        let mut total_damage = 0u16;
        for _ in 0..400 {
            let r = b.simulate(&MoveInput::NONE, &cfg, &world, 0.05);
            total_damage = total_damage.saturating_add(r.damage);
            if r.on_ground && r.just_landed {
                break;
            }
        }
        assert!(total_damage > 0, "caída larga hace daño: {total_damage}");
        assert!(b.health < DEFAULT_MAX_HEALTH, "la vida bajó: {}", b.health);
    }

    #[test]
    fn short_fall_does_no_damage() {
        let cfg = PhysicsConfig::default();
        let world = floor_world(0);
        // Caye desde y=3 (caída ~2 < 4): sin daño.
        let mut b = Body::new(V3F::new(0.5, 3.0, 0.5));
        let mut damage = 0u16;
        for _ in 0..200 {
            let r = b.simulate(&MoveInput::NONE, &cfg, &world, 0.05);
            damage = damage.saturating_add(r.damage);
            if r.on_ground {
                break;
            }
        }
        assert_eq!(damage, 0, "caída corta no daña");
        assert_eq!(b.health, DEFAULT_MAX_HEALTH);
    }

    #[test]
    fn flying_ignores_gravity_and_moves_vertically() {
        let cfg = PhysicsConfig::default();
        let world = floor_world(0);
        let mut b = Body::new(V3F::new(0.5, 1.0, 0.5));
        b.flying = true;
        // Input hacia arriba: sube sin gravedad.
        let input = MoveInput {
            wish: V3F::ZERO,
            jump: false,
            up: 1.0,
        };
        let y0 = b.position.y;
        for _ in 0..10 {
            b.simulate(&input, &cfg, &world, 0.05);
        }
        assert!(b.position.y > y0, "el vuelo sube con up=1");
        // Sin input: se mantiene (sin caer).
        let y1 = b.position.y;
        for _ in 0..10 {
            b.simulate(&MoveInput::NONE, &cfg, &world, 0.05);
        }
        assert!(
            (b.position.y - y1).abs() < 1e-3,
            "en vuelo sin input no cae"
        );
    }

    #[test]
    fn friction_stops_the_body_on_ground() {
        let cfg = PhysicsConfig::default();
        let world = floor_world(0);
        let mut b = Body::new(V3F::new(0.5, 1.0, 0.5));
        b.on_ground = true;
        b.velocity.x = 4.0;
        // Sin input: la fricción lo detiene.
        for _ in 0..100 {
            b.simulate(&MoveInput::NONE, &cfg, &world, 0.05);
        }
        assert!(
            b.velocity.x.abs() < 1e-3,
            "la fricción detiene: vx={}",
            b.velocity.x
        );
    }

    #[test]
    fn nan_config_is_sanitized_not_propagated() {
        let cfg = PhysicsConfig {
            gravity: f32::NAN,
            ..PhysicsConfig::default()
        };
        let world = floor_world(0);
        let mut b = Body::new(V3F::new(0.5, 5.0, 0.5));
        for _ in 0..200 {
            b.simulate(&MoveInput::NONE, &cfg, &world, 0.05);
            assert!(b.position.y.is_finite(), "posición finita con config NaN");
            assert!(b.velocity.x.is_finite() && b.velocity.y.is_finite());
            if b.on_ground {
                break;
            }
        }
        assert!(b.on_ground, "atterra pese a la config NaN");
    }

    #[test]
    fn zero_dt_does_nothing_but_refreshes_ground() {
        let cfg = PhysicsConfig::default();
        let world = floor_world(0);
        let mut b = Body::new(V3F::new(0.5, 1.0, 0.5));
        let r = b.simulate(&MoveInput::NONE, &cfg, &world, 0.0);
        assert_eq!(b.position.y, 1.0, "dt=0 no mueve");
        assert!(
            r.on_ground,
            "dt=0 refresca el suelo (está a 1.0 sobre y=0... probe 0.1)"
        );
    }
}
