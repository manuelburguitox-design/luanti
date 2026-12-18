//! Iluminación completa (fase 5): [`propagate_light`] y el empaquetado de
//! luz en `param1`.
//!
//! # `param1`: dos nibbles de luz (verificado upstream)
//!
//! `src/mapnode.h` (upstream `luanti-org/luanti`, master) guarda dos
//! valores de luz de 4 bits en `MapNode::param1`: la luz **diurna** en los
//! bits 0..3 y la **nocturna** en los bits 4..7:
//!
//! ```cpp
//! inline void setLight(LightBank bank, u8 a_light, ContentLightingFlags f)
//!     noexcept
//! {
//!     if (!f.has_light)
//!         return;
//!     if (bank == LIGHTBANK_DAY) {
//!         param1 &= 0xf0;
//!         param1 |= a_light & 0x0f;
//!     } else {
//!         assert(bank == LIGHTBANK_NIGHT);
//!         param1 &= 0x0f;
//!         param1 |= (a_light & 0x0f)<<4;
//!     }
//! }
//! ```
//!
//! [`pack_param1`] y [`unpack_param1_day`]/[`unpack_param1_night`] replican
//! ese layout. [`propagate_light`] escribe ambos nibbles con la luz diurna
//! (la nocturna **copia** a la diurna); la mezcla día/noche del ciclo de
//! fase 6 la aplica [`crate::daynight::visible_light`] al consultar el mapa.
//!
//! # `LIGHT_MAX` (verificado upstream)
//!
//! `src/light.h` (upstream, master):
//!
//! ```cpp
//! #define LIGHT_MAX 14
//! // Light is stored as 4 bits, thus 15 is the maximum.
//! // This brightness is reserved for sunlight
//! #define LIGHT_SUN 15
//! ```
//!
//! Diferencia documentada con upstream: este motor guarda el sol directo
//! como [`LIGHT_MAX`] (14) en ambos nibbles, no como `LIGHT_SUN` (15) como
//! haría upstream en el nibble diurno (el contrato de wave-2 lo fija así y
//! el renderizador —fase 6— decidirá si necesita `LIGHT_SUN`).
//!
//! # Algoritmo de [`propagate_light`]
//!
//! 1. **Luz solar**: columnas verticales desde `y = 15` hacia abajo hasta el
//!    primer nodo opaco → [`LIGHT_MAX`]. Reutiliza [`compute_sunlight`]
//!    (mismo barrido por columna, paralelizado con rayon). Opaco =
//!    contenido registrado y `solid`; **no registrado → opaco** (mismo
//!    default seguro que [`is_opaque_from_contents`]).
//! 2. **Emisores**: todo contenido no opaco con `light_source > 0` inyecta
//!    `min(light_source, LIGHT_MAX)` (clamp defensivo: el registro documenta
//!    `0..=14`, pero un valor mayor no debe corromper `param1`).
//! 3. **Propagación lateral**: BFS (cola FIFO, orden de vecinos fijo) desde
//!    todos los nodos con luz > 0; cada vecino no opaco recibe
//!    `luz - 1` (atenuación mínima 0: un nodo con luz 1 no ilumina a nadie).
//!    Los nodos opacos no reciben ni propagan luz.
//! 4. **Escritura**: `param1 = pack(day, day)` en TODOS los nodos; los
//!    opacos quedan en 0. `param0`/`param2` se preservan intactos.
//!
//! # Saturación
//!
//! [`propagate_light`] **clamp** a [`LIGHT_MAX`]: el sol directo y los
//! emisores con `light_source > LIGHT_MAX` se limitan a 14. En cambio
//! [`pack_param1`] **asume entradas ≤ 15** y trunca a 4 bits (un valor
//! mayor se trunca al nibble); esa ruta es inalcanzable desde
//! `propagate_light`, que nunca produce valores > 14.
//!
//! # Paralelismo y determinismo
//!
//! * La fase solar es paralela (rayon dentro de [`compute_sunlight`]).
//! * El BFS es **secuencial**: es inherentemente dependiente por niveles y
//!   sobre 4096 nodos el coste de sincronizar una frontera paralela no se
//!   amortiza; el paralelismo ENTRE bloques lo aporta `lserver` (wave-2).
//! * El resultado es determinista: la siembra de la cola recorre índices en
//!   orden fijo y los vecinos se exploran en un orden fijo
//!   (`+x, -x, +y, -y, +z, -z`), así que dos llamadas iguales producen
//!   `param1` idéntico (testeado).
//!
//! # Subset (documentado)
//!
//! * **La propagación NO cruza bloques**: los bordes se oscurecen
//!   (upstream propaga entre bloques vecinos; entre bloques = fase 6).
//! * **Mezcla día/noche**: [`propagate_light`] escribe ambos nibbles con la
//!   luz diurna; la mezcla la aplica [`crate::daynight::visible_light`]
//!   (ciclo día/noche de fase 6, [`crate::daynight`]).
//! * Opacidad == `solid` del registro (upstream usa `light_propagates` /
//!   `sunlight_propagates` y `has_light` por contenido; ver
//!   `ContentLightingFlags` en `src/mapnode.h`).
//! * Un nodo opaco queda en `param1 = 0` **aunque emita luz**
//!   (`light_source > 0`): en este subset lo sólido bloquea la luz por
//!   completo y no siembra el BFS.
//! * La luz de los emisores no se "desvanece" con la distancia del sol ni
//!   interactúa con el agua (el agua no es `solid` en el registro de
//!   prueba, así que propaga luz: subset de `solid`).
//!
//! # Gate por settings
//!
//! `lserver` (wave-2) aplica [`propagate_light`] solo si el ajuste
//! `lighting.enabled` está activado (default `false`, opt-in — ver
//! `NOTES.md`, fase 5). Este crate es únicamente el mecanismo: no lee
//! ajustes.

