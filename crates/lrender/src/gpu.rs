//! Ruta GPU (wgpu 31): pipelines, buffers de chunk y dibujo con culling.
//!
//! # Ruta de RUNTIME (compila-only en la CI)
//!
//! Los runners de GitHub no tienen GPU: la creación de recursos
//! (instance→adapter→device→surface→pipelines→buffers) y [`Renderer::render`]
//! son ruta de runtime — se ejecutan de verdad en la fase frontend Android en
//! dispositivo real. Aquí solo se escribe completo y correcto; los tests de
//! este módulo cubren únicamente la lógica pura (empaquetado del uniform
//! buffer, [`RenderSettings`] y la validación del WGSL con naga, headless).
//!
//! # Notas de la API de wgpu 31 (verificadas contra el código fuente)
//!
//! Fuente: `wgpu`/`wgpu-types` 31.0.1 en el registry local. Cambios clave
//! frente a majors anteriores (todos verificados en `src/` del crate):
//!
//! * **Push constants → immediates**: `PushConstantRange`/`set_push_constants`
//!   YA NO EXISTEN en 31. Lo reemplaza "immediate data"
//!   (`Features::IMMEDIATES`, `RenderPass::set_immediates`,
//!   `Limits::max_immediate_size`, `PipelineLayoutDescriptor::immediate_size`;
//!   `wgpu-types/src/lib.rs` `IMMEDIATE_DATA_ALIGNMENT`, `src/features.rs`).
//!   Es una feature OPT-IN que no todo adapter soporta, así que este renderer
//!   usa **uniform buffer** (binding 0, group 0) — universalmente soportado,
//!   sin features. Decisión documentada: el contrato pedía "buffer uniform o
//!   push constants según lo idiomático en 31"; lo idiomático y portable en 31
//!   es el uniform buffer.
//! * **`present` se mueve a `Queue`**: `Surface::present` ya no existe; es
//!   [`wgpu::Queue::present`] (`src/api/queue.rs`).
//! * **`request_device` devuelve `(Device, Queue)`** (`src/api/adapter.rs`).
//! * **`request_device` valida las limits SIN clamp** (causa raíz de la
//!   pantalla negra en drivers mínimos, fix 2026-12-18): el descriptor
//!   default pide la tabla `Limits::defaults()` de wgpu (p. ej.
//!   `max_inter_stage_shader_variables = 16`) y wgpu-core la rechaza entera
//!   con `LimitsExceeded` si el adapter reporta un valor menor en CUALQUIER
//!   campo. El driver MTK
//!   mt6765 reporta 15 (Vulkan: `min(vertex_out, frag_in)/4 - 1`,
//!   `wgpu-hal-31.0.1/src/vulkan/adapter.rs:1940-1944`; GLES: fallback
//!   hardcodeado 15 cuando `GL_MAX_VARYING_COMPONENTS` viene 0 —
//!   deprecado desde GL 3.2 core—, `wgpu-hal-31.0.1/src/gles/adapter.rs:875-886`).
//!   El fix es [`device_limits_for`]: clamp genérico de las requested a las
//!   del adapter (citas exactas archivo:línea en su doc).
//! * **`RenderPassColorAttachment::ops`**: load/store/clear_value se fusionan
//!   en `ops: Operations<Color>` (`src/api/render_pass.rs`;
//!   `wgpu-types/src/render.rs` `Operations<V> { load: LoadOp<V>, store }`).
//! * **`get_current_texture` devuelve un enum** `CurrentSurfaceTexture`
//!   (Success/Suboptimal/Timeout/Occluded/Outdated/Lost/Validation), no un
//!   `Result` (`src/api/surface_texture.rs`).
//! * **`RenderPipelineDescriptor`/`VertexState`/`VertexBufferLayout`** viven
//!   en el crate `wgpu` (no en `wgpu-types`), y `VertexState::buffers` es
//!   `&[Option<VertexBufferLayout>]` (`src/api/render_pipeline.rs`).
//! * **Stride de vértices múltiplo de 4**: `wgpu::VERTEX_ALIGNMENT = 4`
//!   (`wgpu-types/src/lib.rs`); el layout de 34 bytes de `lmesh` no cumple →
//!   [`crate::mesh_upload::VERTEX_STRIDE`] = 36 con padding.
//!
//! # Diferidos (documentados, no stubs)
//!
//! * **Atlas de texturas**: fuera de esta ola. Los `uv` viajan en el varying
//!   `uv` del shader listos para el atlas futuro (el shader los recibe y los
//!   pasa; el fragment los ignora por ahora).
//! * **Matriz model por chunk**: los vértices se suben ya en coordenadas de
//!   mundo (offset del chunk horneado en [`crate::mesh_upload::pack_vertices`]),
//!   así no hace falta un uniform por chunk.
//! * **Precisión f32**: las posiciones de mundo son f32; más allá de ~2²⁴
//!   unidades de bloque se pierde precisión de nodo (limitación conocida de
//!   este subset; un render origin-relative es trabajo futuro).
//!
//! # Hooks de mods (visión en NOTES.md)
//!
//! [`Renderer`], [`RenderSettings`] y [`crate::Camera`] son superficie pública
//! con builders/accessors: el frontend y los futuros mods cinemáticos/visuales
//! (capa 2 de la "Visión del ecosistema de mods" en `NOTES.md`: "cámaras
//! cinemáticas", "shaders") controlan render sin tocar internals. Los shaders
//! son WGSL inline de este módulo; la capa 3 (shaders de mods) los sustituirá
//! por módulos parametrizables.

use std::collections::BTreeMap;

use lcore::V3S;
use lmesh::BlockMesh;

use crate::camera::{Camera, Mat4};
use crate::culling::{chunk_aabb, Frustum};
use crate::mesh_upload::{chunk_offset, pack_indices, pack_vertices, VERTEX_STRIDE};

