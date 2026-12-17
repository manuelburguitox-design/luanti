//! Iluminación solar del área de spawn (fase 3).
//!
//! Tras generar el área de spawn (ver [`crate::streaming`]), el servidor
//! calcula la luz solar de cada bloque con
//! [`llight::compute_sunlight`] y la guarda **lateralmente** en
//! [`Inner::sunlight`] (`Mutex<HashMap<V3S, SunlightMask>>`). El accessor
//! público es [`crate::Server::sunlight`].
//!
//! # Subset: el cable NO cambia
//!
//! La iluminación aún **no se manda al cliente**: no hay mensaje de luz en
//! el formato de cable de esta fase (subset documentado en `NOTES.md` fase 3
//! y en la cabecera de [`llight`]: sin día/noche, sin propagación lateral,
//! sin escribir `param1`). La máscara es un resultado de cálculo transitorio
//! que el servidor posee y consulta.
//!
//! # Multihilo (dónde se usan los núcleos)
//!
//! El cálculo se paraleliza **entre bloques** con `rayon` (`par_iter` sobre
//! el lote del área de spawn), reutilizando el **pool global de hilos** —el
//! mismo que usan [`lworldgen::TerrainGenerator::generate_blocks_parallel`]
//! y las 256 columnas internas de cada [`llight::compute_sunlight`] (rayon
//! anida el trabajo sobre el mismo pool, sin locks ni clonación por hilo).
//!
//! # Idempotencia y determinismo
//!
//! Solo se calculan las máscaras de los bloques que aún no tienen una en el
//! registro: reconectar un cliente no repite el trabajo y los bloques
//! reutilizados conservan su máscara. El cálculo es determinista (mismo
//! contenido → misma máscara, cualquier scheduling de rayon; ver `llight`).
//! Los locks del registro se recuperan de veneno (nunca se propaga).

use std::sync::{Arc, RwLock};

use rayon::prelude::*;

use lcore::V3S;
use llight::SunlightMask;
use lmap::MapBlock;
use tracing::debug;

use crate::server::{lock_sunlight, read_block, Inner};

