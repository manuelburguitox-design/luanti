//! Cámara: matemática pura de view/projection y frustum.
//!
//! Lógica **pura** escrita a mano (sin crates de matemáticas: el workspace no
//! tiene glam/nalgebra) y testeable headless — la CI la ejecuta sin GPU.
//!
//! # Convenciones de ejes y ángulos
//!
//! Mismo sistema de ejes que Luanti (documentado en `crates/lmesh/src/face.rs`
//! y upstream `src/irr_v3d.h`): **+X este, +Y arriba (vertical), +Z
//! norte-sur**; sistema diestro (right-handed).
//!
//! * `yaw_deg`: grados alrededor del eje +Y. `yaw = 0` mira hacia **-Z**;
//!   el yaw crece en el sentido antihorario visto desde +Y (rotación derecha
//!   respecto a +Y): `yaw = 90` mira hacia -X. Acepta cualquier valor finito
//!   (equivalente módulo 360).
//! * `pitch_deg`: grados alrededor del eje derecho de la cámara. Positivo =
//!   mirar arriba; clamp a `[-90, 90]` (mirar exactamente arriba/abajo es
//!   válido y testeado; más allá el basis se invertiría y se limita).
//! * `fov_y_deg`: campo de visión **vertical** en grados, clamp a
//!   `[1, 179]`. Default 72° (elección propia documentada; el frontend lo
//!   ajusta con [`Camera::with_fov_y_deg`]).
//! * `near`/`far`: planos de recorte en unidades de mundo; `near >= 1e-3` y
//!   `far >= near + 1e-3` (se sanitizan: nunca hay división por cero).
//!
//! # Convención de clip space (WebGPU, NO la de OpenGL)
//!
//! La proyección es perspectiva derecha mirando hacia -Z, y el NDC cumple
//! `x, y ∈ [-1, 1]`, **`z ∈ [0, 1]`** (`z = 0` en el plano near, `z = 1` en
//! el far): es la convención de WebGPU/wgpu
//! (<https://www.w3.org/TR/webgpu/#clip-coordinates>, `z ∈ [0, w]`), no la
//! `[-1, 1]` de OpenGL. El contrato de la ola 3 decía "-1..1"; manda la
//! fuente de verdad (AGENTS.md §4). Derivación de la matriz (con
//! `A = far/(near - far)` y `B = far·near/(near - far)`):
//! `z_clip = A·z + B`, `w_clip = -z` → en `z = -near`: `(−A·near + B)/near =
//! 0`; en `z = -far`: `(−A·far + B)/far = 1`.
//!
//! # Matrices
//!
//! [`Mat4`] es `[[f32; 4]; 4]` **column-major** (`m[col][row]`), el layout
//! que WGSL espera para `mat4x4<f32>`: los bytes de [`crate::gpu::uniform_bytes`]
//! se escriben tal cual en el uniform buffer. La transformación de un punto
//! columna es `out[row] = Σ_col m[col][row] · v[col]`, y el producto
//! `(a·b)[col][row] = Σ_k a[k][row] · b[col][k]`.
//!
//! # Hooks de mods (visión en NOTES.md)
//!
//! La cámara es superficie pública con builders/accessors desde el día 1:
//! el frontend y los futuros mods cinemáticos (capa visual de la "Visión del
//! ecosistema de mods" en `NOTES.md`) la controlan sin tocar internals.

use lcore::V3F;

use crate::culling::{Frustum, Plane};

/// Matriz 4×4 en orden **column-major**: `m[col][row]`.
///
/// Es el layout de `mat4x4<f32>` de WGSL (columnas contiguas), de modo que
/// [`crate::gpu::uniform_bytes`] puede volcarla directamente al uniform
/// buffer. Convención de transformación: punto columna `v = (x, y, z, 1)`,
/// `out[row] = Σ_col m[col][row] · v[col]`.
pub type Mat4 = [[f32; 4]; 4];