use std::collections::VecDeque;

use lcore::{NodeId, MAP_BLOCK_SIZE, V3S};
use lmap::{ContentDefinitions, MapBlock};

use crate::sunlight::{compute_sunlight, is_opaque_from_contents};

/// Lado del bloque en nodos (16), de [`lcore::MAP_BLOCK_SIZE`].
const SIZE: usize = MAP_BLOCK_SIZE as usize;

/// Área del bloque (4096 nodos).
const AREA: usize = SIZE * SIZE * SIZE;

/// Orden fijo de exploración de los 6 vecinos (garantiza determinismo del
/// BFS): `+x, -x, +y, -y, +z, -z`.
const NEIGHBORS: [(i16, i16, i16); 6] = [
    (1, 0, 0),
    (-1, 0, 0),
    (0, 1, 0),
    (0, -1, 0),
    (0, 0, 1),
    (0, 0, -1),
];

/// Luz máxima de un nodo, `LIGHT_MAX` de Luanti: **14**, verificado en
/// `src/light.h` upstream (`luanti-org/luanti`, master):
/// `#define LIGHT_MAX 14`. La luz se guarda en 4 bits y el valor 15
/// (`LIGHT_SUN`) está reservado al sol en upstream; este subset usa
/// [`LIGHT_MAX`] también para el sol directo (documentado en el módulo).
pub const LIGHT_MAX: u8 = 14;

