//! Culling de frustum: planos, AABBs y el frustum de una cámara.
//!
//! Lógica **pura** (testeable headless: la CI de GitHub no tiene GPU). El
//! [`Frustum`] se construye a partir de la matriz view-projection con el
//! método clásico de Gribb-Hartmann (combinaciones de las filas de la matriz
//! con la fila `w`), y cada prueba de intersección contra una AABB es el test
//! del "p-vertex" (la esquina de la caja más en la dirección de la normal del
//! plano: si esa esquina queda fuera, la caja entera queda fuera).
//!
//! # Convención de planos
//!
//! Un [`Plane`] partiende el espacio en dos mitades; el lado **interior**
//! (visible) satisface `normal · p + distance >= 0`. Las normales apuntan
//! hacia el interior del frustum. El [`Frustum`] es la intersección de sus 6
//! planos, en el orden documentado en [`Frustum::planes`].
//!
//! # Convención de clip space (WebGPU, NO la de OpenGL)
//!
//! wgpu cumple la especificación WebGPU: tras la división perspectiva, el NDC
//! tiene `x, y ∈ [-1, 1]` pero **`z ∈ [0, 1]`** (no `[-1, 1]` como OpenGL):
//! <https://www.w3.org/TR/webgpu/#clip-coordinates> (`z ∈ [0, w]` en clip
//! space). Los planos *near*/*far* de [`Frustum::from_view_projection`]
//! reflejan esa convención (`z >= 0` y `z <= w`). El contrato de la ola 3
//! mencionaba "-1..1"; manda la fuente de verdad (AGENTS.md §4): WebGPU.
//!
//! La AABB de un chunk se obtiene con [`chunk_aabb`]; las posiciones de los
//! vértices son las de `lmesh` (el nodo `(x, y, z)` ocupa `[x, x+1]³`, ver
//! `crates/lmesh/src/mesh.rs`), de modo que el bloque en `V3S(bx, by, bz)`
//! abarca `[16·bx, 16·bx+16]³` en el mundo.

use lcore::{MAP_BLOCK_SIZE, V3S};

use crate::camera::Mat4;

/// Semi-espacio: el lado interior (visible) satisface `normal · p + distance
/// >= 0`.
///
/// Los planos los produce [`Frustum::from_view_projection`] (ya normalizados:
/// `|normal| = 1`, de modo que `signed_distance` es la distancia con signo
/// real al plano).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plane {
    /// Normal unitaria que apunta hacia el interior (lado visible).
    pub normal: [f32; 3],
    /// Distancia con signo del origen al plano a lo largo de la normal
    /// (`normal · (0,0,0) + distance`).
    pub distance: f32,
}

impl Plane {
    /// Crea un plano a partir de su normal y su distancia.
    ///
    /// No normaliza: [`Frustum::from_view_projection`] entrega planos ya
    /// normalizados; un plano arbitrario aquí se conserva tal cual.
    pub const fn new(normal: [f32; 3], distance: f32) -> Self {
        Self { normal, distance }
    }

    /// Distancia con signo del punto `p` al plano: `normal · p + distance`.
    /// `>= 0` significa que `p` está en el lado interior (visible).
    #[must_use]
    pub fn signed_distance(&self, p: [f32; 3]) -> f32 {
        let n = self.normal;
        n[0] * p[0] + n[1] * p[1] + n[2] * p[2] + self.distance
    }

    /// ¿El punto `p` está en el lado interior (visible) del plano?
    #[must_use]
    pub fn contains(&self, p: [f32; 3]) -> bool {
        self.signed_distance(p) >= 0.0
    }

    /// ¿La AABB [`Aabb::intersects_plane`] interseca el semi-espacio?
    ///
    /// Test conservador: `true` también si la caja solo roza el plano.
    #[must_use]
    pub fn intersects_aabb(&self, aabb: &Aabb) -> bool {
        aabb.intersects_plane(self)
    }
}

/// Caja axis-aligned (AABB) en coordenadas de mundo.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Aabb {
    /// Esquina mínima (componente menor por eje).
    pub min: [f32; 3],
    /// Esquina máxima (componente mayor por eje).
    pub max: [f32; 3],
}

impl Aabb {
    /// Crea una AABB a partir de sus esquinas mínima y máxima.
    pub const fn new(min: [f32; 3], max: [f32; 3]) -> Self {
        Self { min, max }
    }

