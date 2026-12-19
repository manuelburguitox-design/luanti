//! Vértices de la malla: [`MeshVertex`] y su layout de bytes para la GPU.
//!
//! [`MeshVertex`] es la estructura de vértice que consume la ola 3
//! (`lrender`/wgpu): posición y normal en espacio de bloque, uv por cara,
//! oclusión ambiental ([`MAX_AO`]) y luz del nodo ([`LIGHT_MAX`], el nibble
//! diurno de `param1`, verificado en `src/mapnode.h` upstream: la luz diurna
//! vive en los bits 0..3 de `param1`).
//!
//! [`MeshVertex::to_bytes`] / [`MeshVertex::from_bytes`] serializan el
//! vértice a un layout compacto **little-endian** de [`VERTEX_BYTES`] bytes,
//! sin padding, listo para subir como buffer a la GPU. El orden de campos
//! sigue la declaración del struct:
//!
//! ```text
//! offset  0..12 : position (3 × f32, little-endian)
//! offset 12..24 : normal   (3 × f32, little-endian)
//! offset 24..32 : uv       (2 × f32, little-endian)
//! offset     32 : ao       (u8)
//! offset     33 : light    (u8)
//! offset 34..37 : color    (3 × u8, rgb cuantizado)
//! ```

use serde::{Deserialize, Serialize};

/// Tamaño en bytes de un [`MeshVertex`] serializado (ver el layout en la
/// documentación del módulo).
pub const VERTEX_BYTES: usize = 37;

/// Nivel máximo de oclusión ambiental: 3 = sin oclusores (la esquina más
/// iluminada), 0 = plenamente ocluida (dos lados oclusores). Rango válido de
/// [`MeshVertex::ao`].
pub const MAX_AO: u8 = 3;

/// Luz máxima de un nodo para la malla: **14**, replicando `LIGHT_MAX` de
/// Luanti (`src/light.h` upstream: `#define LIGHT_MAX 14`) y la constante
/// homónima de `llight`. `lmesh` NO depende de `llight`: el valor se replica
/// aquí y se documenta. Rango válido de [`MeshVertex::light`].
///
/// El nibble diurno de `param1` admite 0..=15; el valor 15 (reservado a
/// `LIGHT_SUN` en upstream) se clamp a [`LIGHT_MAX`] al construir el
/// vértice (ver [`MeshVertex::new`]).
pub const LIGHT_MAX: u8 = 14;

/// Vértice de la malla de un bloque.
///
/// Deriva `Serialize`/`Deserialize` (serde usa el formato textual/binario de
/// serde, no el layout de GPU; para la GPU está [`MeshVertex::to_bytes`]).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct MeshVertex {
    /// Posición de la esquina del nodo, en coordenadas de bloque (nodos en
    /// enteros; el nodo `(x, y, z)` ocupa el cubo `[x, x+1] × [y, y+1] ×
    /// [z, z+1]`).
    pub position: [f32; 3],
    /// Normal unitaria de la cara (una de las seis de [`crate::Face`]).
    pub normal: [f32; 3],
    /// Coordenadas de textura dentro del quad (cuadrado unidad por cara; el
    /// atlas de texturas es trabajo de la ola 3).
    pub uv: [f32; 2],
    /// Oclusión ambiental, 0..=[`MAX_AO`] (estilo Luanti: 3 = libre, 0 =
    /// plenamente ocluida). [`MeshVertex::new`] clamp a este rango.
    pub ao: u8,
    /// Luz del nodo, 0..=[`LIGHT_MAX`]: nibble diurno de `param1`
    /// (`param1 & 0x0f`). [`MeshVertex::new`] clamp a este rango.
    pub light: u8,
    /// Color plano del bloque (rgb cuantizado 0..=255): el sustituto v1 de
    /// las texturas (fase 7a). [`MeshVertex::new`] lo deja en BLANCO
    /// (sin tinte); [`crate::mesh_block`] lo fija con el color del
    /// contenido (`ContentDefinition::color`). El shader lo multiplica por
    /// `base_color × shaded`.
    pub color: [u8; 3],
}

/// Color por defecto de un vértice: blanco (sin tinte — el color lo aporta
/// [`MeshVertex::color`] fijado por [`crate::mesh_block`]).
pub const DEFAULT_VERTEX_COLOR: [u8; 3] = [255, 255, 255];

impl MeshVertex {
    /// Crea un vértice clampando [`MeshVertex::ao`] a 0..=[`MAX_AO`] y
    /// [`MeshVertex::light`] a 0..=[`LIGHT_MAX`] (defensivo: un nibble de
    /// luz de 15, por datos arbitrarios, no corrompe el rango documentado).
    /// El [`MeshVertex::color`] queda en [`DEFAULT_VERTEX_COLOR`] (blanco,
    /// sin tinte): [`crate::mesh_block`] lo fija con el color del contenido.
    pub fn new(position: [f32; 3], normal: [f32; 3], uv: [f32; 2], ao: u8, light: u8) -> Self {
        Self {
            position,
            normal,
            uv,
            ao: ao.min(MAX_AO),
            light: light.min(LIGHT_MAX),
            color: DEFAULT_VERTEX_COLOR,
        }
    }

