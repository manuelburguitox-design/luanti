//! Ajustes y constantes del modelo de generación de mundo.
//!
//! Este módulo concentra las "perillas" del modelo de terreno de
//! [`crate::terrain`]: el rango de alturas, el grosor de las capas, el nivel
//! del mar y los parámetros del ruido fBm. Las constantes son públicas para
//! que otros crates (p. ej. `lserver`, que necesita saber qué bloques
//! mandar) conozcan el modelo sin duplicar números.
//!
//! Los valores son una elección razonable para un mundo de demo de la fase 2
//! (ver `NOTES.md`): colinas suaves con océanos dispersos, no el modelo
//! `mgv7` de Luanti (diferido a fases posteriores).

/// Altura mínima del terreno (nodo de superficie más bajo), en coordenadas
/// mundiales Y.
///
/// Con el mapeo lineal del fBm (ver [`crate::terrain::TerrainGenerator`]),
/// ninguna columna tiene superficie por debajo de este valor; deja espacio
/// de sobra sobre el plano de bedrock (`wy <= 3`).
pub const TERRAIN_MIN_HEIGHT: i16 = 24;

/// Altura máxima del terreno (nodo de superficie más alto), en coordenadas
/// mundiales Y.
pub const TERRAIN_MAX_HEIGHT: i16 = 56;

/// Nivel del mar por defecto: los nodos con `h < wy <= sea_level` en
/// columnas cuyo terreno (`h`) está por debajo del mar se rellenan de agua.
///
/// Valor elegido (~30, como sugiere el contrato de la fase 2) tras medir la
/// distribución del fBm: con `TERRAIN_MIN_HEIGHT = 24` y
/// `TERRAIN_MAX_HEIGHT = 56`, un mar en 30 produce océanos en una minoría
/// de columnas (las colinas dominan el mundo).
pub const DEFAULT_SEA_LEVEL: i16 = 30;

/// Último `y` mundial que es bedrock: todo nodo con `wy <= 3` es bedrock
/// (plano de bedrock, como el `bedrock` de Luanti bajo el mundo).
///
/// Tipo `i64` porque las alturas se calculan en `i64` internamente para no
/// desbordar con coordenadas `i16` extremas.
pub const BEDROCK_MAX_WORLD_Y: i64 = 3;

/// Grosor (en nodos) de la capa de tierra sobre la piedra: los nodos con
/// `h - 4 <= wy < h` son dirt y los `wy < h - 4` (y > bedrock) son stone.
pub const DIRT_THICKNESS: i64 = 4;

/// Número de octavas del fBm (ruido marrón fractal).
///
/// Cuatro octavas dan detalle suficiente a las colinas sin encarecer la
/// generación (4 evaluaciones de Perlin por columna).
pub const FBM_OCTAVES: usize = 4;

/// Frecuencia base del fBm, en ciclos por nodo.
///
/// `1/128` equivale a una longitud de onda base de 128 nodos (colinas de
/// ~100-200 nodos de ancho); con [`FBM_LACUNARITY`] = 2.0 las octavas
/// sucesivas bajan a 64, 32 y 16 nodos.
pub const FBM_FREQUENCY: f64 = 1.0 / 128.0;

/// Lacunarity del fBm: factor por el que crece la frecuencia en cada
/// octava. 2.0 es el valor estándar (la frecuencia se duplica por octava).
pub const FBM_LACUNARITY: f64 = 2.0;

/// Persistence del fBm: factor por el que decae la amplitud en cada octava.
/// 0.5 es el valor estándar; produce terreno suave con detalle acotado.
pub const FBM_PERSISTENCE: f64 = 0.5;

// --- Ola A2a: biomas, cuevas y decoraciones -------------------------------

/// Longitud de onda base del ruido de temperatura/humedad (biomas), en nodos.
/// Mucho mayor que la de las colinas para que los biomas formen regiones
/// grandes y no un mosaico de manchas.
pub const BIOME_FREQUENCY: f64 = 1.0 / 512.0;

/// Umbral de temperatura por encima del cual el bioma es desierto (el ruido
/// normalizado se reparte en `[-1, 1]`).
pub const DESERT_TEMPERATURE: f64 = 0.28;

/// Umbral de temperatura por debajo del cual el bioma es taiga (nieve).
pub const TAIGA_TEMPERATURE: f64 = -0.35;

/// Humedad mínima para que un bioma templado sea bosque (y crezcan árboles).
pub const FOREST_HUMIDITY: f64 = 0.05;

/// Frecuencia del ruido 3D de cuevas (longitud de onda ~24 nodos).
pub const CAVE_FREQUENCY: f64 = 1.0 / 24.0;

/// Umbral del ruido 3D de cuevas: valores por encima de él se tallan como
/// aire. Cuanto mayor, menos cuevas.
pub const CAVE_THRESHOLD: f64 = 0.28;