    /// Test conservador de intersección caja-plano (método del p-vertex):
    /// se toma la esquina de la caja más en la dirección de la normal del
    /// plano (por eje: `max` si la normal es positiva, `min` si no); si esa
    /// esquina queda fuera del plano, la caja entera queda fuera.
    ///
    /// `false` implica que la caja NO interseca el semi-espacio; `true`
    /// incluye el caso de simple roce (conservador, nunca cullea de más).
    #[must_use]
    pub fn intersects_plane(&self, plane: &Plane) -> bool {
        let mut distance = plane.distance;
        for axis in 0..3 {
            let coordinate = if plane.normal[axis] > 0.0 {
                self.max[axis]
            } else {
                self.min[axis]
            };
            distance += plane.normal[axis] * coordinate;
        }
        distance >= 0.0
    }
}

/// Frustum: la intersección de 6 semi-espacios (planos) de una cámara.
///
/// Se construye con [`Frustum::from_view_projection`] a partir de la matriz
/// view-projection de una [`crate::Camera`]. Las pruebas de intersección son
/// conservadoras (un chunk que roza el frustum se considera visible).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frustum {
    /// Los 6 planos del frustum, en el orden:
    /// `[left, right, bottom, top, near, far]`.
    ///
    /// * `left`/`right`: `x >= -w` / `w >= x` (clip space WebGPU).
    /// * `bottom`/`top`: `y >= -w` / `w >= y`.
    /// * `near`: `z >= 0` (WebGPU usa `z ∈ [0, w]`, NO el `[-1, 1]` de
    ///   OpenGL; ver la documentación del módulo).
    /// * `far`: `w >= z`.
    pub planes: [Plane; Self::PLANE_COUNT],
}

impl Frustum {
    /// Número de planos de un frustum (uno por cara del volumen de visión).
    pub const PLANE_COUNT: usize = 6;

    /// Crea un frustum a partir de sus 6 planos (en el orden documentado en
    /// [`Frustum::planes`]).
    pub const fn new(planes: [Plane; Self::PLANE_COUNT]) -> Self {
        Self { planes }
    }

    /// Construye el frustum a partir de una matriz view-projection
    /// (método de Gribb-Hartmann: cada plano es una combinación de dos filas
    /// de la matriz, con la convención de clip space de WebGPU documentada en
    /// el módulo).
    ///
    /// La matriz es `Mat4` column-major de [`crate::Camera::view_projection`]
    /// (`clip = M · (x, y, z, 1)`). Cada plano queda normalizado (`|n| = 1`)
    /// cuando la matriz es no degenerada; con una matriz degenerada (norma
    /// cero/no finita) el plano se deja tal cual (documentado: las CÁMARAS
    /// válidas de [`crate::Camera`] sanitizan sus entradas, así que esto solo
    /// ocurre con matrices arbitrarias construidas a mano).
    #[must_use]
    pub fn from_view_projection(view_proj: &Mat4) -> Self {
        // Fila r de la matriz column-major: (M[0][r], M[1][r], M[2][r], M[3][r]).
        let row = |r: usize| {
            [
                view_proj[0][r],
                view_proj[1][r],
                view_proj[2][r],
                view_proj[3][r],
            ]
        };
        let (r0, r1, r2, r3) = (row(0), row(1), row(2), row(3));
        let add = |a: [f32; 4], b: [f32; 4]| [a[0] + b[0], a[1] + b[1], a[2] + b[2], a[3] + b[3]];
        let sub = |a: [f32; 4], b: [f32; 4]| [a[0] - b[0], a[1] - b[1], a[2] - b[2], a[3] - b[3]];
        let plane = |p: [f32; 4]| {
            let normal = [p[0], p[1], p[2]];
            let length =
                (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2]).sqrt();
            if length > 0.0 && length.is_finite() {
                Plane::new(
                    [normal[0] / length, normal[1] / length, normal[2] / length],
                    p[3] / length,
                )
            } else {
                Plane::new(normal, p[3])
            }
        };
        Self::new([
            plane(add(r0, r3)), // left:   x >= -w
            plane(sub(r3, r0)), // right:  w >= x
            plane(add(r1, r3)), // bottom: y >= -w
            plane(sub(r3, r1)), // top:    w >= y
            plane(r2),          // near:   z >= 0 (WebGPU: z ∈ [0, w]; NO z + w >= 0,
            // que sería el near de OpenGL [-1, 1])
            plane(sub(r3, r2)), // far:    w >= z
        ])
    }

    /// ¿La AABB interseca el frustum? Conservador: `true` si la caja
    /// interseca los 6 planos (puede incluir cajas que solo rozan una cara).
    #[must_use]
    pub fn intersects_aabb(&self, aabb: &Aabb) -> bool {
        self.planes.iter().all(|plane| plane.intersects_aabb(aabb))
    }
}