/// Errores de la ruta GPU (bootstrap y frame).
///
/// Los frames "perdidos" (Timeout/Occluded del swapchain) NO son errores:
/// [`Renderer::render`] los salta y devuelve `Ok(())` (loguea con `tracing`).
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// No hay adapter GPU disponible para la surface pedida.
    #[error("no GPU adapter available for this surface")]
    NoAdapter(#[source] wgpu::RequestAdapterError),
    /// El adapter no pudo crear el device (features/limits insuficientes,
    /// recurso compartido, etc.).
    #[error("GPU device request failed")]
    NoDevice(#[source] wgpu::RequestDeviceError),
    /// La creación de la surface falló (handle de ventana inválido, etc.).
    #[error("surface creation failed")]
    Surface(#[source] wgpu::CreateSurfaceError),
    /// Dimensiones de swapchain cero (no se puede configurar ni dividir el
    /// aspect).
    #[error("surface size must be nonzero (got {width}x{height})")]
    ZeroSurfaceSize {
        /// Ancho pedido.
        width: u32,
        /// Alto pedido.
        height: u32,
    },
    /// El adapter no ofrece ningún formato/present mode para la surface.
    #[error("surface has no supported format or present mode for this adapter")]
    NoSurfaceFormats,
    /// La surface se perdió (device lost / surface lost): hay que recrear
    /// instance→surface→renderer (ver docs de `wgpu::CurrentSurfaceTexture::Lost`).
    #[error("surface lost; recreate the renderer")]
    SurfaceLost,
    /// La configuración de la surface quedó obsoleta (cambios en la
    /// superficie subyacente): llamar a [`Renderer::resize`] y reintentar.
    #[error("surface configuration outdated; call resize() and retry")]
    SurfaceOutdated,
    /// Error de validación dentro de `get_current_texture` (ver docs de
    /// `wgpu::CurrentSurfaceTexture::Validation`).
    #[error("surface texture acquisition hit a validation error")]
    SurfaceValidation,
}

/// Parámetros de render públicos (superficie para frontend y mods).
///
/// Builder encadenable + accessors, al estilo de [`crate::Camera`]: los mods
/// cinemáticos (NOTES.md, capa visual) y el frontend Android controlan el
/// sol, el color base y la niebla sin tocar internals.
///
/// * `sun_ratio` (0..=1): intensidad del sol direccional. El llamador futuro
///   pasa `DayNightCycle::sun_ratio()` de `llight`/fase 6 (este crate NO
///   depende de `llight`: el valor entra por aquí).
/// * `base_color`: tinte global multiplicado por el color de vértice (rgb;
///   alpha = alpha de salida). Por defecto BLANCO: desde la fase 7a el color
///   lo aporta el vértice (color plano del contenido, sustituto v1 de
///   texturas — `lmesh` lo hornea desde `ContentDefinition::color`); este
///   tinte queda para efectos globales (p. ej. filtros cinematográficos de
///   mods, NOTES.md capa visual).
/// * `fog_color`/`fog_start`/`fog_end`: niebla lineal por profundidad de
///   vista. `fog_color` además es el color de limpieza del swapchain (el
///   "cielo"): la niebla se funde con el cielo a distancia.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RenderSettings {
    sun_ratio: f32,
    base_color: [f32; 4],
    fog_color: [f32; 4],
    fog_start: f32,
    fog_end: f32,
}

/// Separación mínima entre `fog_start` y `fog_end` (evita división por cero
/// en el shader).
const MIN_FOG_SPAN: f32 = 1e-3;

/// Sanitiza un color: componentes no finitos → 0.0 (total, sin NaN en la GPU).
fn sanitize_color(color: [f32; 4]) -> [f32; 4] {
    [
        if color[0].is_finite() { color[0] } else { 0.0 },
        if color[1].is_finite() { color[1] } else { 0.0 },
        if color[2].is_finite() { color[2] } else { 0.0 },
        if color[3].is_finite() { color[3] } else { 1.0 },
    ]
}

impl Default for RenderSettings {
    fn default() -> Self {
        Self {
            sun_ratio: 1.0,
            // BLANCO (sin tinte): el color lo aporta el vértice desde la
            // fase 7a (color plano por contenido). El gris 0.6 viejo era el
            // color ÚNICO del terreno (bug de la petición "colores", Gate 3).
            base_color: [1.0, 1.0, 1.0, 1.0],
            fog_color: [0.47, 0.65, 0.85, 1.0],
            fog_start: 96.0,
            fog_end: 320.0,
        }
    }
}

impl RenderSettings {
    /// Settings por defecto: sol a tope, tinte blanco (color por vértice),
    /// niebla azul-cielo de 96 a 320 unidades de bloque.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Builder: fija `sun_ratio` (clamp a `[0, 1]`; no finito → 1.0).
    #[must_use]
    pub fn with_sun_ratio(mut self, sun_ratio: f32) -> Self {
        self.sun_ratio = if sun_ratio.is_finite() {
            sun_ratio.clamp(0.0, 1.0)
        } else {
            1.0
        };
        self
    }

    /// Builder: fija el color base (componentes no finitos → 0, alpha → 1).
    #[must_use]
    pub fn with_base_color(mut self, base_color: [f32; 4]) -> Self {
        self.base_color = sanitize_color(base_color);
        self
    }

    /// Builder: fija el color de la niebla (= cielo).
    #[must_use]
    pub fn with_fog_color(mut self, fog_color: [f32; 4]) -> Self {
        self.fog_color = sanitize_color(fog_color);
        self
    }

    /// Builder: fija la niebla lineal. `fog_start` se clampa a `>= 0`;
    /// `fog_end` a `>= fog_start + MIN_FOG_SPAN` (no finitos → el mínimo).
    #[must_use]
    pub fn with_fog(mut self, fog_start: f32, fog_end: f32) -> Self {
        let start = if fog_start.is_finite() {
            fog_start.max(0.0)
        } else {
            0.0
        };
        let end = if fog_end.is_finite() {
            fog_end.max(start + MIN_FOG_SPAN)
        } else {
            start + MIN_FOG_SPAN
        };
        self.fog_start = start;
        self.fog_end = end;
        self
    }

    /// Intensidad del sol (0..=1).
    #[must_use]
    pub fn sun_ratio(&self) -> f32 {
        self.sun_ratio
    }

    /// Color base sólido (rgba).
    #[must_use]
    pub fn base_color(&self) -> [f32; 4] {
        self.base_color
    }

    /// Color de la niebla (rgba; rgb = también el color de limpieza/cielo).
    #[must_use]
    pub fn fog_color(&self) -> [f32; 4] {
        self.fog_color
    }

    /// Inicio de la niebla (profundidad de vista, unidades de bloque).
    #[must_use]
    pub fn fog_start(&self) -> f32 {
        self.fog_start
    }

    /// Fin de la niebla (>= inicio + `MIN_FOG_SPAN`).
    #[must_use]
    pub fn fog_end(&self) -> f32 {
        self.fog_end
    }
}

/// Tamaño del uniform buffer en bytes (layout documentado en [`SHADER_WGSL`]).
pub const UNIFORM_BYTES: usize = 128;
/// Offset del `sun_ratio` (componente x de `params`) en el uniform buffer.
pub const UNIFORM_SUN_RATIO_OFFSET: usize = 64;
/// Offset del `base_color` en el uniform buffer.
pub const UNIFORM_BASE_COLOR_OFFSET: usize = 80;
/// Offset del `fog_color` en el uniform buffer.
pub const UNIFORM_FOG_COLOR_OFFSET: usize = 96;
/// Offset del `fog_range` (inicio, fin) en el uniform buffer.
pub const UNIFORM_FOG_RANGE_OFFSET: usize = 112;

/// Empaqueta el uniform buffer (128 bytes, little-endian) para
/// [`Renderer::render`].
///
/// Layout (idéntico al struct `Uniforms` de [`SHADER_WGSL`], con alineación
/// WGSL implícita respetada — todos los campos caen en su offset natural):
///
/// ```text
/// offset  0..64  : view_proj (mat4x4<f32>, column-major = Mat4 de lrender)
/// offset 64..68  : params.x = sun_ratio   (params.yzw reservados a 0)
/// offset 80..96  : base_color (vec4<f32>)
/// offset 96..112 : fog_color  (vec4<f32>)
/// offset 112..120: fog_range  (vec2<f32>: inicio, fin)
/// offset 120..128: padding a 0
/// ```
///
/// Lógica pura (testeable headless): `Mat4` es column-major como exige WGSL,
/// así que las columnas se volcaran tal cual.
#[must_use]
pub fn uniform_bytes(view_proj: &Mat4, settings: &RenderSettings) -> Vec<u8> {
    let mut floats = [0.0f32; UNIFORM_BYTES / 4];
    // view_proj: columna a columna (m[col][row] → floats[col * 4 + row]).
    for col in 0..4 {
        for row in 0..4 {
            floats[col * 4 + row] = view_proj[col][row];
        }
    }
    floats[16] = settings.sun_ratio();
    let base = UNIFORM_BASE_COLOR_OFFSET / 4;
    floats[base..base + 4].copy_from_slice(&settings.base_color());
    let fog = UNIFORM_FOG_COLOR_OFFSET / 4;
    floats[fog..fog + 4].copy_from_slice(&settings.fog_color());
    let range = UNIFORM_FOG_RANGE_OFFSET / 4;
    floats[range] = settings.fog_start();
    floats[range + 1] = settings.fog_end();

    let mut out = Vec::with_capacity(UNIFORM_BYTES);
    for value in floats {
        out.extend_from_slice(&value.to_le_bytes());
    }
    out
}

/// Shader WGSL inline (vertex + fragment en un módulo).
///
/// Iluminación direccional: `sun_ratio × max(N·L, 0) × AO × light` de vértice
/// (AO y light normalizados por [`lmesh::MAX_AO`] = 3 y [`lmesh::LIGHT_MAX`]
/// = 14), con suelo ambiental [`SHADER_WGSL`] (`AMBIENT`) para que la noche
/// no sea negra a plomo. Color base sólido + niebla lineal por profundidad de
/// vista (clip `w`). El atlas de texturas está diferido: el varying `uv`
/// viaja listo para él.
///
/// La dirección del sol es una constante documentada del shader
/// (`SUN_DIRECTION`); mods futuros (capa 3 de NOTES.md) podrán promoverla a
/// uniform. Validado headless con naga en los tests (`wgsl_shaders_parse_and_validate`).
pub const SHADER_WGSL: &str = r#"
// lrender — shader de chunks (fase 6, ola 3). Ver docs de lrender::gpu.
//
// Uniform de 128 bytes; layout compatible con lrender::gpu::uniform_bytes:
// mat4x4 @0, params @64, base_color @80, fog_color @96, fog_range @112,
// padding @120 (alineación WGSL implícita: todo cae en su offset natural).

struct Uniforms {
    view_proj: mat4x4<f32>,
    params: vec4<f32>,
    base_color: vec4<f32>,
    fog_color: vec4<f32>,
    fog_range: vec2<f32>,
    _pad: vec2<f32>,
};

@group(0) @binding(0) var<uniform> uniforms: Uniforms;

// Entradas: layout de vértice de lrender::mesh_upload (stride 40). ao y
// light son u8 (offsets 32 y 33); el color es Uint8x4 en el offset 36 (rgb +
// alpha 255 fijo: wgpu 31 no tiene Uint8x3 y exige offset alínea a 4). wgpu
// mapea los formatos uint8 a u32/vec4<u32> en el shader (wgpu-core 31.0.1,
// NumericType::from_vertex_format). WGSL NO tiene tipo u8 (naga 31.0.1,
// src/front/wgsl/parse/conv.rs: solo bool/i32/u32/f32), de modo que la
// entrada se declara u32/vec4<u32> y recibe el valor exacto del byte(s).
struct VertexInput {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) ao: u32,
    @location(4) light: u32,
    // Uint8x4 (wgpu 31 no tiene Uint8x3): rgb + alpha (255 fijo, ignorado).
    @location(5) color: vec4<u32>,
};

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) shaded: f32,
    @location(3) view_depth: f32,
    @location(4) color: vec3<f32>,
};

// Replica lmesh::MAX_AO (3) y lmesh::LIGHT_MAX (14); el suelo ambiental
// evita el negro a plomo de noche.
const MAX_AO: f32 = 3.0;
const LIGHT_MAX: f32 = 14.0;
const AMBIENT: f32 = 0.05;
const SUN_DIRECTION: vec3<f32> = vec3<f32>(0.4, 1.0, 0.3);