/// FOV vertical por defecto en grados (72°; elección propia documentada —
/// valor típico en engines voxel/FPS; el frontend lo ajusta).
pub const DEFAULT_FOV_Y_DEG: f32 = 72.0;
/// Plano near por defecto (unidades de mundo).
pub const DEFAULT_NEAR: f32 = 0.1;
/// Plano far por defecto (unidades de mundo).
pub const DEFAULT_FAR: f32 = 4096.0;
/// FOV vertical mínimo admisible (grados).
pub const MIN_FOV_Y_DEG: f32 = 1.0;
/// FOV vertical máximo admisible (grados; `tan(90°)` es infinito).
pub const MAX_FOV_Y_DEG: f32 = 179.0;
/// Plano near mínimo admisible (evita la división por cero de `near = 0`).
pub const NEAR_MIN: f32 = 1e-3;
/// Separación mínima entre near y far.
pub const FAR_MIN_SPAN: f32 = 1e-3;
/// Límite de pitch (grados): mirar exactamente arriba/abajo es válido.
pub const PITCH_LIMIT_DEG: f32 = 90.0;

/// Sanitiza un valor finito a `[min, max]`; los no finitos caen en `fallback`.
fn sanitize_range(value: f32, min: f32, max: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        fallback
    }
}

/// Sanitiza el yaw: cualquier valor finito vale (equivalente módulo 360);
/// los no finitos caen en 0.
fn sanitize_yaw(value: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        0.0
    }
}

/// Sanitiza el plano near: finito y `>= NEAR_MIN`, si no `NEAR_MIN`.
fn sanitize_near(value: f32) -> f32 {
    if value.is_finite() && value >= NEAR_MIN {
        value
    } else {
        NEAR_MIN
    }
}

/// Sanitiza el plano far: finito y `>= near + FAR_MIN_SPAN`, si no el mínimo.
fn sanitize_far(value: f32, near: f32) -> f32 {
    let minimum = near + FAR_MIN_SPAN;
    if value.is_finite() && value >= minimum {
        value
    } else {
        minimum
    }
}

/// Sanitiza el aspect ratio: finito y positivo, si no 1.0 (cuadrado).
fn sanitize_aspect(aspect: f32) -> f32 {
    if aspect.is_finite() && aspect > 0.0 {
        aspect
    } else {
        1.0
    }
}

/// Cámara perspective: posición, orientación (yaw/pitch en grados), fov
/// vertical y planos de recorte.
///
/// Superficie pública con builders encadenables y accessors (visión de mods
/// cinemáticos, ver la documentación del módulo): el frontend la mueve cada
/// frame y [`crate::Renderer::render`] la consume para view-projection,
/// uniforms y frustum culling.
///
/// Las entradas se **sanitizan** en `new`, en los builders y en los setters
/// (valores no finitos caen en los defaults; near/far/fov/pitch se limitan a
/// sus rangos documentados): la matemática resultante es total, sin NaN/Inf.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    position: V3F,
    yaw_deg: f32,
    pitch_deg: f32,
    fov_y_deg: f32,
    near: f32,
    far: f32,
}

impl Camera {
    /// Cámara nueva en `position` con la orientación dada (grados).
    ///
    /// Defaults: fov vertical [`DEFAULT_FOV_Y_DEG`], near [`DEFAULT_NEAR`],
    /// far [`DEFAULT_FAR`]. `yaw_deg`/`pitch_deg` se sanitizan (no finitos →
    /// 0; pitch clamp a ±[`PITCH_LIMIT_DEG`]).
    #[must_use]
    pub fn new(position: V3F, yaw_deg: f32, pitch_deg: f32) -> Self {
        Self {
            position,
            yaw_deg: sanitize_yaw(yaw_deg),
            pitch_deg: sanitize_range(pitch_deg, -PITCH_LIMIT_DEG, PITCH_LIMIT_DEG, 0.0),
            fov_y_deg: DEFAULT_FOV_Y_DEG,
            near: DEFAULT_NEAR,
            far: DEFAULT_FAR,
        }
    }