/// Empaqueta la luz en `param1`: nibble bajo = día, nibble alto = noche.
///
/// Replica `MapNode::setLight` de `src/mapnode.h` upstream: el banco
/// `LIGHTBANK_DAY` escribe `a_light & 0x0f` en los bits 0..3 y
/// `LIGHTBANK_NIGHT` escribe `(a_light & 0x0f) << 4` en los bits 4..7.
///
/// # Contrato de saturación
///
/// **Asume entradas ≤ 15** (rango de 4 bits): un valor mayor se trunca al
/// nibble (p. ej. `pack_param1(16, 0) == 0`). [`propagate_light`] nunca
/// produce valores mayores que [`LIGHT_MAX`], así que la truncación es
/// inalcanzable en la práctica; queda documentada como comportamiento.
///
/// [`propagate_light`] llama a esta función con noche == día; la mezcla
/// día/noche la aplica [`crate::daynight::visible_light`] (fase 6).
///
/// # Ejemplo
///
/// ```
/// use llight::{pack_param1, unpack_param1_day, unpack_param1_night, LIGHT_MAX};
///
/// let p = pack_param1(LIGHT_MAX, 5);
/// assert_eq!(p, 0x5e);
/// assert_eq!(unpack_param1_day(p), LIGHT_MAX);
/// assert_eq!(unpack_param1_night(p), 5);
/// ```
pub fn pack_param1(day: u8, night: u8) -> u8 {
    (day & 0x0f) | ((night & 0x0f) << 4)
}

/// Extrae el nibble diurno (bits 0..3) de `param1`.
///
/// Inverso de la mitad de día de [`pack_param1`]
/// (`getLightRaw(LIGHTBANK_DAY, ...)` de `src/mapnode.h` upstream:
/// `param1 & 0x0f`).
pub fn unpack_param1_day(p: u8) -> u8 {
    p & 0x0f
}

/// Extrae el nibble nocturno (bits 4..7) de `param1`.
///
/// Inverso de la mitad de noche de [`pack_param1`]
/// (`getLightRaw(LIGHTBANK_NIGHT, ...)` de `src/mapnode.h` upstream:
/// `(param1 >> 4) & 0x0f`).
pub fn unpack_param1_night(p: u8) -> u8 {
    (p >> 4) & 0x0f
}