@vertex
fn vs_main(input: VertexInput) -> VertexOutput {
    var out: VertexOutput;
    let clip = uniforms.view_proj * vec4<f32>(input.position, 1.0);
    out.clip_position = clip;
    out.normal = input.normal;
    out.uv = input.uv;
    let ao = f32(input.ao) / MAX_AO;
    let light = f32(input.light) / LIGHT_MAX;
    let ndotl = max(dot(normalize(input.normal), normalize(SUN_DIRECTION)), 0.0);
    let sun = uniforms.params.x * ndotl;
    out.shaded = max(sun, AMBIENT) * ao * light;
    // Color plano del contenido (sustituto v1 de texturas, fase 7a): u8 →
    // 0..1 (el alpha del Uint8x4 es 255 fijo: se ignora). base_color
    // (uniform) pasa a BLANCO por defecto: el tinte lo aporta el vértice.
    out.color = vec3<f32>(
        f32(input.color.x) / 255.0,
        f32(input.color.y) / 255.0,
        f32(input.color.z) / 255.0,
    );
    // w del clip = profundidad de vista (w_clip = -z_view en la proyección
    // derecha de lrender::camera); sirve de distancia para la niebla.
    out.view_depth = clip.w;
    return out;
}

@fragment
fn fs_main(input: VertexOutput) -> @location(0) vec4<f32> {
    let lit = uniforms.base_color.rgb * input.color * input.shaded;
    let span = max(uniforms.fog_range.y - uniforms.fog_range.x, 1e-4);
    let fog_amount = clamp((uniforms.fog_range.y - input.view_depth) / span, 0.0, 1.0);
    let color = mix(uniforms.fog_color.rgb, lit, fog_amount);
    return vec4<f32>(color, uniforms.base_color.a);
}
"#;

/// Tabla de atributos del vertex buffer (locations 0..5 del WGSL), con los
/// offsets de [`crate::mesh_upload`].
const VERTEX_ATTRIBUTES: &[wgpu::VertexAttribute] = &[
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x3,
        offset: crate::mesh_upload::POSITION_OFFSET,
        shader_location: 0,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x3,
        offset: crate::mesh_upload::NORMAL_OFFSET,
        shader_location: 1,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x2,
        offset: crate::mesh_upload::UV_OFFSET,
        shader_location: 2,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Uint8,
        offset: crate::mesh_upload::AO_OFFSET,
        shader_location: 3,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Uint8,
        offset: crate::mesh_upload::LIGHT_OFFSET,
        shader_location: 4,
    },
    wgpu::VertexAttribute {
        // Uint8x4 (wgpu 31 no tiene Uint8x3): rgb + alpha 255 fijo.
        format: wgpu::VertexFormat::Uint8x4,
        offset: crate::mesh_upload::COLOR_OFFSET,
        shader_location: 5,
    },
];

/// Buffers GPU subidos de un chunk: vértices (stride
/// [`crate::mesh_upload::VERTEX_STRIDE`]) + índices `u32`.
pub struct ChunkGpu {
    vertex_buffer: wgpu::Buffer,
    index_buffer: wgpu::Buffer,
    index_count: u32,
}

impl ChunkGpu {
    /// Número de índices del chunk (múltiplo de 6; > 0: los chunks vacíos no
    /// se suben, ver [`ChunkMeshes::upload_chunk`]).
    #[must_use]
    pub fn index_count(&self) -> u32 {
        self.index_count
    }

    /// Buffer de vértices (stride 36, layout de [`crate::mesh_upload`]).
    #[must_use]
    pub fn vertex_buffer(&self) -> &wgpu::Buffer {
        &self.vertex_buffer
    }

    /// Buffer de índices (`u32` LE, [`wgpu::IndexFormat::Uint32`]).
    #[must_use]
    pub fn index_buffer(&self) -> &wgpu::Buffer {
        &self.index_buffer
    }
}

/// Registro `V3S` → buffers GPU subidos de cada chunk.
///
/// `BTreeMap` (iteración determinista por posición, el mismo espíritu de
/// determinismo de `lmesh`/`lmap`). La subida hornea el offset del chunk en
/// los vértices ([`crate::mesh_upload::pack_vertices`]), así no hay matrices
/// model por draw.
#[derive(Default)]
pub struct ChunkMeshes {
    chunks: BTreeMap<V3S, ChunkGpu>,
}

impl ChunkMeshes {
    /// Registro vacío.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sube `mesh` como el chunk en `pos` (reemplaza cualquier subida
    /// previa).
    ///
    /// Una malla vacía ([`lmesh::BlockMesh::is_empty`]) NO sube buffers
    /// (wgpu paniquea con buffers de tamaño cero): elimina la subida previa
    /// si la hay. El offset de mundo se hornea en los vértices con
    /// [`chunk_offset`].
    pub fn upload_chunk(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pos: V3S,
        mesh: &BlockMesh,
    ) {
        if mesh.is_empty() {
            self.chunks.remove(&pos);
            return;
        }
        let offset = chunk_offset(pos);
        let vertex_bytes = pack_vertices(mesh, offset);
        let index_bytes = pack_indices(mesh);

        // COPY_DST es OBLIGATORIO aquí: `Queue::write_buffer` valida que el
        // buffer tenga ese usage (`validate_write_buffer_impl` →
        // `check_usage(COPY_DST)`, wgpu-core-31.0.1 src/device/queue.rs:1027).
        // Sin él, cada subida de chunk era un
        // Validation Error — y con el handler de errores DEFAULT de wgpu
        // (pánico, `default_error_handler -> !`) eso MATA el proceso: así
        // crasheaba el teléfono del propietario (master 2026-12-18) después
        // del bootstrap, y en el emulador (con el handler no-fatal de este
        // crate) el terreno nunca subía y solo se veía el cielo. Bug
        // encontrado por el smoke del emulador (Gate 2, 2026-12-19).
        let vertex_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("chunk-vertices"),
            size: vertex_bytes.len() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&vertex_buffer, 0, &vertex_bytes);

        let index_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("chunk-indices"),
            size: index_bytes.len() as u64,
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&index_buffer, 0, &index_bytes);

        // usize → u32: un MapBlock de 16³ emite como máximo 6·4096 caras
        // × 6 índices = 147456, lejos del máximo de u32.
        let index_count = mesh.index_count() as u32;
        self.chunks.insert(
            pos,
            ChunkGpu {
                vertex_buffer,
                index_buffer,
                index_count,
            },
        );
    }

    /// Elimina el chunk en `pos`; devuelve si existía.
    pub fn remove_chunk(&mut self, pos: V3S) -> bool {
        self.chunks.remove(&pos).is_some()
    }

    /// Elimina todos los chunks.
    pub fn clear(&mut self) {
        self.chunks.clear();
    }

    /// Número de chunks subidos.
    #[must_use]
    pub fn len(&self) -> usize {
        self.chunks.len()
    }

    /// ¿No hay chunks subidos?
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.chunks.is_empty()
    }

    /// ¿Hay chunk subido en `pos`?
    #[must_use]
    pub fn contains(&self, pos: V3S) -> bool {
        self.chunks.contains_key(&pos)
    }

    /// El chunk de `pos`, si está subido.
    #[must_use]
    pub fn get(&self, pos: V3S) -> Option<&ChunkGpu> {
        self.chunks.get(&pos)
    }

    /// Itera `(pos, chunk)` en orden determinista de `V3S`.
    pub fn iter(&self) -> impl Iterator<Item = (V3S, &ChunkGpu)> + '_ {
        self.chunks.iter().map(|(&pos, chunk)| (pos, chunk))
    }
}

/// Vértice del overlay 2D del HUD (fase 7a): posición en **clip space** +
/// color rgba. La conversión px→clip la hace el frontend (`landroid::hud`);
/// lrender solo dibuja (mecanismo vs política).
///
/// Clip space 2D: `x, y ∈ [-1, 1]` con **y hacia ARRIBA** (convención de
/// clip de wgpu/WebGPU); el llamador voltea la `y` de pantalla (que crece
/// hacia abajo) al convertir.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverlayVertex {
    /// Posición en clip space.
    pub pos: [f32; 2],
    /// Color rgba (el alpha se mezcla con `BlendState::ALPHA_BLENDING`).
    pub color: [f32; 4],
}

/// Malla del overlay 2D del HUD: triángulos en clip space con color por
/// vértice. La construye el frontend (quad por quad); [`Renderer::render`]
/// la dibuja ENCAPSULADO encima de los chunks (pass propio sin depth,
/// blending alfa). Malla vacía = no se dibuja nada (no-op).
#[derive(Clone, Debug, Default)]
pub struct OverlayMesh {
    /// Vértices (cualquier orden; los índices deciden la topología).
    pub vertices: Vec<OverlayVertex>,
    /// Índices u32 (triángulos).
    pub indices: Vec<u32>,
}

/// Stride del buffer de vértices del overlay: 2×f32 (pos) + 4×f32 (color) =
/// 24 bytes (múltiplo de `wgpu::VERTEX_ALIGNMENT` = 4).
const OVERLAY_VERTEX_STRIDE: u64 = 24;

/// Shader del overlay 2D: re-expone la posición de clip tal cual (z=0, w=1)
/// y pasa el color al fragment (sin luz, sin niebla: es UI).
const OVERLAY_WGSL: &str = r#"
// lrender — shader del overlay 2D del HUD (fase 7a). Sin uniforms: la
// geometría llega ya en clip space (landroid::hud) y el color por vértice.
struct OverlayInput {
    @location(0) pos: vec2<f32>,
    @location(1) color: vec4<f32>,
};

struct OverlayOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) color: vec4<f32>,
};

@vertex
fn vs_main(input: OverlayInput) -> OverlayOutput {
    var out: OverlayOutput;
    out.clip_position = vec4<f32>(input.pos, 0.0, 1.0);
    out.color = input.color;
    return out;
}

@fragment
fn fs_main(input: OverlayOutput) -> @location(0) vec4<f32> {
    return input.color;
}
"#;