/// Calcula y almacena las máscaras de luz solar de los bloques del lote que
/// aún no tienen una.
///
/// `blocks` son los pares `(pos, bloque)` en orden canónico (la salida de
/// [`crate::streaming::generate_spawn_blocks`]). Por cada posición sin
/// máscara previa se lee el contenido del bloque (lock de sólo lectura, fuera
/// del lock del registro) y se calcula su máscara con
/// [`llight::compute_sunlight`] usando la opacidad del registro de contenidos
/// ([`llight::is_opaque_from_contents`], closure `Send + Sync`); los
/// resultados se insertan al final bajo el lock del registro.
///
/// Nunca panica: lote vacío es no-op y los locks se recuperan de veneno.
pub(crate) fn compute_sunlight_for_batch(inner: &Inner, blocks: &[(V3S, Arc<RwLock<MapBlock>>)]) {
    if blocks.is_empty() {
        return;
    }
    // Bloques que aún no tienen máscara (consulta barata del registro).
    let pending: Vec<(V3S, Arc<RwLock<MapBlock>>)> = {
        let sunlight = lock_sunlight(&inner.sunlight);
        blocks
            .iter()
            .filter(|(pos, _)| !sunlight.contains_key(pos))
            .cloned()
            .collect()
    };
    if pending.is_empty() {
        return;
    }
    // Predicado de opacidad derivado del registro de contenidos (Send +
    // Sync: se comparte de sólo lectura entre los hilos de rayon).
    let is_opaque = llight::is_opaque_from_contents(&inner.contents);
    // Paralelo ENTRE bloques sobre el pool global de rayon; dentro de cada
    // bloque, compute_sunlight paraleliza sus 256 columnas (mismo pool).
    let masks: Vec<(V3S, SunlightMask)> = pending
        .par_iter()
        .map(|(pos, block)| {
            let mask = {
                let guard = read_block(block);
                llight::compute_sunlight(&guard, &is_opaque)
            };
            (*pos, mask)
        })
        .collect();
    let mut sunlight = lock_sunlight(&inner.sunlight);
    for (pos, mask) in masks {
        sunlight.insert(pos, mask);
    }
    debug!(
        stored = sunlight.len(),
        "máscaras de luz solar del lote almacenadas"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ServerConfig;
    use lcore::NodeId;
    use lmap::MapNode;

    /// `Inner` de prueba con registro de contenidos de mundo.
    fn test_inner() -> Inner {
        Inner::new(ServerConfig::with_port(0).with_gen_radius(1))
    }

    /// Lote vacío: no-op, el registro queda vacío.
    #[test]
    fn empty_batch_stores_nothing() {
        let inner = test_inner();
        compute_sunlight_for_batch(&inner, &[]);
        assert!(lock_sunlight(&inner.sunlight).is_empty());
    }

    /// Bloque todo-aire del registro de mundo (aire no es sólido → no
    /// opaco): la luz solar llega a los 4096 nodos.
    #[test]
    fn air_block_gets_full_sunlight_mask() {
        let inner = test_inner();
        let pos = V3S::new(3, 7, -2);
        let mut block = MapBlock::new();
        for z in 0..16i16 {
            for y in 0..16i16 {
                for x in 0..16i16 {
                    block
                        .set_node(V3S::new(x, y, z), MapNode::new(lworldgen::ID_AIR))
                        .expect("coordenada local válida");
                }
            }
        }
        let arc: Arc<RwLock<MapBlock>> = Arc::new(RwLock::new(block));
        compute_sunlight_for_batch(&inner, &[(pos, Arc::clone(&arc))]);

        let mask = lock_sunlight(&inner.sunlight).get(&pos).cloned();
        let mask = mask.expect("el lote debe almacenar la máscara");
        assert_eq!(mask.count(), 4096, "bloque todo-aire: todo iluminado");
        assert!(mask.is_set(0, 15, 0));
        assert!(mask.is_set(15, 0, 15));
    }

    /// Bloque todo-bedrock (sólido → opaco): ni un nodo iluminado.
    #[test]
    fn bedrock_block_gets_no_sunlight() {
        let inner = test_inner();
        let pos = V3S::ZERO;
        let mut block = MapBlock::new();
        for z in 0..16i16 {
            for y in 0..16i16 {
                for x in 0..16i16 {
                    block
                        .set_node(V3S::new(x, y, z), MapNode::new(lworldgen::ID_BEDROCK))
                        .expect("coordenada local válida");
                }
            }
        }
        compute_sunlight_for_batch(&inner, &[(pos, Arc::new(RwLock::new(block)))]);
        let mask = lock_sunlight(&inner.sunlight)
            .get(&pos)
            .cloned()
            .expect("máscara almacenada");
        assert_eq!(mask.count(), 0);
    }

    /// Idempotencia: un segundo lote con la misma posición no modifica la
    /// máscara almacenada (se salta el recálculo; el resultado determinista
    /// coincidiría de todos modos).
    #[test]
    fn second_batch_keeps_stored_masks() {
        let inner = test_inner();
        let pos = V3S::new(0, 0, 0);
        let block = Arc::new(RwLock::new(MapBlock::new())); // todo IGNORE → opaco
        compute_sunlight_for_batch(&inner, &[(pos, Arc::clone(&block))]);
        let first = lock_sunlight(&inner.sunlight)
            .get(&pos)
            .cloned()
            .expect("máscara inicial");
        assert_eq!(first.count(), 0);
        // Segundo lote: la posición ya tiene máscara → no se recálca.
        compute_sunlight_for_batch(&inner, &[(pos, Arc::clone(&block))]);
        let second = lock_sunlight(&inner.sunlight)
            .get(&pos)
            .cloned()
            .expect("máscara tras el segundo lote");
        assert_eq!(first, second);
        assert_eq!(lock_sunlight(&inner.sunlight).len(), 1);
    }

    /// El predicado de opacidad usa el registro de contenidos del servidor
    /// (stone sólido → opaco; air no sólido → transparente).
    #[test]
    fn opacity_comes_from_world_registry() {
        let inner = test_inner();
        let is_opaque = llight::is_opaque_from_contents(&inner.contents);
        assert!(is_opaque(lworldgen::ID_STONE));
        assert!(is_opaque(lworldgen::ID_BEDROCK));
        assert!(!is_opaque(lworldgen::ID_AIR));
        assert!(!is_opaque(lworldgen::ID_WATER), "subset: agua no sólida");
        assert!(is_opaque(NodeId(999)), "no registrado: opaco");
    }
}