/// Calcula la luz diurna de un [`MapBlock`] y la ESCRIBE en `param1`
/// (ambos nibbles = día; la mezcla la aplica [`crate::daynight::visible_light`]).
///
/// Algoritmo (documentado en el módulo): luz solar por columnas
/// (reutilizando [`compute_sunlight`]) → emisores (`light_source`) → BFS
/// de propagación lateral con atenuación `-1` por paso → escritura de
/// `param1` en **todos** los nodos (los opacos quedan en 0). Determinista
/// y sin panicos.
///
/// # Subset
///
/// * La propagación NO cruza bloques (los bordes se oscurecen; entre
///   bloques = fase 6).
/// * Opacidad == `solid` del registro; los contenidos NO registrados son
///   opacos (default seguro, mismo criterio que
///   [`is_opaque_from_contents`]).
/// * Un nodo opaco queda en 0 aunque tenga `light_source > 0`.
/// * El gate por settings (`lighting.enabled`) lo aplica `lserver`
///   (wave-2); esta función es el mecanismo puro.
///
/// # Ejemplo
///
/// ```
/// use lcore::{NodeId, V3S};
/// use llight::{propagate_light, unpack_param1_day, LIGHT_MAX};
/// use lmap::{ContentDefinitions, MapBlock, MapNode};
///
/// let defs = ContentDefinitions::with_test_contents();
///
/// // Bloque todo-aire: la luz solar llega a todos los nodos.
/// let mut block = MapBlock::new();
/// for z in 0..16i16 {
///     for y in 0..16i16 {
///         for x in 0..16i16 {
///             block
///                 .set_node(V3S::new(x, y, z), MapNode::new(NodeId(1)))
///                 .unwrap();
///         }
///     }
/// }
/// propagate_light(&mut block, &defs);
/// let node = block.get_node(V3S::new(0, 0, 0)).unwrap();
/// assert_eq!(unpack_param1_day(node.param1), LIGHT_MAX);
/// ```
pub fn propagate_light(block: &mut MapBlock, contents: &ContentDefinitions) {
    // Fase 0 (serial): opacidad y luz emitida por contenido DISTINTO del
    // bloque (una consulta al registro por contenido, no por nodo); el
    // orden de `ids` es fijo (sort + dedup), así que la consulta es
    // determinista.
    let mut ids: Vec<NodeId> = block.nodes().iter().map(|node| node.content()).collect();
    ids.sort_unstable();
    ids.dedup();
    let info: Vec<(bool, u8)> = ids.iter().map(|&id| content_info(contents, id)).collect();

    // Fase 1 (paralela dentro): luz solar por columnas verticales,
    // reutilizando compute_sunlight (rayon sobre las 256 columnas, sin
    // races y determinista).
    let is_opaque = is_opaque_from_contents(contents);
    let mask = compute_sunlight(block, &is_opaque);

    // Fase 2 (serial): arrays por nodo con la luz inicial. Los opacos
    // quedan a 0; el resto recibe la luz solar (LIGHT_MAX) o la del
    // emisor (clamp a LIGHT_MAX), quedándose con el máximo.
    let mut opaque = vec![false; AREA];
    let mut light = vec![0u8; AREA];
    for (i, node) in block.nodes().iter().enumerate() {
        let (is_opaque_node, emit) = match ids.binary_search(&node.content()) {
            Ok(pos) => info[pos],
            // Inalcanzable: todo contenido del bloque está en `ids`. Se usa
            // igualmente el default seguro (opaco, sin luz) en vez de
            // paniquear.
            Err(_) => (true, 0),
        };
        opaque[i] = is_opaque_node;
        if is_opaque_node {
            continue;
        }
        let x = (i % SIZE) as i16;
        let y = ((i / SIZE) % SIZE) as i16;
        let z = (i / (SIZE * SIZE)) as i16;
        if mask.is_set(x, y, z) {
            light[i] = LIGHT_MAX;
        }
        let emitted = emit.min(LIGHT_MAX);
        if emitted > light[i] {
            light[i] = emitted;
        }
    }

    // Fase 3 (secuencial, determinista): BFS desde todos los nodos con
    // luz > 0. La siembra recorre índices en orden fijo y los vecinos se
    // exploran en el orden fijo de NEIGHBORS.
    let mut queue: VecDeque<usize> = VecDeque::with_capacity(AREA);
    for (i, &value) in light.iter().enumerate() {
        if value > 0 {
            queue.push_back(i);
        }
    }
    while let Some(i) = queue.pop_front() {
        let level = light[i];
        // Con luz <= 1 el vecino recibiría 0 (oscuridad) y los nodos ya
        // están a 0 por defecto: no hay nada que propagar.
        if level <= 1 {
            continue;
        }
        let x = i % SIZE;
        let y = (i / SIZE) % SIZE;
        let z = i / (SIZE * SIZE);
        for &(dx, dy, dz) in &NEIGHBORS {
            let nx = x as i16 + dx;
            let ny = y as i16 + dy;
            let nz = z as i16 + dz;
            // La luz NO cruza los bordes del bloque (subset fase 5; entre
            // bloques = fase 6).
            if !(0..MAP_BLOCK_SIZE).contains(&nx)
                || !(0..MAP_BLOCK_SIZE).contains(&ny)
                || !(0..MAP_BLOCK_SIZE).contains(&nz)
            {
                continue;
            }
            let n = (nz as usize * SIZE + ny as usize) * SIZE + nx as usize;
            if opaque[n] {
                continue;
            }
            let next = level - 1; // atenuación -1 por paso (level >= 2)
            if light[n] < next {
                light[n] = next;
                queue.push_back(n);
            }
        }
    }

    // Fase 4 (serial): escritura en param1 de TODOS los nodos (los opacos
    // llevan luz 0 → param1 = 0). param0/param2 se preservan. Las
    // coordenadas son válidas por construcción (0..=15), así que
    // get_node/set_node no pueden fallar; se ignoran los errores
    // inalcanzables sin unwrap (AGENTS.md §3.6).
    for z in 0..MAP_BLOCK_SIZE {
        for y in 0..MAP_BLOCK_SIZE {
            for x in 0..MAP_BLOCK_SIZE {
                let p = V3S::new(x, y, z);
                if let Ok(mut node) = block.get_node(p) {
                    let index = (z as usize * SIZE + y as usize) * SIZE + x as usize;
                    node.param1 = pack_param1(light[index], light[index]);
                    let _ = block.set_node(p, node);
                }
            }
        }
    }
}