/// AABB en coordenadas de mundo del chunk (MapBlock) en `pos`.
///
/// El nodo `(x, y, z)` ocupa `[x, x+1]³` (documentado en `lmesh`, ver
/// `crates/lmesh/src/mesh.rs`), de modo que el bloque `V3S(bx, by, bz)`
/// abarca `[16·bx, 16·bx+16] × [16·by, 16·by+16] × [16·bz, 16·bz+16]` con
/// [`MAP_BLOCK_SIZE`] = 16. Es el volumen que [`Frustum::intersects_aabb`]
/// prueba contra la cámara.
#[must_use]
pub fn chunk_aabb(pos: V3S) -> Aabb {
    let size = MAP_BLOCK_SIZE as f32;
    let min = [
        pos.x as f32 * size,
        pos.y as f32 * size,
        pos.z as f32 * size,
    ];
    Aabb::new(min, [min[0] + size, min[1] + size, min[2] + size])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::Camera;

    /// CÁMARA de referencia para los tests: en el origen, mirando a -Z
    /// (yaw = pitch = 0) con los defaults de [`Camera`] (fov vertical
    /// `DEFAULT_FOV_Y_DEG`, near `DEFAULT_NEAR`, far `DEFAULT_FAR`).
    fn camera() -> Camera {
        Camera::new(lcore::V3F::ZERO, 0.0, 0.0)
    }

    #[test]
    fn plane_signed_distance_and_contains() {
        // Plano z >= -1 (normal +z, distance 1): n·p + d = z + 1.
        let plane = Plane::new([0.0, 0.0, 1.0], 1.0);
        assert_eq!(plane.signed_distance([0.0, 0.0, -1.0]), 0.0);
        assert!(plane.contains([0.0, 0.0, -1.0]), "justo en el plano");
        assert!(plane.contains([0.0, 0.0, 0.0]), "lado interior");
        assert!(!plane.contains([0.0, 0.0, -2.0]), "lado exterior");
    }

    #[test]
    fn aabb_plane_test_fully_in_front_behind_and_straddling() {
        // Plano z >= -10 (interior: z >= -10).
        let plane = Plane::new([0.0, 0.0, 1.0], 10.0);
        // Caja enteramente dentro (z en -30..-20): p-vertex z = -20 → 10-20 <0?
        // OJO: la normal +z significa que el interior es z >= -10; una caja en
        // z ∈ [-30, -20] está ENTERAMENTE FUERA (z < -10).
        let behind = Aabb::new([-1.0, -1.0, -30.0], [1.0, 1.0, -20.0]);
        assert!(!behind.intersects_plane(&plane), "caja enteramente fuera");
        // Caja enteramente dentro (z en -5..5).
        let inside = Aabb::new([-1.0, -1.0, -5.0], [1.0, 1.0, 5.0]);
        assert!(inside.intersects_plane(&plane), "caja enteramente dentro");
        // Caja que cruza el plano (z en -15..5): p-vertex (max z = 5) dentro.
        let straddling = Aabb::new([-1.0, -1.0, -15.0], [1.0, 1.0, 5.0]);
        assert!(
            straddling.intersects_plane(&plane),
            "caja que roza el plano"
        );
    }

    #[test]
    fn chunk_aabb_geometry() {
        // Bloque (0,0,0): cubo unidad del mundo [0,16]³.
        let aabb = chunk_aabb(V3S::new(0, 0, 0));
        assert_eq!(aabb.min, [0.0, 0.0, 0.0]);
        assert_eq!(aabb.max, [16.0, 16.0, 16.0]);
        // Bloque (1, -2, 3): desplazado por 16 por eje.
        let aabb = chunk_aabb(V3S::new(1, -2, 3));
        assert_eq!(aabb.min, [16.0, -32.0, 48.0]);
        assert_eq!(aabb.max, [32.0, -16.0, 64.0]);
        // Lado exacto en los 3 ejes.
        for axis in 0..3 {
            assert_eq!(aabb.max[axis] - aabb.min[axis], 16.0, "eje {axis}");
        }
    }

    #[test]
    fn frustum_planes_are_normalized_for_a_valid_camera() {
        let frustum = camera().frustum(1.0);
        assert_eq!(frustum.planes.len(), Frustum::PLANE_COUNT);
        for plane in &frustum.planes {
            let norm = (plane.normal[0] * plane.normal[0]
                + plane.normal[1] * plane.normal[1]
                + plane.normal[2] * plane.normal[2])
                .sqrt();
            assert!(
                (norm - 1.0).abs() < 1e-5,
                "plano sin normalizar: |n| = {norm}"
            );
        }
    }

    #[test]
    fn frustum_plane_order_and_signs() {
        // Cámara en el origen mirando -Z, fov 90, aspect 1, near 1, far 100.
        let cam = Camera::new(lcore::V3F::ZERO, 0.0, 0.0)
            .with_fov_y_deg(90.0)
            .with_near(1.0)
            .with_far(100.0);
        let frustum = cam.frustum(1.0);
        let [left, right, bottom, top, near, far] = frustum.planes;

        // Eje: puntos en el centro del cono de visión.
        let ahead = [0.0, 0.0, -10.0];
        let behind = [0.0, 0.0, 10.0];
        // near (índice 4): contiene lo que está más allá de near...
        assert!(near.contains(ahead), "near contiene el punto delante");
        assert!(!near.contains(behind), "near excluye lo de detrás");
        // Un punto entre la cámara y el plano near queda fuera de near.
        assert!(
            !near.contains([0.0, 0.0, -0.5]),
            "near excluye lo más cercano que near"
        );
        // far (índice 5): contiene hasta far, excluye más allá.
        assert!(far.contains([0.0, 0.0, -50.0]), "far contiene hasta 50");
        assert!(
            !far.contains([0.0, 0.0, -200.0]),
            "far excluye más allá de far"
        );
        // left/right (índices 0/1): con fov 90 y aspect 1, a z=-5 el cono
        // abarca x ∈ [-5, 5].
        assert!(left.contains([2.0, 0.0, -5.0]), "left contiene el centro");
        assert!(
            !left.contains([-20.0, 0.0, -5.0]),
            "left excluye la izquierda extrema"
        );
        assert!(right.contains([2.0, 0.0, -5.0]), "right contiene el centro");
        assert!(
            !right.contains([20.0, 0.0, -5.0]),
            "right excluye la derecha extrema"
        );
        // bottom/top (índices 2/3): igual con y.
        assert!(
            bottom.contains([0.0, 2.0, -5.0]),
            "bottom contiene el centro"
        );
        assert!(
            !bottom.contains([0.0, -20.0, -5.0]),
            "bottom excluye el suelo extremo"
        );
        assert!(top.contains([0.0, 2.0, -5.0]), "top contiene el centro");
        assert!(
            !top.contains([0.0, 20.0, -5.0]),
            "top excluye el techo extremo"
        );
    }

    #[test]
    fn culling_end_to_end_with_known_positions() {
        // Cámara en el origen mirando -Z, fov vertical 20° (cono estrecho),
        // aspect 1, near 0.1, far 100. Chunks con posiciones conocidas.
        let cam = Camera::new(lcore::V3F::ZERO, 0.0, 0.0)
            .with_fov_y_deg(20.0)
            .with_far(100.0);
        let frustum = cam.frustum(1.0);

        let visible = [
            V3S::new(0, 0, -1),  // z ∈ [-16, 0]: toca el cono por el eje.
            V3S::new(0, 0, -5),  // z ∈ [-80, -64]: enteramente delante.
            V3S::new(-1, 0, -5), // x ∈ [-16, 0]: rozado por el eje x = 0.
        ];
        let culled = [
            V3S::new(0, 0, 0),   // z ∈ [0, 16]: detrás de la cámara.
            V3S::new(0, 0, 1),   // z ∈ [16, 32]: detrás de la cámara.
            V3S::new(0, 0, -20), // z ∈ [-320, -304]: más allá de far = 100.
            V3S::new(10, 0, -5), // x ∈ [160, 176]: lejos al lado este.
            V3S::new(0, 10, -5), // y ∈ [160, 176]: lejos por arriba.
        ];

        for &pos in &visible {
            assert!(
                frustum.intersects_aabb(&chunk_aabb(pos)),
                "chunk {pos} debería ser visible"
            );
        }
        for &pos in &culled {
            assert!(
                !frustum.intersects_aabb(&chunk_aabb(pos)),
                "chunk {pos} debería estar culled"
            );
        }
    }

    #[test]
    fn culling_follows_camera_rotation() {
        // La misma cámara girada 180° (yaw = 180) mira a +Z: los chunks que
        // antes estaban detrás ahora son visibles y viceversa.
        let front = Camera::new(lcore::V3F::ZERO, 0.0, 0.0).with_fov_y_deg(20.0);
        let back = Camera::new(lcore::V3F::ZERO, 180.0, 0.0).with_fov_y_deg(20.0);
        let chunk = V3S::new(0, 0, -1); // z ∈ [-16, 0]
        assert!(front.frustum(1.0).intersects_aabb(&chunk_aabb(chunk)));
        assert!(!back.frustum(1.0).intersects_aabb(&chunk_aabb(chunk)));
        let chunk = V3S::new(0, 0, 1); // z ∈ [16, 32]
        assert!(!front.frustum(1.0).intersects_aabb(&chunk_aabb(chunk)));
        assert!(back.frustum(1.0).intersects_aabb(&chunk_aabb(chunk)));
    }
}