/// Atributos del vertex buffer del overlay (locations 0..1 del WGSL).
const OVERLAY_VERTEX_ATTRIBUTES: &[wgpu::VertexAttribute] = &[
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x2,
        offset: 0,
        shader_location: 0,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x4,
        offset: 8,
        shader_location: 1,
    },
];

/// Vertex shader del quad de post-proceso (pantalla completa).
/// Emiten UVs en `@location(0)` que el fragment shader del efecto usa para
/// muestrear la textura de escena (binding 1). Sin bind groups propios: el
/// fragment del efecto lleva uniformes (binding 0), escena (binding 1) y
/// sampler (binding 2).
const POSTPROCESS_VERTEX_WGSL: &str = r#"
// lrender — vertex shader del quad de post-proceso (capa 3).
struct PostprocessVertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vertex_index: u32) -> PostprocessVertexOutput {
    var out: PostprocessVertexOutput;
    // Quad de pantalla completa: triángulo de 3 vértices en clip space.
    // `& 1` (literal i32): WGSL NO permite mezclar `i32 & u32` en `&`
    // (`InvalidBinaryOperandTypes`), el bug que el Gate 2 cazó con un
    // `Validation Error` por frame.
    let x = f32(i32(vertex_index) - 1);
    let y = f32((i32(vertex_index) & 1) * 2 - 1);
    out.clip_position = vec4<f32>(x, y, 0.0, 1.0);
    // UV con origen arriba-izquierda (convención de la surface wgpu).
    out.uv = vec2<f32>((x + 1.0) / 2.0, (1.0 - y) / 2.0);
    return out;
}
"#;

/// Tamaño del uniform buffer de post-proceso (fijo: 256 bytes, cubre todos
/// los efectos curados con márgen). Los valores se escriben según el orden
/// de `lshader::ResolvedShader::uniforms` (cada uniforme ocupa 16 bytes por
/// alineación WGSL natural).
const POSTPROCESS_UNIFORM_BYTES: u64 = 256;

/// Fragment shader passthrough embebido: copia la textura de escena sin
/// modificarla. Se usa cuando no hay efecto de mod activo, para que el
/// post-proceso siempre tenga un pipeline válido y el flujo sea uniforme
/// (siempre se dibuja en la escena fuera de pantalla y luego se muestra).
const POSTPROCESS_PASSTHROUGH_WGSL: &str = r#"
// Passthrough: copia la escena sin modificarla. SIN uniformes a propósito:
// naga rechaza structs vacíos (`TypeError::EmptyStruct`) y un uniform de
// tamaño cero no es válido en el address space uniform (el bug que el Gate 2
// del emulador cazó con `Validation Error` por frame). El binding 0 del
// bind group (uniform buffer de efectos) queda sin referenciar por este
// shader, algo que wgpu permite.
@group(0) @binding(1) var scene_texture: texture_2d<f32>;
@group(0) @binding(2) var scene_sampler: sampler;

@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    return textureSample(scene_texture, scene_sampler, uv);
}
"#;

/// Renderizador completo: surface configurada, pipelines (chunks + overlay
/// 2D), uniform buffer y registro de chunks.
///
/// # Flujo del frontend (Android, fase 6-7)
///
/// ```no_run
/// # use lrender::Renderer;
/// # async fn demo(instance: &wgpu::Instance, surface: wgpu::Surface<'static>) -> Result<(), lrender::Error> {
/// // 1. Bootstrap (adapter → device → surface config → pipelines → buffers).
/// let mut renderer = Renderer::bootstrap(instance, surface, 1280, 720).await?;
/// // 2. Por cada chunk recepcionado/mallado (lmesh::mesh_block):
/// //    renderer.upload_chunk(pos, &mesh);
/// // 3. Loop de frame: mover la cámara (pública, hooks de mods) y dibujar.
/// //    El overlay 2D del HUD (None = sin HUD) se dibuja encima (fase 7a).
/// let camera = lrender::Camera::new(lcore::V3F::ZERO, 90.0, 0.0);
/// renderer.render(&camera, None)?;
/// # Ok(())
/// # }
/// ```
///
/// El instance y la surface los crea el frontend (posee la ventana); el
/// resto de la ruta GPU (adapter→device→pipelines→buffers) lo hace
/// [`Renderer::bootstrap`].
pub struct Renderer<'s> {
    surface: wgpu::Surface<'s>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    /// Pipeline del overlay 2D del HUD (sin depth, blending alfa).
    overlay_pipeline: wgpu::RenderPipeline,
    uniform_buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    depth_texture: wgpu::Texture,
    depth_view: wgpu::TextureView,
    /// Ruta de post-proceso (capa 3): textura fuera de pantalla donde se
    /// dibuja la escena, pipeline del efecto del mod y sus recursos.
    /// `None` = sin efecto (la escena va directo a la surface).
    scene_texture: wgpu::Texture,
    scene_view: wgpu::TextureView,
    postprocess_pipeline: Option<wgpu::RenderPipeline>,
    postprocess_bind_group_layout: wgpu::BindGroupLayout,
    postprocess_bind_group: Option<wgpu::BindGroup>,
    postprocess_uniform_buffer: wgpu::Buffer,
    postprocess_sampler: wgpu::Sampler,
    /// WGSL del efecto de post-proceso activo (Fase 11/17): caché del
    /// último WGSL aplicado para que [`Renderer::set_postprocess_effect`]
    /// sea barato cuando el frontend lo llama cada frame con el mismo
    /// efecto (no se recrea shader/pipeline ni se reescriben uniforms).
    /// `None` = passthrough.
    postprocess_wgsl: Option<String>,
    chunks: ChunkMeshes,
    settings: RenderSettings,
}

/// `required_limits` del `DeviceDescriptor` del bootstrap: las limits por
/// defecto de wgpu 31 clamp-eadas campo a campo a las que reporta el
/// adapter.
///
/// # Por qué existe (raíz del bug de la pantalla negra, LAVA LZX407)
///
/// `wgpu::DeviceDescriptor::default()` trae `required_limits:
/// Limits::default()` (derive en `wgpu-types-31.0.1/src/device.rs:36-51`;
/// `impl Default for Limits` → `Limits::defaults()` en
/// `wgpu-types-31.0.1/src/limits.rs:372-376`), y esa tabla pide
/// `max_inter_stage_shader_variables: 16`
/// (`wgpu-types-31.0.1/src/limits.rs:482`). `request_device` valida las
/// requested contra las del adapter SIN clamp
/// (`wgpu-core-31.0.1/src/instance.rs:1395-1403` →
/// `validate_device_descriptor` → `check_limits(&desc.required_limits,
/// &caps.limits)` en `wgpu-core-31.0.1/src/instance.rs:1384-1386`;
/// `check_limits` en `wgpu-core-31.0.1/src/limits.rs:61-73` delega en
/// [`wgpu::Limits::check_limits_with_fail_fn`],
/// `wgpu-types-31.0.1/src/limits.rs:929-948`: un campo `Ordering::Less`
/// falla si requested > allowed). Un driver que reporte 15 en ese campo —
/// el MTK mt6765: Vulkan `min(vertex_out, frag_in)/4 - 1` = 15
/// (`wgpu-hal-31.0.1/src/vulkan/adapter.rs:1940-1944`) y GLES fallback
/// hardcodeado 15 cuando `GL_MAX_VARYING_COMPONENTS` devuelve 0 (deprecado
/// desde GL 3.2 core; `wgpu-hal-31.0.1/src/gles/adapter.rs:875-886`)—
/// hacía fallar `request_device` con
/// `LimitsExceeded { requested: 16, allowed: 15 }` en AMBOS backends →
/// bootstrap imposible → pantalla negra.
///
/// # El clamp
///
/// [`wgpu::Limits::or_worse_values_from`]
/// (`wgpu-types-31.0.1/src/limits.rs:985-1001`, documentado allí como
/// "for clamping requests for values beyond the supported limits") toma el
/// peor valor por campo: `min` en las limits-máximo (la casi totalidad) y
/// `max` en las alignment (que son mínimos, `Ordering::Greater` en la macro
/// `with_limits!`, `wgpu-types-31.0.1/src/limits.rs:20-105`). Con
/// `requested = defaults()` el resultado satisface
/// `check_limits(requested, adapter_limits)` para CUALQUIER adapter:
/// nunca se pide más de lo soportado (ni menos alignment de la mínima), y
/// en devices con limits mayores que la tabla NO se degrada nada (el clamp
/// es `min(pedido, adapter)` campo a campo). `adapter_limits` debe ser
/// [`wgpu::Adapter::limits`] (la misma `caps.limits` contra la que valida
/// wgpu-core: `wgpu-core-31.0.1/src/instance.rs:1132-1134`).
#[must_use]
pub fn device_limits_for(adapter_limits: &wgpu::Limits) -> wgpu::Limits {
    wgpu::Limits::default().or_worse_values_from(adapter_limits)
}