/// `(opaco, luz emitida)` de un contenido según el registro:
/// opaco = registrado y `solid`; **no registrado → opaco sin luz**
/// (default seguro, mismo criterio que [`is_opaque_from_contents`]; cubre
/// [`NodeId::IGNORE`], que no suele registrarse).
fn content_info(contents: &ContentDefinitions, id: NodeId) -> (bool, u8) {
    match contents.get(id) {
        Ok(def) => (def.solid, def.light_source),
        Err(_) => (true, 0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lmap::{ContentDefinition, DrawType, MapNode};

    // Contenidos del registro de prueba de lmap (content.rs):
    // air = 1 (no sólido), stone = 2 (sólido).
    const AIR: NodeId = NodeId(1);
    const STONE: NodeId = NodeId(2);
    // Emisores registrados en estos tests: luz 10 y luz 255 (se clamp).
    const GLOW: NodeId = NodeId(20);
    const BIG_GLOW: NodeId = NodeId(21);

    fn defs() -> ContentDefinitions {
        let mut defs = ContentDefinitions::with_test_contents();
        defs.register(
            GLOW,
            ContentDefinition {
                light_source: 10,
                ..ContentDefinition::new("glow", "Glow", DrawType::Torchlike)
            },
        )
        .unwrap();
        defs.register(
            BIG_GLOW,
            ContentDefinition {
                light_source: 255,
                ..ContentDefinition::new("big_glow", "Big glow", DrawType::Torchlike)
            },
        )
        .unwrap();
        defs
    }

    fn set(block: &mut MapBlock, x: i16, y: i16, z: i16, content: NodeId) {
        block
            .set_node(V3S::new(x, y, z), MapNode::new(content))
            .unwrap();
    }

    fn fill(block: &mut MapBlock, content: NodeId) {
        for z in 0..16i16 {
            for y in 0..16i16 {
                for x in 0..16i16 {
                    set(block, x, y, z, content);
                }
            }
        }
    }

    fn air_block() -> MapBlock {
        let mut block = MapBlock::new();
        fill(&mut block, AIR);
        block
    }

    fn stone_block() -> MapBlock {
        let mut block = MapBlock::new();
        fill(&mut block, STONE);
        block
    }

    /// Bloque mixto determinista (LCG): piedra, aire y emisores
    /// repartidos de forma pseudoaleatoria pero reproducible.
    fn mixed_block(seed: u32) -> MapBlock {
        let mut block = MapBlock::new();
        let mut state = seed.wrapping_mul(2654435761) | 1;
        for z in 0..16i16 {
            for y in 0..16i16 {
                for x in 0..16i16 {
                    state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                    let r = state % 16;
                    let content = if r == 0 {
                        STONE
                    } else if r == 1 {
                        GLOW
                    } else {
                        AIR
                    };
                    set(&mut block, x, y, z, content);
                }
            }
        }
        block
    }

    fn param1(block: &MapBlock, x: i16, y: i16, z: i16) -> u8 {
        block.get_node(V3S::new(x, y, z)).unwrap().param1
    }

    fn day(block: &MapBlock, x: i16, y: i16, z: i16) -> u8 {
        unpack_param1_day(param1(block, x, y, z))
    }

    #[test]
    fn param1_pack_unpack_round_trip() {
        // Round-trip exhaustivo en el rango válido (4 bits por nibble).
        for d in 0..=15u8 {
            for n in 0..=15u8 {
                let p = pack_param1(d, n);
                assert_eq!(unpack_param1_day(p), d, "día {d}, noche {n}");
                assert_eq!(unpack_param1_night(p), n, "día {d}, noche {n}");
            }
        }
        // Nibbles independientes.
        assert_eq!(pack_param1(0, 5), 0x50);
        assert_eq!(pack_param1(5, 0), 0x05);
        assert_eq!(pack_param1(LIGHT_MAX, LIGHT_MAX), 0xee);
        // Documentado: pack asume <= 15; los mayores se truncan al nibble.
        assert_eq!(pack_param1(16, 0), 0x00);
        assert_eq!(pack_param1(0, 255), 0xf0);
    }

    #[test]
    fn all_air_block_is_full_sunlight() {
        let defs = defs();
        let mut block = air_block();
        propagate_light(&mut block, &defs);
        // Todos los nodos: día = noche = LIGHT_MAX (0xee), y param0/param2
        // intactos.
        assert!(
            block
                .nodes()
                .iter()
                .all(|n| n.param1 == 0xee && n.content() == AIR && n.param2 == 0),
            "un bloque todo-aire debe quedar iluminado a LIGHT_MAX"
        );
    }

    #[test]
    fn propagate_overwrites_stale_param1_and_preserves_param2() {
        // param1 previo basura (0xff) se sobrescribe por completo y param2
        // se preserva.
        let defs = defs();
        let mut block = MapBlock::new();
        for z in 0..16i16 {
            for y in 0..16i16 {
                for x in 0..16i16 {
                    let mut node = MapNode::new(AIR);
                    node.param1 = 0xff;
                    node.param2 = 7;
                    block.set_node(V3S::new(x, y, z), node).unwrap();
                }
            }
        }
        propagate_light(&mut block, &defs);
        assert!(
            block
                .nodes()
                .iter()
                .all(|n| n.param1 == 0xee && n.param2 == 7),
            "param1 debe recalcularse desde cero y param2 preservarse"
        );
    }

    #[test]
    fn solid_layer_at_y8_shadows_below() {
        let defs = defs();
        let mut block = air_block();
        for z in 0..16i16 {
            for x in 0..16i16 {
                set(&mut block, x, 8, z, STONE);
            }
        }
        propagate_light(&mut block, &defs);
        for z in 0..16i16 {
            for x in 0..16i16 {
                for y in 0..16i16 {
                    let p = param1(&block, x, y, z);
                    if y >= 9 {
                        assert_eq!(p, 0xee, "sobre la capa (x={x},y={y},z={z})");
                    } else {
                        // y = 8 es la capa opaca (param1 = 0) e y < 8 queda
                        // a oscuras: la luz no cruza la capa.
                        assert_eq!(p, 0, "bajo la capa (x={x},y={y},z={z})");
                    }
                }
            }
        }
    }

    #[test]
    fn lateral_attenuation_from_emitter() {
        // Bloque de piedra con un plano de aire en y = 8 y un emisor
        // (light_source = 10) en un extremo de la fila (0, 8, 0). Sin sol
        // (la piedra de arriba corta las columnas), la luz solo llega por
        // propagación lateral y decae 1 por nodo.
        let defs = defs();
        let mut block = stone_block();
        for z in 0..16i16 {
            for x in 0..16i16 {
                set(&mut block, x, 8, z, AIR);
            }
        }
        set(&mut block, 0, 8, 0, GLOW);
        propagate_light(&mut block, &defs);

        // Fila z = 0: el emisor inyecta 10 y la luz decae hasta 0.
        for x in 0..16i16 {
            let expected = 10u8.saturating_sub(x as u8);
            assert_eq!(
                day(&block, x, 8, 0),
                expected,
                "fila z=0, x = {x}: se espera {expected}"
            );
        }
        // Lejos del emisor (distancia Manhattan > 10): oscuridad.
        assert_eq!(day(&block, 15, 8, 15), 0);
        // Fuera del plano de aire: piedra opaca → param1 = 0.
        assert_eq!(param1(&block, 0, 7, 0), 0);
        assert_eq!(param1(&block, 0, 9, 0), 0);
    }

    #[test]
    fn emitter_injects_light_source_and_propagates() {
        // El emisor mismo vale light_source (10) y sus 6 vecinos 9 (en un
        // plano de aire); la atenuación es -1 por paso.
        let defs = defs();
        let mut block = stone_block();
        for z in 0..16i16 {
            for x in 0..16i16 {
                set(&mut block, x, 8, z, AIR);
            }
        }
        set(&mut block, 8, 8, 8, GLOW);
        propagate_light(&mut block, &defs);
        assert_eq!(day(&block, 8, 8, 8), 10);
        assert_eq!(day(&block, 7, 8, 8), 9);
        assert_eq!(day(&block, 9, 8, 8), 9);
        assert_eq!(day(&block, 8, 8, 7), 9);
        assert_eq!(day(&block, 8, 8, 9), 9);
        // Distancia Manhattan 8 en línea recta: 10 - 8 = 2.
        assert_eq!(day(&block, 0, 8, 8), 2);
        // Distancia Manhattan 15 (> 10): la luz ya no llega.
        assert_eq!(day(&block, 0, 8, 15), 0);
    }

    #[test]
    fn emitter_light_source_is_clamped_to_light_max() {
        // light_source = 255 (fuera del rango documentado 0..=14): se
        // clamp a LIGHT_MAX y no corrompe param1 (los nibbles aguantan
        // 0..=15).
        let defs = defs();
        let mut block = stone_block();
        set(&mut block, 5, 5, 5, BIG_GLOW);
        propagate_light(&mut block, &defs);
        assert_eq!(day(&block, 5, 5, 5), LIGHT_MAX);
        assert_eq!(unpack_param1_night(param1(&block, 5, 5, 5)), LIGHT_MAX);
        // Los vecinos de piedra no reciben nada (lo sólido bloquea).
        assert_eq!(param1(&block, 6, 5, 5), 0);
        assert_eq!(param1(&block, 5, 6, 5), 0);
    }

    #[test]
    fn unregistered_content_is_opaque() {
        // Bloque nuevo: todo NodeId::IGNORE (no registrado) → opaco por
        // default seguro → param1 = 0 en todos los nodos.
        let defs = defs();
        let mut block = MapBlock::new();
        propagate_light(&mut block, &defs);
        assert!(
            block.nodes().iter().all(|n| n.param1 == 0),
            "los contenidos no registrados son opacos (default seguro)"
        );
    }

    #[test]
    fn opaque_emitter_stays_dark() {
        // Subset documentado: un nodo opaco que además emite luz queda en
        // param1 = 0 (lo sólido bloquea la luz por completo).
        let defs_with_solid_light = {
            let mut defs = ContentDefinitions::with_test_contents();
            defs.register(
                NodeId(30),
                ContentDefinition {
                    solid: true,
                    light_source: 12,
                    ..ContentDefinition::new("lamp", "Lamp", DrawType::Solid)
                },
            )
            .unwrap();
            defs
        };
        let mut block = stone_block();
        set(&mut block, 3, 3, 3, NodeId(30));
        propagate_light(&mut block, &defs_with_solid_light);
        assert_eq!(param1(&block, 3, 3, 3), 0);
        // Y no siembra el BFS: los vecinos siguen oscuros.
        assert_eq!(param1(&block, 4, 3, 3), 0);
    }

    #[test]
    fn deterministic_across_calls() {
        let defs = defs();
        let mut block = mixed_block(42);
        propagate_light(&mut block, &defs);
        let first = block.nodes().to_vec();

        // Segunda llamada sobre el MISMO bloque: el resultado no depende
        // del param1 previo (idempotente).
        propagate_light(&mut block, &defs);
        assert_eq!(block.nodes(), first.as_slice(), "llamadas repetidas");

        // Bloque clon con el mismo contenido: mismo resultado.
        let mut other = mixed_block(42);
        propagate_light(&mut other, &defs);
        assert_eq!(other.nodes(), first.as_slice(), "bloques iguales");

        // Distinta semilla → distinto resultado (el test detecta una
        // propagación que no hace nada).
        let mut varied = mixed_block(7);
        propagate_light(&mut varied, &defs);
        assert_ne!(varied.nodes(), first.as_slice());
    }
}