    /// Serializa el vértice a su layout de bytes little-endian de
    /// [`VERTEX_BYTES`] (ver la documentación del módulo). Para subir la
    /// malla a la GPU: concatenar los bytes de todos los vértices en orden y
    /// tratar el stride como [`VERTEX_BYTES`].
    pub fn to_bytes(&self) -> [u8; VERTEX_BYTES] {
        let mut out = [0u8; VERTEX_BYTES];
        let mut offset = 0;
        for value in self.position {
            out[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            offset += 4;
        }
        for value in self.normal {
            out[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            offset += 4;
        }
        for value in self.uv {
            out[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            offset += 4;
        }
        debug_assert_eq!(offset, 32);
        out[offset] = self.ao;
        out[offset + 1] = self.light;
        out[offset + 2] = self.color[0];
        out[offset + 3] = self.color[1];
        out[offset + 4] = self.color[2];
        out
    }

    /// Inverso de [`MeshVertex::to_bytes`]: devuelve `None` si `bytes` no
    /// mide exactamente [`VERTEX_BYTES`] (nunca entra en pánico).
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != VERTEX_BYTES {
            return None;
        }
        Some(Self {
            position: [f32_at(bytes, 0), f32_at(bytes, 4), f32_at(bytes, 8)],
            normal: [f32_at(bytes, 12), f32_at(bytes, 16), f32_at(bytes, 20)],
            uv: [f32_at(bytes, 24), f32_at(bytes, 28)],
            ao: bytes[32],
            light: bytes[33],
            color: [bytes[34], bytes[35], bytes[36]],
        })
    }
}

/// Lee un `f32` little-endian en `offset` de `bytes`.
///
/// Uso privado de [`MeshVertex::from_bytes`]: los offsets son constantes
/// menores que [`VERTEX_BYTES`] y la longitud del buffer ya se validó, así
/// que el slice siempre mide 4 bytes y `copy_from_slice` no puede fallar.
fn f32_at(bytes: &[u8], offset: usize) -> f32 {
    let mut raw = [0u8; 4];
    raw.copy_from_slice(&bytes[offset..offset + 4]);
    f32::from_le_bytes(raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vertex_bytes_round_trip_exact() {
        let vertex = MeshVertex {
            position: [1.5, -2.25, 3.125],
            normal: [0.0, 1.0, 0.0],
            uv: [0.25, 0.75],
            ao: 2,
            light: 11,
            color: [96, 170, 64],
        };
        let bytes = vertex.to_bytes();
        // Layout documentado: 37 bytes (8×f32 + 2×u8 + 3×u8), sin padding.
        assert_eq!(bytes.len(), 37);
        assert_eq!(bytes.len(), VERTEX_BYTES);
        assert_eq!(MeshVertex::from_bytes(&bytes), Some(vertex));
        // El color viaja en los offsets 34..37.
        assert_eq!(bytes[34..37], [96, 170, 64]);
    }

    #[test]
    fn vertex_new_defaults_to_white_color() {
        let vertex = MeshVertex::new([0.0; 3], [0.0; 3], [0.0; 2], 1, 7);
        assert_eq!(vertex.color, DEFAULT_VERTEX_COLOR);
    }

    #[test]
    fn vertex_bytes_are_little_endian() {
        let vertex = MeshVertex::new([1.5, 0.0, 0.0], [0.0, 0.0, 0.0], [0.0, 0.0], 0, 0);
        let bytes = vertex.to_bytes();
        // position[0] = 1.5 en los primeros 4 bytes, little-endian.
        assert_eq!(bytes[0..4], 1.5f32.to_le_bytes());
        assert_ne!(bytes[0..4], 1.5f32.to_be_bytes());
        // ao y light son bytes sueltos al final (offsets 32 y 33).
        let vertex = MeshVertex::new([0.0; 3], [0.0; 3], [0.0; 2], 3, 14);
        let bytes = vertex.to_bytes();
        assert_eq!(bytes[32], 3);
        assert_eq!(bytes[33], 14);
    }

    #[test]
    fn vertex_from_bytes_rejects_wrong_lengths() {
        let vertex = MeshVertex::new([0.0; 3], [1.0, 0.0, 0.0], [0.0, 0.0], 1, 7);
        let bytes = vertex.to_bytes();
        assert_eq!(MeshVertex::from_bytes(&bytes), Some(vertex));
        // Ni un byte de más ni uno de menos: None, sin pánico.
        assert_eq!(MeshVertex::from_bytes(&bytes[..VERTEX_BYTES - 1]), None);
        assert_eq!(MeshVertex::from_bytes(&[0u8; VERTEX_BYTES + 1]), None);
        assert_eq!(MeshVertex::from_bytes(&[]), None);
    }

    #[test]
    fn vertex_new_clamps_ao_and_light() {
        let clamped = MeshVertex::new([0.0; 3], [0.0; 3], [0.0; 2], 9, 200);
        assert_eq!(clamped.ao, MAX_AO);
        assert_eq!(clamped.light, LIGHT_MAX);
        // Valores ya válidos: se conservan intactos.
        let exact = MeshVertex::new([0.0; 3], [0.0; 3], [0.0; 2], 1, 7);
        assert_eq!((exact.ao, exact.light), (1, 7));
        // Los límites exactos del rango documentado.
        let limits = MeshVertex::new([0.0; 3], [0.0; 3], [0.0; 2], MAX_AO, LIGHT_MAX);
        assert_eq!((limits.ao, limits.light), (MAX_AO, LIGHT_MAX));
    }
}