impl<'s> Renderer<'s> {
    /// Bootstrap completo de la ruta GPU: adapter → device → configuración
    /// de la surface → shader/pipeline/uniforms → textura de profundidad.
    ///
    /// * `instance` y `surface` los aporta el frontend (posee la ventana);
    ///   `width`/`height` son las dimensiones iniciales del swapchain
    ///   (cero → [`Error::ZeroSurfaceSize`]).
    /// * Pide el adapter con [`wgpu::PowerPreference::LowPower`] (idioma
    ///   móvil/Android) compatible con la surface, y un device con los
    ///   descriptors por defecto (sin features opt-in: los uniform buffers
    ///   son universales, ver el módulo) pero con las `required_limits`
    ///   clamp-eadas a las del adapter ([`device_limits_for`]: el
    ///   descriptor default pide la tabla de wgpu y wgpu-core la valida SIN
    ///   clamp — drivers mínimos como el MTK mt6765 reportan 15 donde la
    ///   tabla pide 16 y el bootstrap moría con `LimitsExceeded` →
    ///   pantalla negra).
    /// * La configuración de la surface sale de
    ///   [`wgpu::Surface::get_default_config`] (primer formato y present mode
    ///   soportados; `None` → [`Error::NoSurfaceFormats`]).
    pub async fn bootstrap(
        instance: &wgpu::Instance,
        surface: wgpu::Surface<'s>,
        width: u32,
        height: u32,
    ) -> Result<Self, Error> {
        if width == 0 || height == 0 {
            return Err(Error::ZeroSurfaceSize { width, height });
        }

        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                compatible_surface: Some(&surface),
                ..Default::default()
            })
            .await
            .map_err(Error::NoAdapter)?;

        // wgpu 31: request_device devuelve (Device, Queue).
        //
        // FIX pantalla negra (log del propietario, 2026-12-18): el
        // descriptor default pide las limits de la tabla de wgpu
        // (`Limits::defaults()`: max_inter_stage_shader_variables = 16 —
        // wgpu-types-31.0.1 src/limits.rs:482) y wgpu-core las valida SIN
        // clamp contra las del adapter (wgpu-core-31.0.1
        // src/instance.rs:1384-1386 → check_limits). El MTK mt6765 reporta
        // 15 en AMBOS backends (Vulkan: wgpu-hal
        // src/vulkan/adapter.rs:1940-1944; GLES: fallback hardcodeado 15,
        // wgpu-hal src/gles/adapter.rs:875-886) → `LimitsExceeded
        // { requested: 16, allowed: 15 }` → bootstrap imposible. El clamp
        // `or_worse_values_from` (wgpu-types src/limits.rs:985-1001) pide
        // min(default, adapter) por campo: pasa en devices de 15 SIN
        // degradar los que reportan más. Ver [`device_limits_for`].
        let descriptor = wgpu::DeviceDescriptor {
            required_limits: device_limits_for(&adapter.limits()),
            ..wgpu::DeviceDescriptor::default()
        };
        let (device, queue) = adapter
            .request_device(&descriptor)
            .await
            .map_err(Error::NoDevice)?;

        // Handler de errores NO fatal (política de la app: loguear-y-degradar,
        // nunca paniquear). El handler DEFAULT de wgpu panifica ante cualquier
        // error de validación (`default_error_handler(err) -> !` en
        // wgpu-core-31.0.1 src/error.rs:191-194: log + `panic!("wgpu error:
        // {err}")`), matando el proceso antes de que la política de degradar
        // pueda actuar. Caso real (emulador Android 12, 2026-12-19): el
        // adapter Vulkan SwiftShader "Subzero" reporta `max_buffer_size = 0`
        // (bug del driver: wgpu-hal vulkan/adapter.rs:1703-1707 toma
        // `maintenance_4.max_buffer_size` tal cual) → el device clamp-ado
        // permite buffers de 0 bytes → `create_buffer('uniforms', 128 B)` →
        // Validation Error → pánico → crash. Con este handler el mismo error
        // se LOGUEA y wgpu devuelve un recurso inválido: la app sobrevive y
        // el diagnóstico continúa por los logs y los milestones del frontend.
        // Se instala INMEDIATAMENTE tras request_device (antes de crear
        // cualquier recurso) para cubrir todo el ciclo de vida del device.
        device.on_uncaptured_error(std::sync::Arc::new(|err: wgpu::Error| {
            // El `Display` de `wgpu::Error` solo trae la clase ("Validation
            // Error"); el `Debug` trae el mensaje concreto y la cadena de
            // fuentes, imprescindible para diagnosticar en logcat.
            tracing::error!("wgpu error (no fatal; logueado, no pánico): {err}; detalle: {err:?}");
        }));

        let config = surface
            .get_default_config(&adapter, width, height)
            .ok_or(Error::NoSurfaceFormats)?;
        surface.configure(&device, &config);

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("chunk-shader"),
            source: wgpu::ShaderSource::Wgsl(SHADER_WGSL.into()),
        });

        // Uniform buffer en group 0 / binding 0 (decisión documentada: en
        // wgpu 31 las push constants son "immediates", feature opt-in; el
        // uniform buffer es universal — ver el módulo).
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("uniforms-layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("chunk-pipeline-layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("chunk-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: VERTEX_STRIDE,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: VERTEX_ATTRIBUTES,
                })],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                strip_index_format: None,
                // Winding antihorario visto desde el exterior (garantía de
                // lmesh, testeada allí): CCW = frente, se culle el dorso.
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: Some(wgpu::Face::Back),
                unclipped_depth: false,
                polygon_mode: wgpu::PolygonMode::Fill,
                conservative: false,
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth24Plus,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: 1,
                mask: u64::MAX,
                alpha_to_coverage_enabled: false,
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: config.format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });

        // Pipeline del overlay 2D del HUD (fase 7a): SIN depth (se dibuja
        // encima de los chunks en un pass posterior) y con blending alfa
        // (el joystick semi-transparente lo necesita). Sin bind groups: la
        // geometría llega en clip space y el color por vértice.
        let overlay_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("overlay-shader"),
            source: wgpu::ShaderSource::Wgsl(OVERLAY_WGSL.into()),
        });
        let overlay_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("overlay-pipeline"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &overlay_shader,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: OVERLAY_VERTEX_STRIDE,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: OVERLAY_VERTEX_ATTRIBUTES,
                })],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                // UI: sin culling (los quads del HUD miran a cámara).
                cull_mode: None,
                unclipped_depth: false,
                polygon_mode: wgpu::PolygonMode::Fill,
                conservative: false,
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState {
                count: 1,
                mask: u64::MAX,
                alpha_to_coverage_enabled: false,
            },
            fragment: Some(wgpu::FragmentState {
                module: &overlay_shader,
                entry_point: Some("fs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: config.format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });

        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("uniforms"),
            size: UNIFORM_BYTES as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("uniforms-bind-group"),
            layout: &bind_group_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &uniform_buffer,
                    offset: 0,
                    size: None,
                }),
            }],
        });

        let (depth_texture, depth_view) = create_depth(&device, width, height);

        // Textura de escena fuera de pantalla para el post-proceso (capa 3).
        // Se dibujan los chunks aquí y luego se aplica el efecto del mod.
        let scene_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("scene"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: config.format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let scene_view = scene_texture.create_view(&wgpu::TextureViewDescriptor::default());

        // Sampler para muestrear la escena en el fragment del efecto.
        let postprocess_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("scene-sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });

        // Bind group layout del post-proceso: uniforme (0), escena (1),
        // sampler (2). Solo el fragment stage los referencia.
        let postprocess_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("postprocess-layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });

        let postprocess_uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("postprocess-uniforms"),
            size: POSTPROCESS_UNIFORM_BYTES,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // Ceros iniciales: un uniform buffer sin escribir es indefinido para
        // los efectos que lo lean (el passthrough no lo usa, pero los
        // efectos curados/DSL sí pueden leerlo antes del primer
        // `set_postprocess_uniforms`).
        queue.write_buffer(
            &postprocess_uniform_buffer,
            0,
            &vec![0u8; POSTPROCESS_UNIFORM_BYTES as usize],
        );

        // Bind group inicial (sin efecto: uniforme de ceros, escena +
        // sampler). El uniforme se rellena al activar un efecto.
        let postprocess_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("postprocess-bind-group"),
            layout: &postprocess_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &postprocess_uniform_buffer,
                        offset: 0,
                        size: None,
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&scene_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&postprocess_sampler),
                },
            ],
        });

        // Pipeline de post-proceso por defecto (passthrough: copia la escena
        // sin modificarla). Siempre hay un pipeline de post-proceso para que
        // el flujo de render sea uniforme (escena fuera de pantalla → surface).
        let pp_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("postprocess-passthrough-shader"),
            source: wgpu::ShaderSource::Wgsl(POSTPROCESS_PASSTHROUGH_WGSL.into()),
        });
        let pp_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("postprocess-passthrough-layout"),
            bind_group_layouts: &[Some(&postprocess_bind_group_layout)],
            immediate_size: 0,
        });
        let pp_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("postprocess-passthrough-pipeline"),
            layout: Some(&pp_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("postprocess-vertex-shader"),
                    source: wgpu::ShaderSource::Wgsl(POSTPROCESS_VERTEX_WGSL.into()),
                }),
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None,
                unclipped_depth: false,
                polygon_mode: wgpu::PolygonMode::Fill,
                conservative: false,
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState {
                count: 1,
                mask: u64::MAX,
                alpha_to_coverage_enabled: false,
            },
            fragment: Some(wgpu::FragmentState {
                module: &pp_shader,
                entry_point: Some("fs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: config.format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });

        tracing::info!(
            width,
            height,
            format = ?config.format,
            "lrender: renderer bootstrap complete"
        );

        Ok(Self {
            surface,
            device,
            queue,
            config,
            pipeline,
            overlay_pipeline,
            uniform_buffer,
            bind_group,
            depth_texture,
            depth_view,
            scene_texture,
            scene_view,
            postprocess_pipeline: Some(pp_pipeline),
            postprocess_bind_group_layout,
            postprocess_bind_group: Some(postprocess_bind_group),
            postprocess_uniform_buffer,
            postprocess_sampler,
            postprocess_wgsl: None,
            chunks: ChunkMeshes::new(),
            settings: RenderSettings::default(),
        })
    }

    /// Reconfigura el swapchain y recreate la profundidad a `width`×`height`
    /// (llamar al redimensionar la ventana; cero = no-op con logueo).
    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            tracing::warn!("lrender: resize con dimensiones cero ignorado");
            return;
        }
        if self.config.width == width && self.config.height == height {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);
        let (depth_texture, depth_view) = create_depth(&self.device, width, height);
        self.depth_texture = depth_texture;
        self.depth_view = depth_view;

        // Recrear la escena fuera de pantalla y su bind group (la vista
        // cambió de tamaño).
        let scene_texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("scene"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.config.format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let scene_view = scene_texture.create_view(&wgpu::TextureViewDescriptor::default());
        let scene_view_for_bg = scene_texture.create_view(&wgpu::TextureViewDescriptor::default());
        self.scene_texture = scene_texture;
        self.scene_view = scene_view;

        // Recrear el bind group de post-proceso (la vista cambió de tamaño).
        // El uniforme y el sampler se reutilizan.
        let postprocess_bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("postprocess-bind-group"),
            layout: &self.postprocess_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &self.postprocess_uniform_buffer,
                        offset: 0,
                        size: None,
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&scene_view_for_bg),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.postprocess_sampler),
                },
            ],
        });
        self.postprocess_bind_group = Some(postprocess_bind_group);
    }

    /// Dimensiones actuales del swapchain.
    #[must_use]
    pub fn size(&self) -> (u32, u32) {
        (self.config.width, self.config.height)
    }

    /// El device wgpu (para recursos del frontend/mods futuros).
    #[must_use]
    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    /// La queue wgpu.
    #[must_use]
    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    /// Los settings de render actuales.
    #[must_use]
    pub fn settings(&self) -> &RenderSettings {
        &self.settings
    }

    /// La textura de profundidad del swapchain (adjunto del pass; se
    /// recreate en [`Renderer::resize`]).
    #[must_use]
    pub fn depth_texture(&self) -> &wgpu::Texture {
        &self.depth_texture
    }

    /// Sustituye los settings de render (sol, color base, niebla): la
    /// superficie que controlan frontend y mods cinemáticos (NOTES.md).
    pub fn set_settings(&mut self, settings: RenderSettings) {
        self.settings = settings;
    }

    /// Activa un efecto de post-proceso de capa 3 para el siguiente frame.
    ///
    /// `wgsl` es el fragment shader resuelto por [`lshader::resolve`] (el
    /// vertex shader de pantalla completa es fijo en este crate). El efecto
    /// muestrea la textura de escena (binding 1) con su sampler (binding 2)
    /// y lee sus uniformes del buffer de binding 0. `None` desactiva el
    /// efecto y la escena va directo a la surface.
    ///
    /// Nunca hace pánico: un WGSL inválido se ignora y deja el efecto
    /// desactivado (la escena sigue renderizándose sin post-proceso).
    pub fn set_postprocess_effect(&mut self, wgsl: Option<&str>) {
        // Normaliza: vacío/espacios = limpiar el efecto (passthrough).
        let requested = wgsl.map(str::trim).filter(|source| !source.is_empty());
        // Caché (Fase 11/17): el frontend llama a este método cada frame
        // mientras el mod mantenga el efecto; si ya está activo el mismo
        // WGSL (o ya hay passthrough y se pide passthrough) no hay nada que
        // recrear.
        match (requested, self.postprocess_wgsl.as_deref()) {
            (Some(active), Some(cached)) if active == cached => return,
            (None, None) => return,
            _ => {}
        }
        // Validación real (Fase 11/17): `lshader::resolve` con WGSL crudo +
        // consentimiento (naga 31) ANTES de tocar la GPU. Un WGSL inválido
        // se rechaza y conserva el efecto actual (logueado): nunca se
        // recrea un pipeline roto ni se tumba el frame.
        let fragment: String = match requested {
            None => POSTPROCESS_PASSTHROUGH_WGSL.to_string(),
            Some(source) => {
                if !source.contains("fs_main") {
                    tracing::warn!(
                        "lrender: post-proceso rechazado: el WGSL no declara el entry point fs_main"
                    );
                    return;
                }
                let policy = lshader::ShaderPolicy::allow_raw(lshader::ShaderLimits::default());
                let resolved =
                    lshader::resolve(lshader::ShaderSource::Raw(source.to_string()), &policy);
                if let Some(err) = &resolved.error {
                    tracing::warn!(%err, "lrender: post-proceso rechazado (WGSL inválido); se conserva el efecto actual");
                    return;
                }
                if resolved.is_fallback() {
                    tracing::warn!("lrender: post-proceso en fallback passthrough; se conserva el efecto actual");
                    return;
                }
                // Validación COMPLETA de naga (parse + Validator): el simple
                // parseo tolera WGSL que el validador rechaza (p. ej. structs
                // vacíos) y eso llegaría a la GPU como `Validation Error` en
                // tiempo de ejecución (el bug del Gate 2).
                if let Err(err) = lshader::validate_full(&resolved.plan.wgsl, &policy.limits) {
                    tracing::warn!(%err, "lrender: post-proceso rechazado (naga validate); se conserva el efecto actual");
                    return;
                }
                resolved.plan.wgsl
            }
        };
        let shader = self
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("postprocess-shader"),
                source: wgpu::ShaderSource::Wgsl(fragment.into()),
            });

        let pipeline_layout = self
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("postprocess-pipeline-layout"),
                bind_group_layouts: &[Some(&self.postprocess_bind_group_layout)],
                immediate_size: 0,
            });

        let pipeline = self
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("postprocess-pipeline"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &self
                        .device
                        .create_shader_module(wgpu::ShaderModuleDescriptor {
                            label: Some("postprocess-vertex-shader"),
                            source: wgpu::ShaderSource::Wgsl(POSTPROCESS_VERTEX_WGSL.into()),
                        }),
                    entry_point: Some("vs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    strip_index_format: None,
                    front_face: wgpu::FrontFace::Ccw,
                    cull_mode: None,
                    unclipped_depth: false,
                    polygon_mode: wgpu::PolygonMode::Fill,
                    conservative: false,
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState {
                    count: 1,
                    mask: u64::MAX,
                    alpha_to_coverage_enabled: false,
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: self.config.format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            });

        // Uniforme por defecto (ceros); el host puede sobrescribirlo luego
        // con `set_postprocess_uniforms`. Ceros es seguro: la mayoría de los
        // efectos curados interpretan 0 como "sin efecto".
        self.queue.write_buffer(
            &self.postprocess_uniform_buffer,
            0,
            &vec![0u8; POSTPROCESS_UNIFORM_BYTES as usize],
        );

        self.postprocess_pipeline = Some(pipeline);
        self.postprocess_wgsl = requested.map(str::to_string);
        tracing::info!(
            effect = self.postprocess_wgsl.is_some(),
            "lrender: efecto de post-proceso aplicado (capa 3)"
        );
    }

    /// Sobrescribe los valores de uniforme del efecto activo (bytes
    /// little-endian, orden de `lshader::ResolvedShader::uniforms`).
    /// `None` deja los valores por defecto (ceros).
    pub fn set_postprocess_uniforms(&mut self, values: Option<&[u8]>) {
        let Some(values) = values else {
            return;
        };
        let len = values.len().min(POSTPROCESS_UNIFORM_BYTES as usize);
        self.queue
            .write_buffer(&self.postprocess_uniform_buffer, 0, &values[..len]);
    }

    /// Sube `mesh` como el chunk en `pos` (delegado en
    /// [`ChunkMeshes::upload_chunk`] con el device/queue propios).
    pub fn upload_chunk(&mut self, pos: V3S, mesh: &BlockMesh) {
        self.chunks
            .upload_chunk(&self.device, &self.queue, pos, mesh);
    }

    /// Elimina el chunk en `pos`; devuelve si existía.
    pub fn remove_chunk(&mut self, pos: V3S) -> bool {
        self.chunks.remove_chunk(pos)
    }

    /// Elimina todos los chunks subidos.
    pub fn clear_chunks(&mut self) {
        self.chunks.clear();
    }

    /// Número de chunks subidos.
    #[must_use]
    pub fn chunk_count(&self) -> usize {
        self.chunks.len()
    }

    /// El registro de chunks.
    #[must_use]
    pub fn chunks(&self) -> &ChunkMeshes {
        &self.chunks
    }

    /// Un frame completo: uniforms (view-projection + settings) → acquire de
    /// la surface → clear + draws de los chunks visibles (frustum culling con
    /// [`Camera::frustum`]) → submit → present.
    ///
    /// Los frames que el swapchain marca `Timeout`/`Occluded` se salta y
    /// devuelven `Ok(())` (logueo `debug`); `Outdated`/`Lost`/`Validation`
    /// son [`Error`]. El color de limpieza es el `fog_color` de los settings
    /// (niebla fusionada con el cielo).
    pub fn render(&mut self, camera: &Camera, overlay: Option<&OverlayMesh>) -> Result<(), Error> {
        let aspect = self.config.width as f32 / self.config.height as f32;

        // Uniforms del frame: view-projection + settings.
        let view_proj = camera.view_projection(aspect);
        self.queue.write_buffer(
            &self.uniform_buffer,
            0,
            &uniform_bytes(&view_proj, &self.settings),
        );

        // wgpu 31: get_current_texture devuelve un enum (no Result).
        let surface_texture = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(texture)
            | wgpu::CurrentSurfaceTexture::Suboptimal(texture) => texture,
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                tracing::debug!("lrender: frame saltado (timeout/ocluido)");
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Outdated => return Err(Error::SurfaceOutdated),
            wgpu::CurrentSurfaceTexture::Lost => return Err(Error::SurfaceLost),
            wgpu::CurrentSurfaceTexture::Validation => return Err(Error::SurfaceValidation),
        };

        let fog = self.settings.fog_color();
        let clear = wgpu::Color {
            r: f64::from(fog[0]),
            g: f64::from(fog[1]),
            b: f64::from(fog[2]),
            a: 1.0,
        };

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("frame"),
            });
        {
            let view = surface_texture
                .texture
                .create_view(&wgpu::TextureViewDescriptor {
                    label: None,
                    format: None,
                    dimension: None,
                    usage: None,
                    aspect: wgpu::TextureAspect::All,
                    base_mip_level: 0,
                    mip_level_count: None,
                    base_array_layer: 0,
                    array_layer_count: None,
                    swizzle: wgpu::TextureComponentSwizzle::default(),
                });
            // Pass 1 (chunks): dibuja la escena en la textura fuera de
            // pantalla (`scene_view`), no directamente en la surface. Así el
            // post-proceso de capa 3 puede muestrearla antes de mostrarla.
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("chunks"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.scene_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(clear),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });

            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, Some(&self.bind_group), &[]);

            // Frustum culling: solo los chunks que intersecan el cono de
            // visión (AABB del chunk = [16·pos, 16·pos+16]³).
            let frustum: Frustum = camera.frustum(aspect);
            for (pos, chunk) in self.chunks.iter() {
                if chunk.index_count() == 0 || !frustum.intersects_aabb(&chunk_aabb(pos)) {
                    continue;
                }
                pass.set_vertex_buffer(0, Some(chunk.vertex_buffer.slice(..)));
                pass.set_index_buffer(chunk.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..chunk.index_count(), 0, 0..1);
            }
            drop(pass);

            // Pass 2 (post-proceso, capa 3): lleva la escena (con el efecto
            // del mod, o passthrough si no hay) de `scene_texture` a la
            // surface. Quad de pantalla completa sin vertex buffer: el vertex
            // shader genera las UVs desde `vertex_index`.
            {
                let mut pp_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("postprocess"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(clear),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pp_pass.set_pipeline(
                    self.postprocess_pipeline
                        .as_ref()
                        .expect("postprocess pipeline siempre existe"),
                );
                pp_pass.set_bind_group(
                    0,
                    self.postprocess_bind_group
                        .as_ref()
                        .expect("postprocess bind group siempre existe"),
                    &[],
                );
                pp_pass.draw(0..3, 0..1);
                drop(pp_pass);
            }

            // Overlay 2D del HUD (fase 7a): pass POSTERIOR sin depth
            // (LoadOp::Load conserva el frame 3D; no hay adjunto de depth)
            // con blending alfa. Buffers desechables por frame (el HUD es
            // barato: decenas de quads); wgpu difiere la destrucción de los
            // buffers hasta que el trabajo GPU termine (drop seguro).
            if let Some(mesh) = overlay {
                if !mesh.vertices.is_empty() && !mesh.indices.is_empty() {
                    let mut vertex_bytes =
                        Vec::with_capacity(mesh.vertices.len() * OVERLAY_VERTEX_STRIDE as usize);
                    for vertex in &mesh.vertices {
                        for value in vertex.pos.iter().chain(vertex.color.iter()) {
                            vertex_bytes.extend_from_slice(&value.to_le_bytes());
                        }
                    }
                    let vertex_buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("overlay-vertices"),
                        size: vertex_bytes.len() as u64,
                        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    });
                    self.queue.write_buffer(&vertex_buffer, 0, &vertex_bytes);

                    let mut index_bytes = Vec::with_capacity(mesh.indices.len() * 4);
                    for &index in &mesh.indices {
                        index_bytes.extend_from_slice(&index.to_le_bytes());
                    }
                    let index_buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("overlay-indices"),
                        size: index_bytes.len() as u64,
                        usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    });
                    self.queue.write_buffer(&index_buffer, 0, &index_bytes);

                    let mut overlay_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("overlay"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Load,
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    overlay_pass.set_pipeline(&self.overlay_pipeline);
                    overlay_pass.set_vertex_buffer(0, Some(vertex_buffer.slice(..)));
                    overlay_pass
                        .set_index_buffer(index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                    overlay_pass.draw_indexed(0..mesh.indices.len() as u32, 0, 0..1);
                }
            }
        }

        self.queue.submit(std::iter::once(encoder.finish()));
        // wgpu 31: present vive en la Queue (no en la Surface).
        self.queue.present(surface_texture);
        Ok(())
    }
}