    /// Builder: fija el fov vertical (grados, clamp a
    /// `[MIN_FOV_Y_DEG, MAX_FOV_Y_DEG]`).
    #[must_use]
    pub fn with_fov_y_deg(mut self, fov_y_deg: f32) -> Self {
        self.fov_y_deg = sanitize_range(fov_y_deg, MIN_FOV_Y_DEG, MAX_FOV_Y_DEG, DEFAULT_FOV_Y_DEG);
        self
    }

    /// Builder: fija el plano near (sanitizado a `>= NEAR_MIN`; el far se
    /// re-sanitiza para mantener `far >= near + FAR_MIN_SPAN`).
    #[must_use]
    pub fn with_near(mut self, near: f32) -> Self {
        self.near = sanitize_near(near);
        self.far = sanitize_far(self.far, self.near);
        self
    }

    /// Builder: fija el plano far (sanitizado a `>= near + FAR_MIN_SPAN`).
    #[must_use]
    pub fn with_far(mut self, far: f32) -> Self {
        self.far = sanitize_far(far, self.near);
        self
    }

    /// Posición de la cámara en el mundo (unidades de bloque de `lmesh`).
    #[must_use]
    pub fn position(&self) -> V3F {
        self.position
    }

    /// Fija la posición.
    pub fn set_position(&mut self, position: V3F) {
        self.position = position;
    }

    /// Yaw en grados (0 mira a -Z; positivo antihorario visto desde +Y).
    #[must_use]
    pub fn yaw_deg(&self) -> f32 {
        self.yaw_deg
    }

    /// Pitch en grados (positivo = arriba; clamp a ±[`PITCH_LIMIT_DEG`]).
    #[must_use]
    pub fn pitch_deg(&self) -> f32 {
        self.pitch_deg
    }

    /// Fija la orientación (grados, sanitizada igual que en `new`).
    pub fn set_yaw_pitch(&mut self, yaw_deg: f32, pitch_deg: f32) {
        self.yaw_deg = sanitize_yaw(yaw_deg);
        self.pitch_deg = sanitize_range(pitch_deg, -PITCH_LIMIT_DEG, PITCH_LIMIT_DEG, 0.0);
    }

    /// FOV vertical en grados.
    #[must_use]
    pub fn fov_y_deg(&self) -> f32 {
        self.fov_y_deg
    }

    /// Fija el fov vertical (grados, sanitizado).
    pub fn set_fov_y_deg(&mut self, fov_y_deg: f32) {
        self.fov_y_deg = sanitize_range(fov_y_deg, MIN_FOV_Y_DEG, MAX_FOV_Y_DEG, DEFAULT_FOV_Y_DEG);
    }

    /// Plano near (unidades de mundo).
    #[must_use]
    pub fn near(&self) -> f32 {
        self.near
    }

    /// Fija el plano near (sanitizado; el far se re-sanitiza).
    pub fn set_near(&mut self, near: f32) {
        self.near = sanitize_near(near);
        self.far = sanitize_far(self.far, self.near);
    }

    /// Plano far (unidades de mundo).
    #[must_use]
    pub fn far(&self) -> f32 {
        self.far
    }

    /// Fija el plano far (sanitizado).
    pub fn set_far(&mut self, far: f32) {
        self.far = sanitize_far(far, self.near);
    }

    /// Vector unitario hacia donde mira la cámara (mundo).
    ///
    /// `yaw = pitch = 0` → `(0, 0, -1)`; `yaw = 90` → `(-1, 0, 0)`;
    /// `pitch = 90` → `(0, 1, 0)`. Derivación en la documentación del módulo.
    #[must_use]
    pub fn forward(&self) -> [f32; 3] {
        let yaw = self.yaw_deg.to_radians();
        let pitch = self.pitch_deg.to_radians();
        let (sin_yaw, cos_yaw) = (yaw.sin(), yaw.cos());
        let (sin_pitch, cos_pitch) = (pitch.sin(), pitch.cos());
        [-sin_yaw * cos_pitch, sin_pitch, -cos_yaw * cos_pitch]
    }

