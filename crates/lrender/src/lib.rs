//! # lrender — renderizador GPU del motor (wgpu 31, fase 6 ola 3)
//!
//! Dibuja los chunks que [`lmesh`] malla: cámara con matemática pura,
//! frustum culling, empaquetado de mallas a bytes de GPU y un renderer wgpu
//! completo (pipelines WGSL inline, uniform buffer, profundidad, present).
//!
//! ## Arquitectura: puro vs. runtime
//!
//! Los runners de GitHub **no tienen GPU**, así que el crate se divide en
//! lógica pura (testeable headless — la CI la ejecuta) y ruta GPU (runtime,
//! solo compilada aquí; se ejecuta de verdad en la fase frontend Android en
//! dispositivo real):
//!
//! * [`camera`]: [`Camera`] (posición, yaw/pitch en grados, fov vertical,
//!   near/far) y las matrices view/projection escritas a mano
//!   ([`Mat4`] column-major, sin crates de matemáticas). Convención de clip
//!   space de **WebGPU** (`x, y ∈ [-1, 1]`, `z ∈ [0, 1]`), citada en el
//!   módulo.
//! * [`culling`]: [`Plane`]/[`Aabb`]/[`Frustum`] (Gribb-Hartmann + test del
//!   p-vertex) y [`chunk_aabb`] (el chunk `V3S` abarca `[16·pos, 16·pos+16]³`).
//! * [`mesh_upload`]: [`lmesh::BlockMesh`] → bytes de GPU. El stride es **36**, no
//!   los 34 de `lmesh`: wgpu exige stride múltiplo de `VERTEX_ALIGNMENT` (4)
//!   y 34 no lo cumple → 2 bytes de padding (documentado y testeado).
//! * [`gpu`]: [`Renderer`] (bootstrap instance→adapter→device→surface→
//!   pipelines→buffers, [`Renderer::render`] con culling), [`ChunkMeshes`]
//!   (registro `V3S` → buffers), [`RenderSettings`] y el shader WGSL inline.
//!   Errores tipados en [`Error`].
//!
//! ## Decisiones de la API de wgpu 31 (verificadas en el código fuente)
//!
//! * **Uniform buffer, no push constants**: en wgpu 31 las push constants
//!   ya no existen; las reemplaza "immediate data" (`Features::IMMEDIATES`,
//!   opt-in, no universal). El renderer usa un uniform buffer de 128 bytes
//!   (group 0, binding 0) — ver [`gpu`] para las firmas verificadas con cita.
//! * `present` vive en [`wgpu::Queue`] (no en la Surface);
//!   `request_device` devuelve `(Device, Queue)`;
//!   `get_current_texture` devuelve el enum `CurrentSurfaceTexture`;
//!   `RenderPassColorAttachment` usa `ops: Operations<Color>`.
//!
//! ## Diferidos (documentados, no stubs)
//!
//! * **Atlas de texturas**: fuera de esta ola; los `uv` viajan en el varying
//!   `uv` listos para él.
//! * **Dirección del sol**: constante del shader (`SUN_DIRECTION`); mods
//!   futuros podrán promoverla a uniform.
//! * **Precisión f32** en coordenadas de mundo muy grandes (limitación
//!   conocida de este subset).
//!
//! ## Hooks de mods (visión en NOTES.md)
//!
//! [`Camera`], [`RenderSettings`] y [`Renderer`] son superficie pública con
//! builders/accessors desde el día 1: el frontend y los futuros mods
//! cinemáticos/visuales (capa 2 de la "Visión del ecosistema de mods" en
//! `NOTES.md`) los controlan sin tocar internals. Este crate NO implementa
//! mods: deja la superficie lista para ellos.
//!
//! ## Ejemplo (lógica pura, headless)
//!
//! ```
//! use lrender::{chunk_aabb, Camera, Frustum, RenderSettings, V3F, V3S};
//!
//! // Cámara en el origen mirando -Z (yaw 0), fov 90.
//! let camera = Camera::new(V3F::ZERO, 0.0, 0.0).with_fov_y_deg(90.0);
//! let frustum: Frustum = camera.frustum(1.0);
//!
//! // Un chunk delante (z ∈ [-16, 0]) es visible; uno detrás, no.
//! assert!(frustum.intersects_aabb(&chunk_aabb(V3S::new(0, 0, -1))));
//! assert!(!frustum.intersects_aabb(&chunk_aabb(V3S::new(0, 0, 1))));
//!
//! // Settings públicos con builders (superficie de mods/frontend).
//! let settings = RenderSettings::new().with_sun_ratio(0.5);
//! assert_eq!(settings.sun_ratio(), 0.5);
//! ```
//!
//! El flujo GPU completo (instance/surface del frontend → [`Renderer::bootstrap`]
//! → [`Renderer::render`]) está documentado en [`Renderer`].
//!
//! ## Consumo
//!
//! * [`lmesh`]: [`lmesh::BlockMesh`]/[`lmesh::mesh_block`] (la malla que se
//!   sube; el offset del chunk se hornea al empaquetar, ver [`mesh_upload`]).
//! * [`lcore`]/[`lmap`]: `V3S`/`V3F`/`MAP_BLOCK_SIZE` (reexportados [`V3S`]
//!   y [`V3F`] por comodidad) y los contenidos para mallar.
//! * `llight`: NO es dependencia — el renderer recibe `sun_ratio` (0..1)
//!   por [`RenderSettings`]; el llamador futuro pasa
//!   `DayNightCycle::sun_ratio()`.

#![warn(missing_docs)]
#![forbid(unsafe_code)]

pub mod camera;
pub mod culling;
pub mod gpu;
pub mod mesh_upload;

pub use camera::{transform_point, Camera, Mat4};
pub use culling::{chunk_aabb, Aabb, Frustum, Plane};
pub use gpu::{
    uniform_bytes, ChunkGpu, ChunkMeshes, Error, OverlayMesh, OverlayVertex, RenderSettings,
    Renderer, SHADER_WGSL, UNIFORM_BYTES,
};
pub use mesh_upload::{chunk_offset, pack_indices, pack_vertices, VERTEX_STRIDE};

/// Reexport de [`lcore::V3F`] (posición de cámara) por comodidad.
pub use lcore::V3F;
/// Reexport de [`lcore::V3S`] (posiciones de chunk) por comodidad: quien use
/// `lrender` no necesita depender de `lcore` para las coordenadas del API.
pub use lcore::V3S;
