//! Registro de entidades del servidor (ola A3): entidades nombradas con
//! cuerpo físico ([`lphys`]) que el tick de mundo simula (gravedad +
//! colisión + caída) y cuyo estado despacha a los mods como eventos de IA
//! ([`lmods::api::ModEvent::EntityTick`] /
//! [`lmods::api::ModEvent::EntityDamage`]).
//!
//! # Modelo
//!
//! Una [`Entity`] es un [`lphys::Body`] (posición/velocidad/vida/vuelo) +
//! una etiqueta `kind` + un [`PhysicsOverride`] (lo que el comando
//! `set_physics` de un mod ajusta: gravedad, salto, velocidad, vuelo). El
//! [`EntityRegistry`] las guarda por NOMBRE ([`BTreeMap`] = orden
//! determinista de tick/iteración) y es la autoridad server-side: los mods
//! las controlan por comandos validados ([`lmods::api::ModCommand`]) y las
//! leen por [`lmods::api::ModQuery::GetEntity`]; nunca tocan el `Body`
//! directamente.
//!
//! # Simulación
//!
//! [`EntityRegistry::tick`] avanza cada entidad `dtime` segundos con
//! [`lphys::Body::simulate`] contra un [`lphys::SolidProvider`] (el host
//! pasa [`lphys::MapSolid`] sobre el `Map` del servidor). Las entidades no
//! tienen input propio (les actúa la gravedad + colisión); su movimiento lo
//! dan los mods vía `set_entity_velocity` en respuesta a `on_entity_tick`
//! (esa es la IA: el "cerebro" vive en Luau, el "cuerpo" en Rust — el modelo
//! de jaula de `lmods`). El tick devuelve un [`EntityTickInfo`] por entidad
//! (posición, suelo, vida, daño por caída de ese tick) para que el host
//! despache los eventos.
//!
//! Determinista: mismo estado + mismo `dtime` + mismo mundo → misma salida
//! (iteración por `BTreeMap`, sin azar/reloj). Sin pánicos.
//!
//! # Subset documentado (ola A3)
//!
//! - Las entidades "muertas" (vida 0) NO se eliminan solas: quedan inertes
//!   con vida 0 (la limpieza por `remove_entity` o una política del game
//!   layer llega después).
//! - Sin física de fluidos ni IA por defecto (la IA la dan los mods).
//! - El registro no se persiste aún (efímero por sesión, como el resto del
//!   estado en memoria del servidor).

use std::collections::BTreeMap;

use lcore::{V3F, V3S};
use lphys::{Body, MapSolid, MoveInput, PhysicsConfig, SolidProvider};

/// Override de física por entidad (lo ajusta el comando `set_physics`).
///
/// Los valores son el estado COMPLETO del override (no parciales): el host
/// los proyecta sobre el [`PhysicsConfig`] base en cada tick.
#[derive(Clone, Debug, PartialEq)]
pub struct PhysicsOverride {
    /// Gravedad (bloques/seg², + hacia abajo; 0 = flotante, − = "lluvia
    /// hacia arriba").
    pub gravity: f32,
    /// Velocidad de salto (bloques/segundo).
    pub jump: f32,
    /// Velocidad de movimiento (bloques/segundo).
    pub speed: f32,
    /// Vuelo (sin gravedad, movimiento 3D directo).
    pub flying: bool,
}

impl Default for PhysicsOverride {
    /// Override neutral: gravedad/salto/velocidad por defecto de
    /// [`PhysicsConfig`], sin vuelo.
    fn default() -> Self {
        let cfg = PhysicsConfig::default();
        Self {
            gravity: cfg.gravity,
            jump: cfg.jump_velocity,
            speed: cfg.walk_speed,
            flying: false,
        }
    }
}

impl PhysicsOverride {
    /// Proyecta el override sobre el [`PhysicsConfig`] base (gravedad/salto/
    /// velocidad) y lo sanitiza. El vuelo vive en el [`Body`] (no en el
    /// config), lo aplica el host desde [`PhysicsOverride::flying`].
    #[must_use]
    pub fn apply_to(&self, base: PhysicsConfig) -> PhysicsConfig {
        PhysicsConfig {
            gravity: self.gravity,
            jump_velocity: self.jump,
            walk_speed: self.speed,
            ..base
        }
        .sanitized()
    }
}