    /// Vector unitario hacia la derecha de la cámara (mundo).
    #[must_use]
    pub fn right(&self) -> [f32; 3] {
        let yaw = self.yaw_deg.to_radians();
        [yaw.cos(), 0.0, -yaw.sin()]
    }

    /// Vector unitario hacia arriba de la cámara (mundo).
    #[must_use]
    pub fn up(&self) -> [f32; 3] {
        let yaw = self.yaw_deg.to_radians();
        let pitch = self.pitch_deg.to_radians();
        [
            yaw.sin() * pitch.sin(),
            pitch.cos(),
            yaw.cos() * pitch.sin(),
        ]
    }

    /// Matriz view (mundo → espacio de vista): la cámara queda en el origen
    /// mirando hacia -Z.
    ///
    /// Filas de la rotación = `right`, `up`, `-forward` (base de la cámara),
    /// traslación = `-Rᵀ · position`.
    #[must_use]
    pub fn view_matrix(&self) -> Mat4 {
        let right = self.right();
        let up = self.up();
        let forward = self.forward();
        let back = [-forward[0], -forward[1], -forward[2]];
        let pos = self.position;
        let dot = |axis: [f32; 3]| axis[0] * pos.x + axis[1] * pos.y + axis[2] * pos.z;
        [
            [right[0], up[0], back[0], 0.0],
            [right[1], up[1], back[1], 0.0],
            [right[2], up[2], back[2], 0.0],
            [-dot(right), -dot(up), -dot(back), 1.0],
        ]
    }

    /// Matriz de proyección perspectiva (espacio de vista → clip space
    /// WebGPU: `x, y ∈ [-1, 1]`, `z ∈ [0, 1]`; ver el módulo).
    ///
    /// `aspect` es el ratio ancho/alto del swapchain (se sanitiza: no finito
    /// o `<= 0` → 1.0).
    #[must_use]
    pub fn projection_matrix(&self, aspect: f32) -> Mat4 {
        let aspect = sanitize_aspect(aspect);
        let focal = 1.0 / (0.5 * self.fov_y_deg).to_radians().tan();
        let near = self.near;
        let far = self.far;
        let mut matrix = [[0.0; 4]; 4];
        matrix[0][0] = focal / aspect;
        matrix[1][1] = focal;
        // z_clip = A·z + B·w_in con A = far/(near-far), B = far·near/(near-far);
        // w_clip = -z (de m[2][3] = -1). Derivación en el módulo.
        matrix[2][2] = far / (near - far);
        matrix[2][3] = -1.0;
        matrix[3][2] = (far * near) / (near - far);
        matrix
    }

    /// Matriz view-projection completa (`clip = view_projection · punto`).
    #[must_use]
    pub fn view_projection(&self, aspect: f32) -> Mat4 {
        let projection = self.projection_matrix(aspect);
        let view = self.view_matrix();
        mat_mul(&projection, &view)
    }

    /// Los 6 planos del frustum en el mundo (orden
    /// `[left, right, bottom, top, near, far]`, ver [`Frustum::planes`]).
    #[must_use]
    pub fn frustum_planes(&self, aspect: f32) -> [Plane; Frustum::PLANE_COUNT] {
        Frustum::from_view_projection(&self.view_projection(aspect)).planes
    }

    /// El frustum completo (view-projection → Gribb-Hartmann).
    #[must_use]
    pub fn frustum(&self, aspect: f32) -> Frustum {
        Frustum::from_view_projection(&self.view_projection(aspect))
    }
}

/// Producto de matrices column-major: `(a·b)[col][row] = Σ_k a[k][row] ·
/// b[col][k]`.
fn mat_mul(a: &Mat4, b: &Mat4) -> Mat4 {
    let mut out = [[0.0; 4]; 4];
    for col in 0..4 {
        for row in 0..4 {
            let mut sum = 0.0;
            for k in 0..4 {
                sum += a[k][row] * b[col][k];
            }
            out[col][row] = sum;
        }
    }
    out
}