/// Profundidad mínima bajo la superficie para tallar una cueva (evita que
/// el techo del terreno se agujeree justo en la superficie).
pub const CAVE_SURFACE_CLEARANCE: i64 = 3;

/// Octavas del ruido de cuevas (2 = suficiente detalle, mitad de coste que
/// el fBm del terreno).
pub const CAVE_OCTAVES: usize = 2;

/// Frecuencia con la que aparece un árbol en una columna de bosque/taiga:
/// 1 de cada `TREE_CHANCE_DENOM` columnas (hash determinista por coordenada).
pub const TREE_CHANCE_DENOM: u32 = 24;

/// Altura del tronco de un árbol, en nodos (sobre el nodo de superficie).
pub const TREE_TRUNK_HEIGHT: i64 = 4;

/// Radio de la copa de un árbol, en nodos (esfera: `dx² + dy² + dz² <= r²`).
pub const TREE_LEAVES_RADIUS: i64 = 2;

/// Alcance horizontal máximo (nodos) desde un árbol hasta una de sus hojas;
/// se usa para buscar los árboles que pueden tocar un bloque dado.
pub const TREE_REACH: i64 = TREE_LEAVES_RADIUS + 1;

/// Ajustes de generación de mundo de [`crate::terrain::TerrainGenerator`].
///
/// Los campos son públicos y la estructura es `Copy`/comparable, para poder
/// fijar ajustes en pruebas y en la configuración del servidor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorldGenSettings {
    /// Semilla del mundo. Determina el terreno: la misma semilla produce
    /// siempre el mismo mundo (ver tests de `crate::terrain`).
    pub seed: u64,
    /// Nivel del mar en coordenadas mundiales Y (ver [`DEFAULT_SEA_LEVEL`]).
    pub sea_level: i16,
}

impl Default for WorldGenSettings {
    /// Ajustes por defecto: semilla 0 y mar en [`DEFAULT_SEA_LEVEL`].
    fn default() -> Self {
        Self {
            seed: 0,
            sea_level: DEFAULT_SEA_LEVEL,
        }
    }
}

// Invariantes del modelo, verificadas en tiempo de compilación: si alguna
// constante se edita de forma inconsistente, el crate deja de compilar.

// El terreno nunca invade el plano de bedrock ni su capa de tierra.
const _: () = assert!(
    BEDROCK_MAX_WORLD_Y < TERRAIN_MIN_HEIGHT as i64 - DIRT_THICKNESS,
    "el terreno podría invadir el plano de bedrock"
);

// El mar por defecto queda dentro del rango de alturas del terreno.
const _: () = assert!(
    TERRAIN_MIN_HEIGHT < DEFAULT_SEA_LEVEL && DEFAULT_SEA_LEVEL < TERRAIN_MAX_HEIGHT,
    "el mar por defecto debe quedar dentro del rango de alturas"
);

// Parámetros del ruido en rangos sensatos.
const _: () = assert!(
    FBM_OCTAVES >= 1 && FBM_OCTAVES <= 32,
    "octavas del fBm fuera de 1..=32"
);
const _: () = assert!(
    FBM_FREQUENCY > 0.0 && FBM_FREQUENCY < 1.0,
    "frecuencia del fBm fuera de (0, 1)"
);
const _: () = assert!(FBM_LACUNARITY > 1.0, "lacunarity debe ser > 1.0");
const _: () = assert!(
    FBM_PERSISTENCE > 0.0 && FBM_PERSISTENCE < 1.0,
    "persistence fuera de (0, 1)"
);

// Invariantes de la ola A2a.
const _: () = assert!(
    BIOME_FREQUENCY > 0.0 && BIOME_FREQUENCY < FBM_FREQUENCY,
    "los biomas deben ser regions más grandes que las colinas"
);
const _: () = assert!(
    TAIGA_TEMPERATURE < DESERT_TEMPERATURE,
    "los umbrales de temperatura deben estar ordenados"
);
const _: () = assert!(
    CAVE_FREQUENCY > 0.0 && CAVE_FREQUENCY < 1.0,
    "frecuencia de cuevas fuera de (0, 1)"
);
const _: () = assert!(
    CAVE_THRESHOLD > 0.0 && CAVE_THRESHOLD < 1.0,
    "umbral de cuevas fuera de (0, 1)"
);
const _: () = assert!(
    CAVE_OCTAVES >= 1 && CAVE_OCTAVES <= FBM_OCTAVES,
    "octavas de cuevas fuera de rango"
);
const _: () = assert!(
    TREE_CHANCE_DENOM > 0 && TREE_TRUNK_HEIGHT > 0 && TREE_LEAVES_RADIUS > 0,
    "parámetros de árboles inválidos"
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_values() {
        let settings = WorldGenSettings::default();
        assert_eq!(settings.seed, 0);
        assert_eq!(settings.sea_level, DEFAULT_SEA_LEVEL);
    }
}