/// Una entidad del servidor: cuerpo físico + tipo + override de física.
#[derive(Clone, Debug)]
pub struct Entity {
    /// Etiqueta de tipo (la dio el mod al spawnear; libre).
    pub kind: String,
    /// Cuerpo físico (posición de los pies, velocidad, vida, vuelo).
    pub body: Body,
    /// Override de física efectivo.
    pub physics: PhysicsOverride,
}

/// Info de una entidad tras un tick (para despachar eventos de IA).
#[derive(Clone, Debug, PartialEq)]
pub struct EntityTickInfo {
    /// Nombre de la entidad.
    pub name: String,
    /// Posición de los pies en coordenadas de bloque (el bloque que
    /// contiene los pies).
    pub pos: V3S,
    /// ¿Apoyada en el suelo?
    pub on_ground: bool,
    /// Vida actual.
    pub health: u16,
    /// Daño por caída aplicado en este tick (0 si no hubo).
    pub damage: u16,
}

/// Registro de entidades nombradas (autoridad server-side, ola A3).
#[derive(Clone, Debug)]
pub struct EntityRegistry {
    entities: BTreeMap<String, Entity>,
    base: PhysicsConfig,
}

impl Default for EntityRegistry {
    fn default() -> Self {
        Self::new(PhysicsConfig::default())
    }
}

impl EntityRegistry {
    /// Registro vacío sobre el [`PhysicsConfig`] base (del que derivan los
    /// overrides por defecto de las entidades nuevas y su vida máxima).
    #[must_use]
    pub fn new(base: PhysicsConfig) -> Self {
        Self {
            entities: BTreeMap::new(),
            base: base.sanitized(),
        }
    }

    /// El config base (vida máxima, defaults de las entidades nuevas).
    #[must_use]
    pub fn base_config(&self) -> &PhysicsConfig {
        &self.base
    }

    /// Spawnnea una entidad `name` de tipo `kind` con los pies en el
    /// centro-infondo de la celda de bloque `pos` (vida =
    /// [`PhysicsConfig::max_health`] del base). `Err` si `name` está vacío o
    /// ya existe (los nombres son únicos; el host lo deniega y loguea).
    pub fn spawn(&mut self, name: &str, kind: &str, pos: V3S) -> Result<(), String> {
        if name.is_empty() {
            return Err("entity name must not be empty".into());
        }
        if self.entities.contains_key(name) {
            return Err(format!("entity '{name}' already exists"));
        }
        let mut body = Body::new(spawn_position(pos));
        body.health = self.base.max_health;
        let physics = PhysicsOverride::default();
        body.flying = physics.flying;
        self.entities.insert(
            name.to_string(),
            Entity {
                kind: kind.to_string(),
                body,
                physics,
            },
        );
        Ok(())
    }

    /// Elimina una entidad; `true` si existió.
    pub fn remove(&mut self, name: &str) -> bool {
        self.entities.remove(name).is_some()
    }