/// Transforma un punto 3D por una matriz (con `w = 1`): devuelve el clip
/// `[x, y, z, w]` **sin** la división perspectiva (para NDC divide por `w`
/// en el consumidor; ver el helper `ndc` de los tests).
///
/// Uso típico: tests de proyección y herramientas de picking de los mods
/// (capa visual de NOTES.md).
#[must_use]
pub fn transform_point(matrix: &Mat4, point: [f32; 3]) -> [f32; 4] {
    let v = [point[0], point[1], point[2], 1.0];
    let mut out = [0.0; 4];
    for col in 0..4 {
        for row in 0..4 {
            out[row] += matrix[col][row] * v[col];
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Proyecta un punto de mundo a NDC (dividiendo por `w`) usando la
    /// view-projection de la cámara.
    fn ndc(camera: &Camera, aspect: f32, point: [f32; 3]) -> [f32; 3] {
        let clip = transform_point(&camera.view_projection(aspect), point);
        [clip[0] / clip[3], clip[1] / clip[3], clip[2] / clip[3]]
    }

    fn assert_finite(matrix: &Mat4) {
        for column in matrix {
            for &value in column {
                assert!(value.is_finite(), "elemento no finito: {value}");
            }
        }
    }

    #[test]
    fn defaults_and_sanitization() {
        let camera = Camera::new(V3F::ZERO, 0.0, 0.0);
        assert_eq!(camera.fov_y_deg(), DEFAULT_FOV_Y_DEG);
        assert_eq!(camera.near(), DEFAULT_NEAR);
        assert_eq!(camera.far(), DEFAULT_FAR);

        // Entradas degeneradas: sanitizadas, sin pánico ni NaN.
        let camera = Camera::new(V3F::ZERO, f32::NAN, 1000.0)
            .with_fov_y_deg(0.0)
            .with_near(0.0)
            .with_far(-50.0);
        assert_eq!(camera.yaw_deg(), 0.0, "yaw NaN → 0");
        assert_eq!(camera.pitch_deg(), PITCH_LIMIT_DEG, "pitch 1000 → 90");
        assert_eq!(camera.fov_y_deg(), MIN_FOV_Y_DEG, "fov 0 → mínimo");
        assert_eq!(camera.near(), NEAR_MIN, "near 0 → NEAR_MIN");
        assert!(
            camera.far() >= camera.near() + FAR_MIN_SPAN,
            "far coherente con near"
        );
        assert_finite(&camera.view_projection(1.0));
    }

    #[test]
    fn fov_and_aspect_clamped() {
        let camera = Camera::new(V3F::ZERO, 0.0, 0.0).with_fov_y_deg(300.0);
        assert_eq!(camera.fov_y_deg(), MAX_FOV_Y_DEG);
        // Aspect degenerado (0, negativo, NaN) → 1.0 interno, matriz finita.
        for aspect in [0.0, -2.0, f32::NAN, f32::INFINITY] {
            assert_finite(&camera.projection_matrix(aspect));
        }
        // Aspect válido se respeta: el elemento [0][0] escala 1/aspect.
        let wide = camera.with_fov_y_deg(90.0).projection_matrix(2.0);
        let square = camera.with_fov_y_deg(90.0).projection_matrix(1.0);
        assert!((wide[0][0] - square[0][0] * 0.5).abs() < 1e-6);
    }

    #[test]
    fn forward_right_up_conventions() {
        let camera = Camera::new(V3F::ZERO, 0.0, 0.0);
        // yaw = pitch = 0: mira a -Z, derecha +X, arriba +Y.
        assert!((camera.forward()[2] + 1.0).abs() < 1e-6);
        assert_eq!(camera.forward()[0].abs(), 0.0);
        assert!((camera.right()[0] - 1.0).abs() < 1e-6);
        assert!((camera.up()[1] - 1.0).abs() < 1e-6);

        // yaw = 90: mira a -X (antihorario visto desde +Y).
        let camera = Camera::new(V3F::ZERO, 90.0, 0.0);
        assert!(camera.forward()[0].abs() > 0.99, "forward.x ≈ -1");
        assert!(camera.forward()[0] < 0.0);
        assert!(camera.forward()[2].abs() < 1e-6);

        // pitch = +90: mira exactamente arriba; pitch = -90: abajo.
        let up = Camera::new(V3F::ZERO, 0.0, 90.0);
        assert!(up.forward()[1] > 0.99, "forward.y ≈ +1");
        let down = Camera::new(V3F::ZERO, 0.0, -90.0);
        assert!(down.forward()[1] < -0.99, "forward.y ≈ -1");

        // Los tres vectores son unitarios y ortogonales en combinaciones.
        for &(yaw, pitch) in &[
            (0.0, 0.0),
            (45.0, 30.0),
            (180.0, -60.0),
            (90.0, 90.0),
            (-90.0, -90.0),
        ] {
            let camera = Camera::new(V3F::ZERO, yaw, pitch);
            let unit = |v: [f32; 3]| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
            assert!(
                (unit(camera.forward()) - 1.0).abs() < 1e-5,
                "forward yaw={yaw}"
            );
            assert!((unit(camera.right()) - 1.0).abs() < 1e-5, "right yaw={yaw}");
            assert!((unit(camera.up()) - 1.0).abs() < 1e-5, "up yaw={yaw}");
            let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
            assert!(dot(camera.forward(), camera.right()).abs() < 1e-5);
            assert!(dot(camera.forward(), camera.up()).abs() < 1e-5);
            assert!(dot(camera.right(), camera.up()).abs() < 1e-5);
        }
    }

    #[test]
    fn view_matrix_at_origin_is_identity() {
        let camera = Camera::new(V3F::ZERO, 0.0, 0.0);
        let view = camera.view_matrix();
        let identity = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        // Con ángulos exactos 0 los senos/cosenos son exactos: igualdad total.
        assert_eq!(view, identity);
    }

    #[test]
    fn view_matrix_translates_camera_to_origin() {
        let camera = Camera::new(V3F::new(10.0, 20.0, 30.0), 0.0, 0.0);
        // La propia cámara se mapea al origen del espacio de vista. Ojo: w = 1
        // en coordenadas homogéneas (NO es un componente espacial) — el bucle
        // solo itera xyz; w se verifica aparte. (Bug de la primera versión:
        // iteraba los 4 componentes y exigía |w| < 1e-6.)
        let eye = transform_point(&camera.view_matrix(), [10.0, 20.0, 30.0]);
        for component in &eye[..3] {
            assert!(component.abs() < 1e-6, "ojo en el origen: {eye:?}");
        }
        assert!((eye[3] - 1.0).abs() < 1e-6, "w = 1");
    }

    #[test]
    fn view_matrix_rotates_with_yaw() {
        // yaw = 90: la derecha de la cámara es -Z del mundo. Un punto 5
        // unidades a la derecha de la cámara queda en x_view = +5.
        let position = V3F::new(10.0, 20.0, 30.0);
        let camera = Camera::new(position, 90.0, 0.0);
        let right = camera.right(); // ≈ (0, 0, -1)
        let point = [
            position.x + 5.0 * right[0],
            position.y + 5.0 * right[1],
            position.z + 5.0 * right[2],
        ];
        let view = transform_point(&camera.view_matrix(), point);
        assert!((view[0] - 5.0).abs() < 1e-4, "x_view ≈ 5: {view:?}");
        assert!(view[1].abs() < 1e-4, "y_view ≈ 0");
        assert!(view[2].abs() < 1e-4, "z_view ≈ 0 (plano de los ojos)");
    }

    #[test]
    fn projection_maps_near_and_far_plane_centers_to_ndc() {
        // WebGPU: z_ndc = 0 en near, z_ndc = 1 en far (NO el [-1,1] de OpenGL).
        let camera = Camera::new(V3F::ZERO, 0.0, 0.0)
            .with_fov_y_deg(90.0)
            .with_near(1.0)
            .with_far(101.0);
        let near_center = ndc(&camera, 1.0, [0.0, 0.0, -1.0]);
        assert!(near_center[0].abs() < 1e-6, "x ≈ 0: {near_center:?}");
        assert!(near_center[1].abs() < 1e-6, "y ≈ 0");
        assert!(near_center[2].abs() < 1e-6, "z ≈ 0 en near");

        let far_center = ndc(&camera, 1.0, [0.0, 0.0, -101.0]);
        assert!(far_center[0].abs() < 1e-6);
        assert!(far_center[1].abs() < 1e-6);
        assert!(
            (far_center[2] - 1.0).abs() < 1e-6,
            "z ≈ 1 en far: {far_center:?}"
        );
    }

    #[test]
    fn projection_maps_near_plane_edges_to_ndc_bounds() {
        // fov 90 (tan 45° = 1), aspect 1, near 2: el borde del plano near es
        // x = ±2 / y = ±2 → NDC ±1.
        let camera = Camera::new(V3F::ZERO, 0.0, 0.0)
            .with_fov_y_deg(90.0)
            .with_near(2.0);
        let right_edge = ndc(&camera, 1.0, [2.0, 0.0, -2.0]);
        assert!((right_edge[0] - 1.0).abs() < 1e-6, "x ≈ +1: {right_edge:?}");
        let left_edge = ndc(&camera, 1.0, [-2.0, 0.0, -2.0]);
        assert!((left_edge[0] + 1.0).abs() < 1e-6, "x ≈ -1");
        let top_edge = ndc(&camera, 1.0, [0.0, 2.0, -2.0]);
        assert!((top_edge[1] - 1.0).abs() < 1e-6, "y ≈ +1");
        let bottom_edge = ndc(&camera, 1.0, [0.0, -2.0, -2.0]);
        assert!((bottom_edge[1] + 1.0).abs() < 1e-6, "y ≈ -1");
        // Los 4 bordes conservan z = 0 (plano near).
        for edge in [right_edge, left_edge, top_edge, bottom_edge] {
            assert!(edge[2].abs() < 1e-6, "z ≈ 0 en near");
        }
    }

    #[test]
    fn projection_depth_is_nonlinear() {
        // near = 1, far = 101 → A = B = -1.01. En z = -2:
        // z_ndc = (A·(-2) + B) / 2 = (2.02 - 1.01) / 2 = 0.505 (exacto).
        let camera = Camera::new(V3F::ZERO, 0.0, 0.0)
            .with_fov_y_deg(90.0)
            .with_near(1.0)
            .with_far(101.0);
        let point = ndc(&camera, 1.0, [0.0, 0.0, -2.0]);
        assert!((point[2] - 0.505).abs() < 1e-6, "z ≈ 0.505: {point:?}");
        // Monotonía: más lejos → z_ndc mayor (dentro de [0, 1] con tolerancia
        // de 1 ulp en el borde del far).
        let mut previous = -1.0;
        for distance in [1.5, 2.0, 5.0, 20.0, 100.0, 101.0] {
            let point = ndc(&camera, 1.0, [0.0, 0.0, -distance]);
            assert!(point[2] > previous, "z monótono en {distance}");
            assert!(
                (-1e-6..=1.0 + 1e-6).contains(&point[2]),
                "z en [0, 1] en {distance}: {}",
                point[2]
            );
            previous = point[2];
        }
    }

    #[test]
    fn projection_aims_with_yaw_and_pitch() {
        // Un punto sobre el rayo central queda en el centro del NDC.
        let cases: [(f32, f32, [f32; 3]); 4] = [
            // yaw 45: forward = (-sin45, 0, -cos45) = -FRAC_1_SQRT_2 en x/y… z.
            (
                45.0,
                0.0,
                [
                    -std::f32::consts::FRAC_1_SQRT_2,
                    0.0,
                    -std::f32::consts::FRAC_1_SQRT_2,
                ],
            ),
            (0.0, 30.0, [0.0, 0.5, -0.8660254]), // pitch 30: (0, sin30, -cos30)
            (90.0, 0.0, [-1.0, 0.0, 0.0]),       // yaw 90 → -X
            (0.0, 90.0, [0.0, 1.0, 0.0]),        // pitch 90 → arriba
        ];
        for (yaw, pitch, direction) in cases {
            let camera = Camera::new(V3F::ZERO, yaw, pitch).with_fov_y_deg(90.0);
            let point = [
                direction[0] * 10.0,
                direction[1] * 10.0,
                direction[2] * 10.0,
            ];
            let projected = ndc(&camera, 1.0, point);
            assert!(
                projected[0].abs() < 1e-4 && projected[1].abs() < 1e-4,
                "yaw={yaw} pitch={pitch}: centro esperado, obtenido {projected:?}"
            );
            assert!(projected[2] > 0.0 && projected[2] < 1.0, "z en (0,1)");
        }
        // Pitch -90 (degenerado hacia abajo) también apunta al centro.
        let camera = Camera::new(V3F::ZERO, 0.0, -90.0).with_fov_y_deg(90.0);
        let projected = ndc(&camera, 1.0, [0.0, -10.0, 0.0]);
        assert!(projected[0].abs() < 1e-4 && projected[1].abs() < 1e-4);
    }

    #[test]
    fn view_projection_equals_two_step() {
        // VP·p == P·(V·p) con tolerancia (producto de matrices vs dos pasos).
        let camera = Camera::new(V3F::new(3.0, 4.0, 5.0), 30.0, -15.0).with_fov_y_deg(60.0);
        let projection = camera.projection_matrix(1.5);
        let view = camera.view_matrix();
        let vp = camera.view_projection(1.5);
        for point in [[0.0, 0.0, -10.0], [3.0, 4.0, -5.0], [-20.0, 8.0, -40.0]] {
            let direct = transform_point(&vp, point);
            let via_view = transform_point(&view, point);
            let combined = transform_point(&projection, [via_view[0], via_view[1], via_view[2]]);
            for axis in 0..4 {
                assert!(
                    (direct[axis] - combined[axis]).abs() < 1e-3,
                    "eje {axis} en {point:?}: {} vs {}",
                    direct[axis],
                    combined[axis]
                );
            }
        }
    }

    #[test]
    fn matrix_helpers_identity_and_mul() {
        let identity: Mat4 = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        let camera = Camera::new(V3F::new(1.0, 2.0, 3.0), 20.0, 10.0);
        let view = camera.view_matrix();
        // m · I == m (column-major: (m·I)[c][r] = Σ_k m[k][r]·I[c][k] = m[c][r]).
        assert_eq!(mat_mul(&view, &identity), view);
        assert_eq!(mat_mul(&identity, &view), view);
        // transform_point con la identidad conserva el punto (w = 1).
        let transformed = transform_point(&identity, [1.5, -2.5, 3.5]);
        assert_eq!(transformed, [1.5, -2.5, 3.5, 1.0]);
    }

    #[test]
    fn camera_moves_with_position_setter() {
        let mut camera = Camera::new(V3F::ZERO, 0.0, 0.0);
        camera.set_position(V3F::new(0.0, 0.0, 10.0));
        // Mirando -Z desde z = +10: un punto en z = 0 está 10 unidades delante.
        let projected = ndc(&camera, 1.0, [0.0, 0.0, 0.0]);
        assert!(projected[0].abs() < 1e-6 && projected[1].abs() < 1e-6);
        assert!(projected[2] > 0.0 && projected[2] < 1.0);
        // Un punto detrás (z = +20) queda fuera del rango [0,1] de profundidad.
        let behind = ndc(&camera, 1.0, [0.0, 0.0, 20.0]);
        assert!(
            behind[2] < 0.0 || behind[2] > 1.0,
            "detrás de la cámara: z fuera de [0, 1]: {behind:?}"
        );
    }
}
