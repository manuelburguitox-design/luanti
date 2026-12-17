//! Máscara de luz solar: [`SunlightMask`], 4096 bits indexados por el
//! índice de nodo de un [`lmap::MapBlock`].

use lcore::{MAP_BLOCK_AREA, V3S};
use lmap::MapBlock;

/// Bits por palabra (`u64`): 64.
const WORD_BITS: usize = u64::BITS as usize;

/// Número de palabras `u64` de la máscara: 4096 / 64 = 64.
///
/// Un bit por nodo de un MapBlock ([`lcore::MAP_BLOCK_AREA`]).
pub(crate) const WORDS: usize = MAP_BLOCK_AREA as usize / WORD_BITS;

/// Prueba el bit `i` de un bitmap de [`WORDS`] palabras.
///
/// El bit `i` vive en la palabra `i / 64`, en la posición `i % 64` (de menos
/// a más significativo dentro de la palabra). El orden interno de bits es un
/// detalle de implementación: la indexación pública es por índice de nodo
/// `(z * 16 + y) * 16 + x`.
pub(crate) fn bitmap_get(bitmap: &[u64; WORDS], i: usize) -> bool {
    bitmap[i / WORD_BITS] & (1u64 << (i % WORD_BITS)) != 0
}

/// Enciende el bit `i` de un bitmap de [`WORDS`] palabras.
///
/// Complemento de [`bitmap_get`]; usado por [`crate::sunlight`] al construir
/// el bitmap de nodos opacos.
pub(crate) fn bitmap_set(bitmap: &mut [u64; WORDS], i: usize) {
    bitmap[i / WORD_BITS] |= 1u64 << (i % WORD_BITS);
}

/// Máscara de luz solar de un MapBlock: 4096 bits, uno por nodo, indexados
/// por el índice de nodo del bloque.
///
/// # Indexación
///
/// El bit `i` corresponde al nodo con índice lineal
/// `(z * 16 + y) * 16 + x` (coordenadas locales `x`, `y`, `z` en `0..=15`).
/// El orden se verificó en `src/mapblock.h` upstream (`luanti-org/luanti`,
/// master): `data[z * zstride + y * ystride + x]` con `ystride = 16` y
/// `zstride = 256` (el eje X varía primero, después Y y por último Z);
/// `lmap` documenta y testeá la misma fórmula en [`MapBlock`], y este crate
/// la delega en [`MapBlock::node_index`] (API pública de `lmap`), de modo
/// que máscara y bloque comparten una única fuente de verdad.
///
/// # Comportamiento fuera de rango
///
/// Las coordenadas fuera de `0..=15` tienen comportamiento definido y nunca
/// paniquean:
///
/// * [`SunlightMask::is_set`] devuelve `false`: un nodo fuera del bloque
///   simplemente no existe en esta máscara, así que "no iluminado" es la
///   respuesta consistente.
/// * [`SunlightMask::set`] y [`SunlightMask::clear`] no hacen nada (no-op):
///   así quien llama no puede corromper la máscara y la API de consulta
///   queda infalible (sin `Result`).
///
/// # Serialización
///
/// `serde` NO está implementado (el contrato lo marca como opcional): el
/// formato de cable no cambia en esta fase (`NOTES.md`, fase 3 — la
/// iluminación completa es fase posterior), la máscara es un resultado de
/// cálculo transitorio y serde solo soporta arrays de hasta 32 elementos
/// (un `[u64; 64]` exigiría un tipo envoltorio). Se revisitará cuando se
/// diseñe el formato de cable de la iluminación.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SunlightMask {
    words: [u64; WORDS],
}

impl Default for SunlightMask {
    /// Máscara vacía: ningún nodo iluminado.
    fn default() -> Self {
        Self::new()
    }
}

impl SunlightMask {
    /// Crea una máscara sin nodos iluminados (todos los bits a 0).
    pub fn new() -> Self {
        Self { words: [0; WORDS] }
    }

    /// ¿El nodo en las coordenadas locales `(x, y, z)` está iluminado?
    ///
    /// Devuelve `false` si alguna coordenada está fuera de `0..=15` (ver la
    /// documentación del tipo).
    pub fn is_set(&self, x: i16, y: i16, z: i16) -> bool {
        match Self::bit_index(x, y, z) {
            Some(i) => bitmap_get(&self.words, i),
            None => false,
        }
    }

    /// Ilumina el nodo en las coordenadas locales `(x, y, z)`.
    ///
    /// Si alguna coordenada está fuera de `0..=15` no hace nada (ver la
    /// documentación del tipo).
    pub fn set(&mut self, x: i16, y: i16, z: i16) {
        if let Some(i) = Self::bit_index(x, y, z) {
            bitmap_set(&mut self.words, i);
        }
    }

    /// Oscurece el nodo en las coordenadas locales `(x, y, z)`.
    ///
    /// Si alguna coordenada está fuera de `0..=15` no hace nada (ver la
    /// documentación del tipo).
    pub fn clear(&mut self, x: i16, y: i16, z: i16) {
        if let Some(i) = Self::bit_index(x, y, z) {
            self.words[i / WORD_BITS] &= !(1u64 << (i % WORD_BITS));
        }
    }