    /// Acceso inmutable a una entidad.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&Entity> {
        self.entities.get(name)
    }

    /// Snapshot de solo lectura de una entidad (para
    /// [`lmods::api::ModQuery::GetEntity`]); `None` si no existe.
    #[must_use]
    pub fn snapshot(&self, name: &str) -> Option<lmods::api::EntityState> {
        let e = self.entities.get(name)?;
        Some(lmods::api::EntityState {
            name: name.to_string(),
            kind: e.kind.clone(),
            pos: feet_block(e.body.position),
            vel: e.body.velocity,
            health: e.body.health,
            on_ground: e.body.on_ground,
        })
    }

    /// Nombres de las entidades cargadas (orden determinista).
    #[must_use]
    pub fn names(&self) -> Vec<String> {
        self.entities.keys().cloned().collect()
    }

    /// Posiciones de los pies de todas las entidades en bloques (orden
    /// determinista), para la simulación visual (cámaras vinculadas y
    /// emisores anclados; ola A4).
    #[must_use]
    pub fn visual_positions(&self) -> Vec<(String, [f32; 3])> {
        self.entities
            .iter()
            .map(|(name, entity)| {
                (
                    name.clone(),
                    [
                        entity.body.position.x,
                        entity.body.position.y,
                        entity.body.position.z,
                    ],
                )
            })
            .collect()
    }

    /// Número de entidades.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entities.len()
    }

    /// ¿Registro vacío?
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entities.is_empty()
    }

    /// Teletransporta una entidad a la celda `pos` (pies en el
    /// centro-infondo); `true` si existía. Reinicia velocidad y suelo.
    pub fn teleport(&mut self, name: &str, pos: V3S) -> bool {
        match self.entities.get_mut(name) {
            Some(e) => {
                e.body.position = spawn_position(pos);
                e.body.velocity = V3F::ZERO;
                e.body.on_ground = false;
                true
            }
            None => false,
        }
    }

    /// Fija la velocidad de una entidad (impulso directo de la IA); `true`
    /// si existía. Componentes no finitos → 0 (una IA con NaN no corrompe el
    /// cuerpo).
    pub fn set_velocity(&mut self, name: &str, vx: f32, vy: f32, vz: f32) -> bool {
        match self.entities.get_mut(name) {
            Some(e) => {
                e.body.velocity = V3F::new(
                    if vx.is_finite() { vx } else { 0.0 },
                    if vy.is_finite() { vy } else { 0.0 },
                    if vz.is_finite() { vz } else { 0.0 },
                );
                true
            }
            None => false,
        }
    }

    /// Aplica el override de física `physics` a una entidad; `true` si
    /// existía. Sincroniza `flying` con el cuerpo.
    pub fn set_physics(&mut self, name: &str, physics: PhysicsOverride) -> bool {
        match self.entities.get_mut(name) {
            Some(e) => {
                e.body.flying = physics.flying;
                e.physics = physics;
                true
            }
            None => false,
        }
    }

    /// Aplica daño a una entidad; devuelve su vida restante (`None` si no
    /// existía). El daño satura a 0 (subset v1: muerta-but-inerte).
    pub fn damage(&mut self, name: &str, amount: u16) -> Option<u16> {
        let e = self.entities.get_mut(name)?;
        e.body.hurt(amount);
        Some(e.body.health)
    }

    /// Cura una entidad hasta `self.base.max_health`; `None` si no existía.
    pub fn heal(&mut self, name: &str, amount: u16) -> Option<u16> {
        let e = self.entities.get_mut(name)?;
        e.body.heal(amount, self.base.max_health);
        Some(e.body.health)
    }

    /// Simula todas las entidades `dtime` segundos contra `solid` (orden
    /// determinista de `BTreeMap`). Devuelve un [`EntityTickInfo`] por
    /// entidad. El config efectivo de cada entidad es su override proyectado
    /// sobre el base; el vuelo lo aporta [`Body`](lphys::Body).
    pub fn tick(&mut self, dtime: f32, solid: &dyn SolidProvider) -> Vec<EntityTickInfo> {
        let dtime = if dtime.is_finite() && dtime > 0.0 {
            dtime.min(0.1)
        } else {
            0.0
        };
        let names: Vec<String> = self.entities.keys().cloned().collect();
        let mut out = Vec::with_capacity(names.len());
        for name in names {
            let Some(entity) = self.entities.get_mut(&name) else {
                continue;
            };
            let cfg = entity.physics.apply_to(self.base);
            let result = entity.body.simulate(&MoveInput::NONE, &cfg, solid, dtime);
            out.push(EntityTickInfo {
                name,
                pos: feet_block(entity.body.position),
                on_ground: entity.body.on_ground,
                health: entity.body.health,
                damage: result.damage,
            });
        }
        out
    }
}

/// Posición de spawn (pies) desde una celda de bloque: centro horizontal
/// (x+0.5, z+0.5), pies en el fondo de la celda (y+0.0). Si el bloque de
/// abajo es sólido, la entidad queda de pie sobre él.
fn spawn_position(pos: V3S) -> V3F {
    V3F::new(pos.x as f32 + 0.5, pos.y as f32, pos.z as f32 + 0.5)
}