/// Crea la textura de profundidad (adjunto del pass) y su vista.
///
/// `Depth24Plus` con `RENDER_ATTACHMENT`; se recreate en [`Renderer::resize`]
/// (cambiar el tamaño de un texture ya creado no es posible en wgpu).
fn create_depth(
    device: &wgpu::Device,
    width: u32,
    height: u32,
) -> (wgpu::Texture, wgpu::TextureView) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("depth"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Depth24Plus,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor {
        label: None,
        format: None,
        dimension: None,
        usage: None,
        aspect: wgpu::TextureAspect::All,
        base_mip_level: 0,
        mip_level_count: None,
        base_array_layer: 0,
        array_layer_count: None,
        swizzle: wgpu::TextureComponentSwizzle::default(),
    });
    (texture, view)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::Camera;

    #[test]
    fn internal_postprocess_wgsl_passes_naga_validation() {
        // El `Validation Error` por frame del Gate 2 venía de WGSL interno
        // inválido (mezclar `i32 & u32` en el vertex shader; structs vacíos
        // en el fragment). Validar con el validador COMPLETO de naga en el
        // build de host evita que este tipo de bug llegue al emulador.
        lshader::validate_full(POSTPROCESS_VERTEX_WGSL, &lshader::ShaderLimits::default())
            .expect("vertex WGSL de post-proceso válido para naga");
        lshader::validate_full(
            POSTPROCESS_PASSTHROUGH_WGSL,
            &lshader::ShaderLimits::default(),
        )
        .expect("passthrough WGSL de post-proceso válido para naga");
    }

    /// Lee un `f32` LE en `offset` de `bytes` (helper de tests).
    fn f32_at(bytes: &[u8], offset: usize) -> f32 {
        f32::from_le_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ])
    }

    #[test]
    fn uniform_bytes_length_and_layout() {
        let settings = RenderSettings::new();
        let camera = Camera::new(lcore::V3F::ZERO, 0.0, 0.0);
        let bytes = uniform_bytes(&camera.view_projection(1.0), &settings);
        assert_eq!(bytes.len(), UNIFORM_BYTES);
        assert_eq!(bytes.len(), 128);

        // sun_ratio en params.x (offset 64); yzw reservados a 0.
        assert_eq!(f32_at(&bytes, UNIFORM_SUN_RATIO_OFFSET), 1.0);
        assert_eq!(f32_at(&bytes, 68), 0.0);
        assert_eq!(f32_at(&bytes, 72), 0.0);
        assert_eq!(f32_at(&bytes, 76), 0.0);

        // base_color @80, fog_color @96, fog_range @112/116.
        for (i, &component) in settings.base_color().iter().enumerate() {
            assert_eq!(f32_at(&bytes, UNIFORM_BASE_COLOR_OFFSET + i * 4), component);
        }
        for (i, &component) in settings.fog_color().iter().enumerate() {
            assert_eq!(f32_at(&bytes, UNIFORM_FOG_COLOR_OFFSET + i * 4), component);
        }
        assert_eq!(
            f32_at(&bytes, UNIFORM_FOG_RANGE_OFFSET),
            settings.fog_start()
        );
        assert_eq!(
            f32_at(&bytes, UNIFORM_FOG_RANGE_OFFSET + 4),
            settings.fog_end()
        );

        // Padding final a cero.
        for offset in (120..128).step_by(4) {
            assert_eq!(f32_at(&bytes, offset), 0.0, "padding @ {offset}");
        }
    }

    #[test]
    fn uniform_bytes_writes_view_proj_column_major() {
        // Matriz conocida (columnas distinguishables) → volcado tal cual.
        let view_proj: Mat4 = [
            [1.0, 2.0, 3.0, 4.0],     // columna 0
            [5.0, 6.0, 7.0, 8.0],     // columna 1
            [9.0, 10.0, 11.0, 12.0],  // columna 2
            [13.0, 14.0, 15.0, 16.0], // columna 3
        ];
        let bytes = uniform_bytes(&view_proj, &RenderSettings::new());
        for (col, column) in view_proj.iter().enumerate() {
            for (row, &value) in column.iter().enumerate() {
                assert_eq!(
                    f32_at(&bytes, (col * 4 + row) * 4),
                    value,
                    "columna {col} fila {row}"
                );
            }
        }
    }

    #[test]
    fn render_settings_defaults_and_builders() {
        let settings = RenderSettings::new();
        assert_eq!(settings.sun_ratio(), 1.0);
        // Fase 7a: base_color BLANCO por defecto (el color lo aporta el
        // vértice — color plano por contenido; el gris 0.6 viejo era el color
        // único del terreno, pedido del Gate 3 del propietario).
        assert_eq!(settings.base_color(), [1.0, 1.0, 1.0, 1.0]);
        assert_eq!(settings.fog_color(), [0.47, 0.65, 0.85, 1.0]);
        assert_eq!(settings.fog_start(), 96.0);
        assert_eq!(settings.fog_end(), 320.0);

        // Builders encadenables + clamps.
        let settings = RenderSettings::new()
            .with_sun_ratio(0.25)
            .with_base_color([1.0, 0.5, 0.0, 1.0])
            .with_fog_color([0.1, 0.2, 0.3, 1.0])
            .with_fog(10.0, 20.0);
        assert_eq!(settings.sun_ratio(), 0.25);
        assert_eq!(settings.base_color(), [1.0, 0.5, 0.0, 1.0]);
        assert_eq!(settings.fog_color(), [0.1, 0.2, 0.3, 1.0]);
        assert_eq!((settings.fog_start(), settings.fog_end()), (10.0, 20.0));

        // sun_ratio fuera de rango → clamp; no finito → default.
        assert_eq!(RenderSettings::new().with_sun_ratio(-3.0).sun_ratio(), 0.0);
        assert_eq!(RenderSettings::new().with_sun_ratio(7.0).sun_ratio(), 1.0);
        assert_eq!(
            RenderSettings::new().with_sun_ratio(f32::NAN).sun_ratio(),
            1.0
        );

        // Niebla degenerada → span mínimo coherente.
        let settings = RenderSettings::new().with_fog(-5.0, -100.0);
        assert_eq!(settings.fog_start(), 0.0, "start negativo → 0");
        assert!(
            settings.fog_end() >= settings.fog_start(),
            "end coherente con start"
        );
        let settings = RenderSettings::new().with_fog(f32::NAN, f32::NAN);
        assert!(settings.fog_start().is_finite() && settings.fog_end().is_finite());
        assert!(settings.fog_end() > settings.fog_start());

        // Colores con componentes no finitos → sanitizados (sin NaN a la GPU).
        let settings = RenderSettings::new().with_base_color([f32::NAN, 0.5, f32::INFINITY, 1.0]);
        assert_eq!(settings.base_color(), [0.0, 0.5, 0.0, 1.0]);
    }

    #[test]
    fn uniform_bytes_reflect_settings_changes() {
        let camera = Camera::new(lcore::V3F::ZERO, 0.0, 0.0);
        let vp = camera.view_projection(1.0);
        let settings = RenderSettings::new().with_sun_ratio(0.5).with_fog(1.0, 2.0);
        let bytes = uniform_bytes(&vp, &settings);
        assert_eq!(f32_at(&bytes, UNIFORM_SUN_RATIO_OFFSET), 0.5);
        assert_eq!(f32_at(&bytes, UNIFORM_FOG_RANGE_OFFSET), 1.0);
        assert_eq!(f32_at(&bytes, UNIFORM_FOG_RANGE_OFFSET + 4), 2.0);
    }

    #[test]
    fn wgsl_shaders_parse_and_validate() {
        // Validación headless con naga (reexportado por wgpu): el WGSL inline
        // debe parsear Y validar sin GPU. Esto es lo que la CI ejecuta de los
        // shaders; la ejecución real es la fase frontend en dispositivo.
        let module = wgpu::naga::front::wgsl::parse_str(SHADER_WGSL)
            .expect("el WGSL de lrender debe parsear");
        let mut validator = wgpu::naga::valid::Validator::new(
            wgpu::naga::valid::ValidationFlags::default(),
            wgpu::naga::valid::Capabilities::default(),
        );
        validator
            .validate(&module)
            .expect("el WGSL de lrender debe validar");
    }

    // --- device_limits_for: el clamp que arregla la pantalla negra ---
    //
    // Tests PUROS (sin GPU): `wgpu::Limits` es un struct de campos pub con
    // `Default`, y `check_limits_with_fail_fn` es la MISMA validación que
    // ejecuta wgpu-core en request_device (wgpu-core-31.0.1
    // src/limits.rs:61-73 la llama sobre caps.limits del adapter).

    /// Adapter "MTK mt6765": reporta 15 donde la tabla default de wgpu
    /// pide 16 (el valor exacto del log del propietario, 2026-12-18).
    fn mtk_like_adapter_limits() -> wgpu::Limits {
        wgpu::Limits {
            max_inter_stage_shader_variables: 15,
            ..wgpu::Limits::default()
        }
    }

    #[test]
    fn default_limits_reproduce_the_black_screen_failure() {
        // Reproduce el bug: la tabla default de wgpu pide 16 y un adapter
        // que reporta 15 la excede → wgpu-core devuelve LimitsExceeded
        // (el fallo de request_device en TODOS los intentos del log).
        let adapter = mtk_like_adapter_limits();
        let mut failed: Option<(&'static str, u64, u64)> = None;
        wgpu::Limits::default().check_limits_with_fail_fn(&adapter, true, |name, req, allowed| {
            failed = Some((name, req, allowed));
        });
        let (name, requested, allowed) = failed.expect("la tabla default debe exceder al adapter");
        assert_eq!(name, "max_inter_stage_shader_variables");
        assert_eq!((requested, allowed), (16, 15));
    }

    #[test]
    fn device_limits_clamp_to_a_minimal_adapter() {
        // El fix: con el adapter de 15, el clamp pide 15 (no 16) y la
        // validación EXACTA de wgpu-core (check_limits_with_fail_fn) pasa
        // sin ningún campo fallido.
        let adapter = mtk_like_adapter_limits();
        let limits = device_limits_for(&adapter);
        assert_eq!(limits.max_inter_stage_shader_variables, 15);
        limits.check_limits_with_fail_fn(&adapter, false, |name, requested, allowed| {
            panic!("el clamp debe pasar la validación: {name} pedido {requested} > {allowed}");
        });
    }

    #[test]
    fn device_limits_do_not_degrade_better_adapters() {
        // Clamp = min(pedido, adapter): un adapter MEJOR que la tabla
        // conserva el pedido de la tabla (no se "queman" limits mayores
        // pisándolas por las del adapter, y no se pide de más).
        let adapter = wgpu::Limits {
            max_inter_stage_shader_variables: 32,
            max_texture_dimension_2d: 16384,
            ..wgpu::Limits::default()
        };
        let limits = device_limits_for(&adapter);
        assert_eq!(
            limits.max_inter_stage_shader_variables,
            wgpu::Limits::default().max_inter_stage_shader_variables,
            "el pedido (16) se conserva en adapters mejores"
        );
        assert_eq!(
            limits.max_texture_dimension_2d,
            wgpu::Limits::default().max_texture_dimension_2d
        );
        // Y pasa la validación contra ese adapter también.
        limits.check_limits_with_fail_fn(&adapter, false, |name, requested, allowed| {
            panic!("{name}: pedido {requested} > {allowed}");
        });
    }

    #[test]
    fn device_limits_respect_alignment_minimums() {
        // Las alignment son MÍNIMOS (Ordering::Greater en with_limits!): el
        // clamp toma max(pedido, adapter). Un adapter cuya alignment mínima
        // supere la default (512 > 256) debe pedir la del adapter (pedir
        // menos que la mínima también falla la validación).
        let adapter = wgpu::Limits {
            min_uniform_buffer_offset_alignment: 512,
            ..wgpu::Limits::default()
        };
        let limits = device_limits_for(&adapter);
        assert_eq!(limits.min_uniform_buffer_offset_alignment, 512);
        limits.check_limits_with_fail_fn(&adapter, false, |name, requested, allowed| {
            panic!("{name}: pedido {requested} < mínima {allowed}");
        });

        // Una alignment mínima del adapter MENOR que la default se conserva
        // la default (pedir MÁS alignment de la mínima nunca falla).
        let low = wgpu::Limits {
            min_uniform_buffer_offset_alignment: 4,
            min_storage_buffer_offset_alignment: 4,
            ..wgpu::Limits::default()
        };
        let limits = device_limits_for(&low);
        assert_eq!(
            limits.min_uniform_buffer_offset_alignment,
            wgpu::Limits::default().min_uniform_buffer_offset_alignment
        );
        limits.check_limits_with_fail_fn(&low, false, |name, requested, allowed| {
            panic!("{name}: pedido {requested} < mínima {allowed}");
        });
    }

    #[test]
    fn device_limits_pass_validation_for_a_pathological_adapter() {
        // Adapter límite (extremos realistas del bug): limits-máximo a 0
        // y alignment en su mínimo plausible. El clamp debe pedir
        // exactamente lo que el adapter permite —ni más— en CADA campo
        // (la validación completa, no solo la limit que fallaba).
        let minimal = wgpu::Limits {
            max_inter_stage_shader_variables: 0,
            max_uniform_buffer_binding_size: 0,
            min_uniform_buffer_offset_alignment: 1,
            min_storage_buffer_offset_alignment: 1,
            ..wgpu::Limits::default()
        };
        let limits = device_limits_for(&minimal);
        assert_eq!(limits.max_inter_stage_shader_variables, 0);
        assert_eq!(limits.max_uniform_buffer_binding_size, 0);
        assert_eq!(limits.min_uniform_buffer_offset_alignment, 256);
        limits.check_limits_with_fail_fn(&minimal, false, |name, requested, allowed| {
            panic!("{name}: pedido {requested} fuera de {allowed}");
        });
    }
}