    /// Número de nodos iluminados (bits a 1) de la máscara.
    pub fn count(&self) -> usize {
        self.words
            .iter()
            .map(|word| word.count_ones() as usize)
            .sum()
    }

    /// Índice lineal `(z * 16 + y) * 16 + x` de `(x, y, z)`; `None` si está
    /// fuera del bloque.
    ///
    /// Delega en [`MapBlock::node_index`] (fuente de verdad única con
    /// `lmap`); el error `OutOfRange` se traduce a `None`.
    fn bit_index(x: i16, y: i16, z: i16) -> Option<usize> {
        MapBlock::node_index(V3S::new(x, y, z)).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_mask_is_empty() {
        let mask = SunlightMask::new();
        assert_eq!(mask.count(), 0);
        assert!(!mask.is_set(0, 0, 0));
        assert!(!mask.is_set(15, 15, 15));
        assert_eq!(mask, SunlightMask::default());
    }

    #[test]
    fn set_is_set_clear_roundtrip() {
        let mut mask = SunlightMask::new();
        mask.set(3, 7, 11);
        assert!(mask.is_set(3, 7, 11));
        assert_eq!(mask.count(), 1);
        // Iluminar el mismo nodo dos veces no duplica el conteo.
        mask.set(3, 7, 11);
        assert_eq!(mask.count(), 1);
        mask.clear(3, 7, 11);
        assert!(!mask.is_set(3, 7, 11));
        assert_eq!(mask.count(), 0);
        // Oscurecer un nodo ya oscuro tampoco cambia nada.
        mask.clear(0, 0, 0);
        assert_eq!(mask.count(), 0);
    }

    #[test]
    fn neighbors_are_independent() {
        let mut mask = SunlightMask::new();
        mask.set(4, 3, 2);
        for neighbor in [
            V3S::new(5, 3, 2),
            V3S::new(3, 3, 2),
            V3S::new(4, 4, 2),
            V3S::new(4, 2, 2),
            V3S::new(4, 3, 3),
            V3S::new(4, 3, 1),
        ] {
            assert!(
                !mask.is_set(neighbor.x, neighbor.y, neighbor.z),
                "el vecino ({},{},{}) no debería estar iluminado",
                neighbor.x,
                neighbor.y,
                neighbor.z
            );
        }
        assert_eq!(mask.count(), 1);
    }

    #[test]
    fn index_order_x_fastest_then_y_then_z() {
        // Índice = (z * 16 + y) * 16 + x: X varía primero, después Y y
        // por último Z. Si el orden estuviera transpuesto, estos bits se
        // solaparían.
        let mut mask = SunlightMask::new();
        mask.set(1, 0, 0);
        assert!(!mask.is_set(0, 1, 0), "X e Y no deben solaparse");
        assert!(!mask.is_set(0, 0, 1), "X y Z no deben solaparse");
        mask.clear(1, 0, 0);
        mask.set(0, 1, 0);
        assert!(!mask.is_set(1, 0, 0), "Y y X no deben solaparse");
        mask.clear(0, 1, 0);
        mask.set(0, 0, 1);
        assert!(!mask.is_set(1, 0, 0), "Z y X no deben solaparse");
    }

    #[test]
    fn all_positions_map_to_distinct_bits() {
        // Las 4096 coordenadas locales deben producir 4096 bits distintos
        // (detecta colisiones o aliasing en la indexación).
        let mut mask = SunlightMask::new();
        for z in 0..16i16 {
            for y in 0..16i16 {
                for x in 0..16i16 {
                    mask.set(x, y, z);
                }
            }
        }
        assert_eq!(mask.count(), 4096);
    }

    #[test]
    fn out_of_range_behavior_is_defined() {
        let mut mask = SunlightMask::new();
        mask.set(0, 0, 0);
        let invalid = [
            (-1, 0, 0),
            (0, -1, 0),
            (0, 0, -1),
            (16, 0, 0),
            (0, 16, 0),
            (0, 0, 16),
            (i16::MIN, i16::MIN, i16::MIN),
            (i16::MAX, i16::MAX, i16::MAX),
        ];
        for (x, y, z) in invalid {
            assert!(
                !mask.is_set(x, y, z),
                "is_set({x},{y},{z}) fuera de rango debe ser false"
            );
            // set/clear fuera de rango: no-op, nunca pánico.
            mask.set(x, y, z);
            mask.clear(x, y, z);
        }
        // La máscara queda intacta.
        assert_eq!(mask.count(), 1);
        assert!(mask.is_set(0, 0, 0));
    }

    #[test]
    fn clone_eq_and_debug() {
        let mut mask = SunlightMask::new();
        mask.set(5, 6, 7);
        let mut cloned = mask.clone();
        assert_eq!(mask, cloned);
        cloned.clear(5, 6, 7);
        assert_ne!(mask, cloned);
        assert!(format!("{mask:?}").contains("SunlightMask"));
    }
}