/// El bloque que contiene los pies `position` (coordenadas de bloque, floor).
fn feet_block(position: V3F) -> V3S {
    V3S::new(
        position.x.floor() as i16,
        position.y.floor() as i16,
        position.z.floor() as i16,
    )
}

/// Adaptador de conveniencia: [`MapSolid`] sobre un `Map` + contents ya
/// prestados (el host lo usa con sus locks ya tomados).
#[must_use]
pub fn solid_provider<'a>(
    map: &'a lmap::Map,
    contents: &'a lmap::ContentDefinitions,
) -> MapSolid<'a> {
    MapSolid::new(map, contents)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Mundo de prueba: suelo infinito en `floor_y` (vóxeles sólidos) +
    /// muros opcionales. Provider directo (sin Map) para pruebas puras.
    struct TestSolid {
        floor_y: i16,
        walls: Vec<V3S>,
    }
    impl SolidProvider for TestSolid {
        fn is_solid(&self, pos: V3S) -> bool {
            pos.y == self.floor_y || self.walls.contains(&pos)
        }
    }

    fn ground() -> TestSolid {
        TestSolid {
            floor_y: 0,
            walls: vec![],
        }
    }

    #[test]
    fn spawn_is_unique_and_starts_at_full_health() {
        let mut reg = EntityRegistry::default();
        assert!(reg.is_empty());
        reg.spawn("golem", "mobs:stone", V3S::new(3, 5, 3))
            .expect("spawn");
        assert_eq!(reg.len(), 1);
        assert_eq!(reg.names(), vec!["golem".to_string()]);
        // Nombre duplicado → Err.
        assert!(reg.spawn("golem", "otro", V3S::ZERO).is_err());
        // Nombre vacío → Err.
        assert!(reg.spawn("", "x", V3S::ZERO).is_err());
        let e = reg.get("golem").expect("existe");
        assert_eq!(e.kind, "mobs:stone");
        assert_eq!(e.body.health, PhysicsConfig::default().max_health);
        // Pies en el centro-infondo de la celda (3,5,3).
        assert!((e.body.position.x - 3.5).abs() < 1e-4);
        assert!((e.body.position.y - 5.0).abs() < 1e-4);
        assert!((e.body.position.z - 3.5).abs() < 1e-4);
    }

    #[test]
    fn spawned_entity_falls_and_lands_on_the_ground() {
        let mut reg = EntityRegistry::default();
        reg.spawn("golem", "mobs:stone", V3S::new(0, 10, 0))
            .expect("spawn");
        let solid = ground();
        let mut landed = false;
        for _ in 0..200 {
            let infos = reg.tick(0.05, &solid);
            assert_eq!(infos.len(), 1);
            if infos[0].on_ground {
                landed = true;
                break;
            }
        }
        assert!(landed, "la entidad debe caer y aterrizar");
        let snap = reg.snapshot("golem").expect("snapshot");
        assert!(snap.on_ground);
        // Suelo en y=0 (cara superior y=1): los pies quedan en y≈1 → bloque y=1.
        assert_eq!(snap.pos.y, 1, "pies sobre la cara del suelo (y=1)");
    }

    #[test]
    fn long_fall_deals_damage_and_reports_it() {
        let mut reg = EntityRegistry::default();
        reg.spawn("golem", "mobs:stone", V3S::new(0, 30, 0))
            .expect("spawn");
        let solid = ground();
        let mut total_damage = 0u16;
        for _ in 0..400 {
            let infos = reg.tick(0.05, &solid);
            total_damage = total_damage.saturating_add(infos[0].damage);
            if infos[0].on_ground {
                break;
            }
        }
        assert!(total_damage > 0, "caída larga hace daño: {total_damage}");
        let snap = reg.snapshot("golem").expect("snapshot");
        assert!(
            snap.health < PhysicsConfig::default().max_health,
            "la vida bajó: {}",
            snap.health
        );
    }

    #[test]
    fn teleport_velocity_damage_and_removal() {
        let mut reg = EntityRegistry::default();
        reg.spawn("golem", "mobs:stone", V3S::new(0, 5, 0))
            .expect("spawn");

        // Teletransporte: reposiciona (pies en el centro-infondo de la celda).
        assert!(reg.teleport("golem", V3S::new(7, 9, 7)));
        let e = reg.get("golem").expect("existe");
        assert!((e.body.position.x - 7.5).abs() < 1e-4);
        assert!((e.body.position.y - 9.0).abs() < 1e-4);
        assert!(!reg.teleport("fantasma", V3S::ZERO), "inexistente → false");

        // Velocidad (impulso hacia arriba).
        assert!(reg.set_velocity("golem", 1.0, 2.0, 3.0));
        let e = reg.get("golem").expect("existe");
        assert_eq!(e.body.velocity, V3F::new(1.0, 2.0, 3.0));
        // Velocidad con NaN → sanitizada a 0.
        assert!(reg.set_velocity("golem", f32::NAN, 1.0, f32::INFINITY));
        let e = reg.get("golem").expect("existe");
        assert_eq!(e.body.velocity.x, 0.0);
        assert_eq!(e.body.velocity.z, 0.0);

        // Daño: resta vida (satura a 0).
        let before = reg.snapshot("golem").expect("snap").health;
        let after = reg.damage("golem", 5).expect("existe");
        assert_eq!(after, before.saturating_sub(5));
        assert_eq!(reg.damage("golem", 1000), Some(0), "satura a 0");
        assert!(reg.damage("fantasma", 5).is_none());

        // Curación (satura a max_health).
        let healed = reg.heal("golem", 3).expect("existe");
        assert!(healed > 0);
        assert_eq!(
            reg.heal("golem", 1000),
            Some(PhysicsConfig::default().max_health)
        );

        // Eliminación.
        assert!(reg.remove("golem"));
        assert!(!reg.remove("golem"), "ya no existe");
        assert!(reg.is_empty());
    }

    #[test]
    fn set_physics_changes_gravity_and_flying() {
        let mut reg = EntityRegistry::default();
        reg.spawn("golem", "mobs:stone", V3S::new(0, 5, 0))
            .expect("spawn");
        // Gravedad cero + vuelo: la entidad NO cae.
        assert!(reg.set_physics(
            "golem",
            PhysicsOverride {
                gravity: 0.0,
                jump: 5.0,
                speed: 4.0,
                flying: true,
            }
        ));
        let solid = ground();
        let y0 = reg.get("golem").expect("existe").body.position.y;
        for _ in 0..20 {
            reg.tick(0.05, &solid);
        }
        let e = reg.get("golem").expect("existe");
        assert!(e.body.flying);
        assert!(
            (e.body.position.y - y0).abs() < 1e-3,
            "gravedad 0 + vuelo: no cae (y {}/ {})",
            e.body.position.y,
            y0
        );
        assert!(!reg.set_physics("fantasma", PhysicsOverride::default()));
    }

    #[test]
    fn tick_is_deterministic() {
        let solid_a = ground();
        let mut reg_a = EntityRegistry::default();
        reg_a.spawn("a", "k", V3S::new(1, 20, 1)).expect("spawn");
        reg_a.spawn("b", "k", V3S::new(-3, 25, 2)).expect("spawn");
        let mut reg_b = reg_a.clone();
        let mut trace_a = Vec::new();
        let mut trace_b = Vec::new();
        for _ in 0..50 {
            trace_a.push(reg_a.tick(0.05, &solid_a));
            trace_b.push(reg_b.tick(0.05, &solid_a));
        }
        assert_eq!(trace_a, trace_b, "mismo estado + mundo → misma simulación");
    }

    #[test]
    fn snapshot_reflects_state() {
        let mut reg = EntityRegistry::default();
        reg.spawn("golem", "mobs:stone", V3S::new(2, 8, 2))
            .expect("spawn");
        let snap = reg.snapshot("golem").expect("snapshot");
        assert_eq!(snap.name, "golem");
        assert_eq!(snap.kind, "mobs:stone");
        assert_eq!(snap.pos, V3S::new(2, 8, 2));
        assert_eq!(snap.health, PhysicsConfig::default().max_health);
        assert!(!snap.on_ground);
        assert!(reg.snapshot("fantasma").is_none());
    }
}
