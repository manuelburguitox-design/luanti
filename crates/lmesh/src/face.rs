//! Las seis caras de un nodo cúbico y su tabla de desplazamientos de vecino.
//!
//! [`Face`] enumera las seis direcciones axiales de un voxel (equivalentes a
//! las seis caras de un `MapBlock` de 16³) y [`FACE_NEIGHBOR_OFFSETS`] da el
//! desplazamiento al nodo vecino de cada cara. El orden canónico de emisión
//! ([`Face::ORDER`]) es `+x, -x, +y, -y, +z, -z`; [`crate::mesh_block`]
//! recorre las caras en ese orden fijo (garantía de determinismo).
//!
//! Convención de ejes (la de Luanti, ver `src/irr_v3d.h` y la documentación
//! de [`lcore::V3S`]): X hacia el este, Y vertical (positivo arriba), Z
//! norte-sur. Las normales de [`Face::normal`] y los desplazamientos de
//! [`Face::neighbor_offset`] coinciden: la cara `+x` de un nodo en `(x, y, z)`
//! da su vecino en `(x+1, y, z)`.

use serde::{Deserialize, Serialize};

/// Cara de un nodo cúbico: una de las seis direcciones axiales.
///
/// Serializa con los nombres de las variantes (`"PlusX"`, ...); la malla en
/// sí no depende de la serialización (el layout de GPU usa
/// [`crate::MeshVertex::to_bytes`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Face {
    /// Cara este: normal `+x`, vecino en `x+1`.
    PlusX,
    /// Cara oeste: normal `-x`, vecino en `x-1`.
    MinusX,
    /// Cara superior: normal `+y`, vecino en `y+1`.
    PlusY,
    /// Cara inferior: normal `-y`, vecino en `y-1`.
    MinusY,
    /// Cara norte: normal `+z`, vecino en `z+1`.
    PlusZ,
    /// Cara sur: normal `-z`, vecino en `z-1`.
    MinusZ,
}

/// Desplazamiento al nodo vecino de cada cara, indexado por [`Face::index`]
/// (orden `+x, -x, +y, -y, +z, -z`).
///
/// Equivale a [`Face::neighbor_offset`] en forma de tabla; existe como
/// constante pública para consumidores que iteran la tabla directamente
/// (p. ej. la ola 3 al resolver la adyacencia entre bloques).
pub const FACE_NEIGHBOR_OFFSETS: [[i16; 3]; 6] = [
    [1, 0, 0],  // PlusX
    [-1, 0, 0], // MinusX
    [0, 1, 0],  // PlusY
    [0, -1, 0], // MinusY
    [0, 0, 1],  // PlusZ
    [0, 0, -1], // MinusZ
];

impl Face {
    /// Orden fijo de emisión de las caras: `+x, -x, +y, -y, +z, -z`.
    ///
    /// [`crate::mesh_block`] recorre este orden por nodo, de modo que dos
    /// llamadas con la misma entrada producen la misma malla byte a byte.
    pub const ORDER: [Face; 6] = [
        Face::PlusX,
        Face::MinusX,
        Face::PlusY,
        Face::MinusY,
        Face::PlusZ,
        Face::MinusZ,
    ];

    /// Índice de la cara en [`Face::ORDER`] (0 = `PlusX` ... 5 = `MinusZ`).
    ///
    /// Indexa las tablas públicas y privadas del crate
    /// ([`FACE_NEIGHBOR_OFFSETS`] y las tablas de esquinas/uv de
    /// [`crate::mesh`]).
    pub const fn index(self) -> usize {
        match self {
            Face::PlusX => 0,
            Face::MinusX => 1,
            Face::PlusY => 2,
            Face::MinusY => 3,
            Face::PlusZ => 4,
            Face::MinusZ => 5,
        }
    }

    /// Desplazamiento unitario al nodo vecino de la cara (ver
    /// [`FACE_NEIGHBOR_OFFSETS`]).
    pub const fn neighbor_offset(self) -> [i16; 3] {
        FACE_NEIGHBOR_OFFSETS[self.index()]
    }

    /// Normal unitaria de la cara, en la misma dirección que
    /// [`Face::neighbor_offset`] pero como `[f32; 3]` (la que viaja en
    /// [`crate::MeshVertex::normal`]).
    pub const fn normal(self) -> [f32; 3] {
        match self {
            Face::PlusX => [1.0, 0.0, 0.0],
            Face::MinusX => [-1.0, 0.0, 0.0],
            Face::PlusY => [0.0, 1.0, 0.0],
            Face::MinusY => [0.0, -1.0, 0.0],
            Face::PlusZ => [0.0, 0.0, 1.0],
            Face::MinusZ => [0.0, 0.0, -1.0],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_is_fixed_and_covers_all_faces() {
        assert_eq!(Face::ORDER.len(), 6);
        // Las seis variantes son distintas y ORDER las contiene todas.
        let mut unique = Face::ORDER.to_vec();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), 6);
        for (index, &face) in Face::ORDER.iter().enumerate() {
            assert_eq!(face.index(), index, "índice de {face:?}");
        }
        // index() de cada variante coincide con su posición en ORDER.
        assert_eq!(Face::PlusX.index(), 0);
        assert_eq!(Face::MinusX.index(), 1);
        assert_eq!(Face::PlusY.index(), 2);
        assert_eq!(Face::MinusY.index(), 3);
        assert_eq!(Face::PlusZ.index(), 4);
        assert_eq!(Face::MinusZ.index(), 5);
    }

    #[test]
    fn neighbor_offsets_match_normals_and_table() {
        for &face in Face::ORDER.iter() {
            let offset = face.neighbor_offset();
            let normal = face.normal();
            // El método y la tabla pública coinciden.
            assert_eq!(FACE_NEIGHBOR_OFFSETS[face.index()], offset);
            // La normal apunta en la misma dirección que el offset.
            for axis in 0..3 {
                assert_eq!(offset[axis] as f32, normal[axis], "eje {axis} de {face:?}");
            }
            // Offset unitario: suma de cuadrados == 1.
            let sq: i32 = offset.iter().map(|&v| (v * v) as i32).sum();
            assert_eq!(sq, 1, "offset de {face:?}");
        }
        // Casos concretos de la tabla (verificados a mano).
        assert_eq!(Face::PlusX.neighbor_offset(), [1, 0, 0]);
        assert_eq!(Face::MinusZ.neighbor_offset(), [0, 0, -1]);
    }
}
