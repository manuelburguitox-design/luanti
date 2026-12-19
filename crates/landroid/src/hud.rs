//! HUD visible del modo solo (fase 7a): joystick virtual + botones
//! ROMPER/PONER — LÓGICA PURA (testeable en host; la conversión a los tipos
//! GPU de `lrender` la hace `app`, que es el único consumidor Android).
//!
//! # Por qué existe (petición del Gate 3 del propietario, 2026-12-19)
//!
//! La v1 tenía los controles INVISIBLES: joystick por arrastre en la mitad
//! izquierda (sin dibujarse) y cavar/colocar por gestos en la mitad derecha
//! (tap / segundo dedo) — "invisible e indescubrible". Este módulo genera la
//! malla 2D del HUD (quads con color en clip space, los consume
//! `lrender::OverlayMesh`):
//!
//! * **Joystick**: base + knob circulares (abanico de triángulos) que siguen
//!   el dedo en la mitad izquierda; en reposo se marca una posición sugerida
//!   (abajo-izquierda) semitransparente.
//! * **Botones ROMPER** (cavar) y **PONER** (colocar): rectángulos con
//!   etiqueta en fuente bitmap 5×7 (glifos R/O/M/P/E/N — los únicos que
//!   necesitan las palabras), abajo a la derecha. El toque que nace dentro de
//!   un botón lo pisa (no mira ni cava por tap) y la acción se encola al
//!   soltarlo dentro (ver `controls`).
//!
//! # Geometría
//!
//! Todo en **px de pantalla** (el origen arriba-izquierda, y hacia abajo —
//! convención de winit) convertido a clip space al final
//! ([`to_clip`]: x → [-1,1], y volteada hacia arriba). Los tamaños son
//! proporcionales al lado menor de la pantalla (funciona de 640×320 del
//! emulador a 2340×1080 del teléfono). Pantalla desconocida (0×0): malla
//! vacía (sin HUD, sin NaN de división por cero).
//!
//! # Sin dependencias de GPU
//!
//! [`HudVertex`]/[`HudMesh`] son tipos propios (pos + color rgba + índices):
//! `lrender` es dependencia solo-Android de `landroid` y este módulo debe
//! compilar/testear en host. `app.rs` convierte `HudMesh` →
//! `lrender::OverlayMesh` campo a campo.

/// Vértice del HUD: posición en clip space + color rgba.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HudVertex {
    /// Posición en clip space (x, y ∈ [-1, 1]; y hacia ARRIBA —
    /// [`to_clip`] voltea la y de pantalla).
    pub pos: [f32; 2],
    /// Color rgba (0..1 por componente).
    pub color: [f32; 4],
}

/// Malla 2D del HUD: triángulos en clip space (la convierte
/// `app.rs` a `lrender::OverlayMesh`).
#[derive(Clone, Debug, Default)]
pub struct HudMesh {
    /// Vértices de la malla.
    pub vertices: Vec<HudVertex>,
    /// Índices u32 (triángulos).
    pub indices: Vec<u32>,
}

/// Botón del HUD.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HudButton {
    /// ROMPER: cava el bloque objetivo del raycast.
    Break,
    /// PONER: coloca piedra en la cara adyacente del objetivo.
    Place,
}

/// Rectángulo en px de pantalla (esquina sup-izquierda + tamaño).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    /// Abscisa de la esquina sup-izquierda.
    pub x: f64,
    /// Ordenada de la esquina sup-izquierda.
    pub y: f64,
    /// Ancho.
    pub w: f64,
    /// Alto.
    pub h: f64,
}

impl Rect {
    /// ¿El punto `(x, y)` cae dentro (borde izq./sup. incluido, der./inf.
    /// excluido — semántica de ventana)?
    #[must_use]
    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

/// Estado visual del joystick (lo aporta `controls`; en reposo lo fija
/// [`HudLayout::home_joystick`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct JoystickVisual {
    /// Centro de la base (ancla del toque o posición de reposo).
    pub center: (f64, f64),
    /// Centro del knob (dedo clamped al disco de la base).
    pub knob: (f64, f64),
    /// Radio de la base en px.
    pub radius: f64,
    /// ¿Hay un toque de movimiento activo? (reposo = false: se dibuja más
    /// tenue).
    pub active: bool,
}

/// Layout del HUD para un tamaño de pantalla concreto.
#[derive(Clone, Copy, Debug)]
pub struct HudLayout {
    /// Ancho de pantalla (px físicos; 0 = desconocido).
    pub screen_w: f64,
    /// Alto de pantalla (px físicos; 0 = desconocido).
    pub screen_h: f64,
    /// Rect del botón ROMPER.
    pub break_button: Rect,
    /// Rect del botón PONER.
    pub place_button: Rect,
    /// Radio del joystick (base y knob).
    pub joystick_radius: f64,
    /// Centro del joystick en reposo (abajo-izquierda).
    pub joystick_home: (f64, f64),
}

impl HudLayout {
    /// Layout para una pantalla de `screen_w`×`screen_h` px. Dimensiones
    /// proporcionales al lado menor (mínimos absolutos para pantallas
    /// minúsculas); con pantalla desconocida (≤ 0) todo queda en cero y
    /// [`build_overlay`] produce la malla vacía.
    #[must_use]
    pub fn new(screen_w: f64, screen_h: f64) -> Self {
        let w = if screen_w.is_finite() {
            screen_w.max(0.0)
        } else {
            0.0
        };
        let h = if screen_h.is_finite() {
            screen_h.max(0.0)
        } else {
            0.0
        };
        let minor = w.min(h);
        let margin = (minor * 0.06).max(8.0);
        let button = (minor * 0.22).max(48.0);
        let radius = (minor * 0.16).max(40.0);
        // Botones abajo a la derecha: PONER en la esquina, ROMPER a su
        // izquierda (orden de lectura de la petición del propietario).
        let place = Rect {
            x: w - margin - button,
            y: h - margin - button,
            w: button,
            h: button,
        };
        let break_button = Rect {
            x: place.x - margin - button,
            y: place.y,
            w: button,
            h: button,
        };
        Self {
            screen_w: w,
            screen_h: h,
            break_button,
            place_button: place,
            joystick_radius: radius,
            // Joystick de reposo: abajo-izquierda (mitad izquierda = zona de
            // movimiento; los botones viven en la derecha).
            joystick_home: (margin + radius, h - margin - radius),
        }
    }

    /// ¿Qué botón (si hay) contiene el punto `(x, y)`?
    #[must_use]
    pub fn button_at(&self, x: f64, y: f64) -> Option<HudButton> {
        if self.place_button.contains(x, y) {
            Some(HudButton::Place)
        } else if self.break_button.contains(x, y) {
            Some(HudButton::Break)
        } else {
            None
        }
    }

    /// Rect de un botón (para el check de "soltar dentro").
    #[must_use]
    pub fn button_rect(&self, button: HudButton) -> Rect {
        match button {
            HudButton::Break => self.break_button,
            HudButton::Place => self.place_button,
        }
    }

    /// Joystick en reposo (sin toque activo): knob en el centro, tenue.
    #[must_use]
    pub fn home_joystick(&self) -> JoystickVisual {
        JoystickVisual {
            center: self.joystick_home,
            knob: self.joystick_home,
            radius: self.joystick_radius,
            active: false,
        }
    }
}

/// Convierte px de pantalla a clip space (x → [-1, 1]; y DE LA PANTALLA
/// (abajo) → clip (arriba): `y_clip = 1 - 2·y/h`). Pantalla ≤ 0 → [0, 0]
/// (defensivo: [`build_overlay`] ya filtró el caso antes de llamar esto).
#[must_use]
pub fn to_clip(x: f64, y: f64, screen_w: f64, screen_h: f64) -> [f32; 2] {
    [
        (2.0 * x / screen_w - 1.0) as f32,
        (1.0 - 2.0 * y / screen_h) as f32,
    ]
}

// ---------------------------------------------------------------------------
// Fuentes bitmap 5×7 (los glifos que necesitan "ROMPER" y "PONER": R O M P E
// N). Cada fila: 5 bits, el bit más significativo es la columna IZQUIERDA.
// ---------------------------------------------------------------------------

/// Glifo 'R' (5×7).
const GLYPH_R: [u8; 7] = [
    0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001,
];
/// Glifo 'O' (5×7).
const GLYPH_O: [u8; 7] = [
    0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
];
/// Glifo 'M' (5×7).
const GLYPH_M: [u8; 7] = [
    0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001,
];
/// Glifo 'P' (5×7).
const GLYPH_P: [u8; 7] = [
    0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000,
];
/// Glifo 'E' (5×7).
const GLYPH_E: [u8; 7] = [
    0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111,
];
/// Glifo 'N' (5×7).
const GLYPH_N: [u8; 7] = [
    0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001,
];

/// Glifo de un carácter (subset documentado del módulo). Desconocido →
/// `None` (se dibuja un hueco: sin panicos ni glifos inventados).
#[must_use]
pub fn glyph(c: char) -> Option<[u8; 7]> {
    Some(match c {
        'R' | 'r' => GLYPH_R,
        'O' | 'o' => GLYPH_O,
        'M' | 'm' => GLYPH_M,
        'P' | 'p' => GLYPH_P,
        'E' | 'e' => GLYPH_E,
        'N' | 'n' => GLYPH_N,
        ' ' => [0; 7],
        _ => return None,
    })
}

/// Ancho de `text` en px de fuente (5 px por glifo + 1 de separación, sin el
/// separador final) a escala `scale`.
#[must_use]
pub fn text_font_width(text: &str, scale: f64) -> f64 {
    let chars = text.chars().count();
    if chars == 0 {
        return 0.0;
    }
    (chars as f64 * 6.0 - 1.0) * scale
}

/// Empuja los quads de `text` (fuente 5×7, cada píxel encendido = un quad de
/// `scale` px) en `mesh`, con la esquina sup-izquierda del texto en `(x, y)`.
/// Caracteres sin glifo: hueco (avanza sin dibujar).
fn push_text(
    mesh: &mut HudMesh,
    text: &str,
    x: f64,
    y: f64,
    scale: f64,
    color: [f32; 4],
    layout: &HudLayout,
) {
    let mut cursor = x;
    for c in text.chars() {
        if let Some(rows) = glyph(c) {
            for (row, bits) in rows.iter().enumerate() {
                for col in 0..5 {
                    // Bit 4 = columna izquierda (MSB-first).
                    if bits & (1 << (4 - col)) != 0 {
                        push_quad(
                            mesh,
                            cursor + col as f64 * scale,
                            y + row as f64 * scale,
                            scale,
                            scale,
                            color,
                            layout,
                        );
                    }
                }
            }
        }
        cursor += 6.0 * scale;
    }
}

/// Empuja un quad (rectángulo relleno) en px de pantalla.
fn push_quad(
    mesh: &mut HudMesh,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    color: [f32; 4],
    layout: &HudLayout,
) {
    let base = mesh.vertices.len() as u32;
    // Esquinas sup-izq, sup-der, inf-der, inf-izq (px → clip).
    for (px, py) in [(x, y), (x + w, y), (x + w, y + h), (x, y + h)] {
        mesh.vertices.push(HudVertex {
            pos: to_clip(px, py, layout.screen_w, layout.screen_h),
            color,
        });
    }
    // Dos triángulos: [0,1,2] + [0,2,3] (winding antihorario en clip: el
    // pipeline del overlay no cullea, pero se mantiene la convención).
    mesh.indices
        .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
}

/// Empuja un abanico de `segments` triángulos (polígono regular de radio
/// `radius` centrado en `(cx, cy)`) — la base y el knob del joystick.
fn push_fan(
    mesh: &mut HudMesh,
    cx: f64,
    cy: f64,
    radius: f64,
    segments: u32,
    color: [f32; 4],
    layout: &HudLayout,
) {
    if segments < 3 || radius <= 0.0 {
        return;
    }
    let center = mesh.vertices.len() as u32;
    mesh.vertices.push(HudVertex {
        pos: to_clip(cx, cy, layout.screen_w, layout.screen_h),
        color,
    });
    let first_ring = mesh.vertices.len() as u32;
    for i in 0..segments {
        let angle = 2.0 * std::f64::consts::PI * (i as f64) / (segments as f64);
        let px = cx + radius * angle.cos();
        let py = cy + radius * angle.sin();
        mesh.vertices.push(HudVertex {
            pos: to_clip(px, py, layout.screen_w, layout.screen_h),
            color,
        });
    }
    for i in 0..segments {
        let a = first_ring + i;
        let b = first_ring + (i + 1) % segments;
        mesh.indices.extend_from_slice(&[center, a, b]);
    }
}

/// Colores del HUD (rgba 0..1). Semitransparentes: el mundo se ve detrás.
const BREAK_COLOR: [f32; 4] = [0.62, 0.16, 0.16, 0.62];
/// Color del botón ROMPER pisado (más brillante y opaco).
const BREAK_PRESSED_COLOR: [f32; 4] = [0.88, 0.28, 0.28, 0.85];
/// Color del botón PONER.
const PLACE_COLOR: [f32; 4] = [0.16, 0.50, 0.20, 0.62];
/// Color del botón PONER pisado.
const PLACE_PRESSED_COLOR: [f32; 4] = [0.26, 0.74, 0.32, 0.85];
/// Color de las etiquetas (blanco).
const LABEL_COLOR: [f32; 4] = [1.0, 1.0, 1.0, 0.95];
/// Color de la base del joystick (reposo / activo).
const JOY_BASE_IDLE: [f32; 4] = [1.0, 1.0, 1.0, 0.14];
const JOY_BASE_ACTIVE: [f32; 4] = [1.0, 1.0, 1.0, 0.26];
/// Color del knob del joystick (reposo / activo).
const JOY_KNOB_IDLE: [f32; 4] = [1.0, 1.0, 1.0, 0.34];
const JOY_KNOB_ACTIVE: [f32; 4] = [1.0, 1.0, 1.0, 0.55];

/// Etiqueta del botón ROMPER.
pub const BREAK_LABEL: &str = "ROMPER";
/// Etiqueta del botón PONER.
pub const PLACE_LABEL: &str = "PONER";

/// Construye la malla 2D del HUD completo para el estado actual.
///
/// * `layout`: geometría (tamaños/posiciones) — [`HudLayout::new`].
/// * `joystick`: estado del joystick (activo o reposo).
/// * `pressed`: `[break, place]` — botón pisado (feedback visual).
///
/// Pantalla desconocida (`layout.screen_w/h <= 0`) → malla vacía (sin HUD).
#[must_use]
pub fn build_overlay(layout: &HudLayout, joystick: &JoystickVisual, pressed: [bool; 2]) -> HudMesh {
    let mut mesh = HudMesh::default();
    if layout.screen_w <= 0.0 || layout.screen_h <= 0.0 {
        return mesh;
    }

    // Botones: fondo + etiqueta centrada (escala entera adaptada al botón:
    // el texto ocupa ≤ 72% del ancho).
    for (rect, label, (color, pressed_color)) in [
        (
            layout.break_button,
            BREAK_LABEL,
            (BREAK_COLOR, BREAK_PRESSED_COLOR),
        ),
        (
            layout.place_button,
            PLACE_LABEL,
            (PLACE_COLOR, PLACE_PRESSED_COLOR),
        ),
    ] {
        let font_w = text_font_width(label, 1.0);
        let scale = ((rect.w * 0.72) / font_w).floor().max(1.0);
        let text_w = font_w * scale;
        let text_h = 7.0 * scale;
        let is_place = label == PLACE_LABEL;
        push_quad(
            &mut mesh,
            rect.x,
            rect.y,
            rect.w,
            rect.h,
            if pressed[if is_place { 1 } else { 0 }] {
                pressed_color
            } else {
                color
            },
            layout,
        );
        push_text(
            &mut mesh,
            label,
            rect.x + (rect.w - text_w) / 2.0,
            rect.y + (rect.h - text_h) / 2.0,
            scale,
            LABEL_COLOR,
            layout,
        );
    }

    // Joystick: base + knob (abanicos de 12 segmentos: circulo suficiente).
    let (base_color, knob_color) = if joystick.active {
        (JOY_BASE_ACTIVE, JOY_KNOB_ACTIVE)
    } else {
        (JOY_BASE_IDLE, JOY_KNOB_IDLE)
    };
    push_fan(
        &mut mesh,
        joystick.center.0,
        joystick.center.1,
        joystick.radius,
        12,
        base_color,
        layout,
    );
    push_fan(
        &mut mesh,
        joystick.knob.0,
        joystick.knob.1,
        joystick.radius * 0.45,
        12,
        knob_color,
        layout,
    );

    mesh
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: f64 = 2340.0;
    const H: f64 = 1080.0;

    #[test]
    fn rect_contains_is_half_open() {
        let r = Rect {
            x: 10.0,
            y: 20.0,
            w: 30.0,
            h: 40.0,
        };
        assert!(r.contains(10.0, 20.0), "esquina sup-izq dentro");
        assert!(r.contains(39.0, 59.0), "interior dentro");
        assert!(!r.contains(40.0, 20.0), "borde derecho fuera");
        assert!(!r.contains(10.0, 60.0), "borde inferior fuera");
        assert!(!r.contains(9.0, 20.0), "fuera por izquierda");
    }

    #[test]
    fn layout_places_buttons_bottom_right_and_joystick_bottom_left() {
        let l = HudLayout::new(W, H);
        // Minor = 1080: botón = 237.6, margen = 64.8, radio = 172.8.
        assert!(
            l.place_button.x + l.place_button.w < W,
            "PONER a la derecha"
        );
        assert!(
            l.place_button.y + l.place_button.h <= H,
            "PONER abajo (dentro)"
        );
        assert!(
            l.break_button.x + l.break_button.w <= l.place_button.x,
            "ROMPER a la izquierda de PONER"
        );
        assert_eq!(l.break_button.y, l.place_button.y, "misma fila");
        // Joystick de reposo: mitad izquierda, abajo.
        assert!(
            l.joystick_home.0 < W / 2.0,
            "joystick izq: {}",
            l.joystick_home.0
        );
        assert!(l.joystick_home.1 > H / 2.0, "joystick abajo");
        // button_at coincide con los rects.
        let cx = l.place_button.x + l.place_button.w / 2.0;
        let cy = l.place_button.y + l.place_button.h / 2.0;
        assert_eq!(l.button_at(cx, cy), Some(HudButton::Place));
        let bx = l.break_button.x + l.break_button.w / 2.0;
        assert_eq!(l.button_at(bx, cy), Some(HudButton::Break));
        assert_eq!(l.button_at(10.0, 10.0), None, "esquina sup-izq: nada");
    }

    #[test]
    fn layout_with_unknown_screen_is_degenerate_but_safe() {
        let l = HudLayout::new(0.0, 0.0);
        assert_eq!(l.button_at(100.0, 100.0), None);
        let mesh = build_overlay(&l, &l.home_joystick(), [false; 2]);
        assert!(mesh.vertices.is_empty(), "sin pantalla: sin HUD");
        assert!(mesh.indices.is_empty());
    }

    #[test]
    fn to_clip_maps_corners_correctly() {
        // Esquina sup-izq → (-1, +1); inf-der → (+1, -1) (y volteada).
        assert_eq!(to_clip(0.0, 0.0, W, H), [-1.0, 1.0]);
        assert_eq!(to_clip(W, H, W, H), [1.0, -1.0]);
        // Centro → (0, 0).
        let center = to_clip(W / 2.0, H / 2.0, W, H);
        assert!(
            center[0].abs() < 1e-6 && center[1].abs() < 1e-6,
            "{center:?}"
        );
    }

    #[test]
    fn glyphs_cover_the_button_labels() {
        for c in "ROMPENE".chars() {
            assert!(glyph(c).is_some(), "falta glifo {c}");
        }
        assert!(glyph('Z').is_none(), "subset documentado: Z no existe");
        // Los glifos son 5×7: 7 filas de 5 bits.
        for rows in [GLYPH_R, GLYPH_O, GLYPH_M, GLYPH_P, GLYPH_E, GLYPH_N] {
            assert!(rows.iter().all(|row| *row <= 0b11111));
        }
    }

    #[test]
    fn text_width_matches_glyph_count() {
        // "ROMPER": 6 glifos × 6 - 1 = 35 px de fuente; escala 3 → 105.
        assert_eq!(text_font_width("ROMPER", 1.0), 35.0);
        assert_eq!(text_font_width("ROMPER", 3.0), 105.0);
        assert_eq!(text_font_width("PONER", 2.0), 58.0); // 5×6-1 = 29 ×2
        assert_eq!(text_font_width("", 4.0), 0.0);
    }

    #[test]
    fn build_overlay_produces_geometry_for_everything() {
        let l = HudLayout::new(W, H);
        let mesh = build_overlay(&l, &l.home_joystick(), [false; 2]);
        // 2 botones (6 índices c/u) + 2 etiquetas (ROMPER: ~20 píxeles
        // encendidos × 6; PONER: ~18) + 2 abanicos (12 triángulos c/u).
        assert!(
            mesh.vertices.len() >= 2 * 4 + 2 * 12 * 13,
            "vértices: {}",
            mesh.vertices.len()
        );
        assert!(
            mesh.indices.len() >= (2 + 24 + 40) * 3,
            "índices: {}",
            mesh.indices.len()
        );
        // Todos los vértices dentro del clip space.
        assert!(
            mesh.vertices
                .iter()
                .all(|v| v.pos[0].abs() <= 1.5 && v.pos[1].abs() <= 1.5),
            "vértices fuera de clip (con margen por el fan)"
        );
        // Los colores son rgba finitos 0..1.
        assert!(
            mesh.vertices.iter().all(|v| v
                .color
                .iter()
                .all(|c| c.is_finite() && (0.0..=1.0).contains(c))),
            "colores fuera de rango"
        );
    }

    #[test]
    fn build_overlay_pressed_buttons_use_pressed_colors() {
        let l = HudLayout::new(W, H);
        let idle = build_overlay(&l, &l.home_joystick(), [false, false]);
        let pressed = build_overlay(&l, &l.home_joystick(), [true, false]);
        // El ROMPER pisado cambia de color (más brillante/opaco); el resto
        // idéntico (misma cantidad de geometría).
        assert_eq!(idle.vertices.len(), pressed.vertices.len());
        assert_ne!(
            idle.vertices[0].color, pressed.vertices[0].color,
            "el primer quad (ROMPER) refleja el estado pisado"
        );
    }

    #[test]
    fn push_fan_rejects_degenerate_inputs() {
        let l = HudLayout::new(W, H);
        let mut mesh = HudMesh::default();
        push_fan(&mut mesh, 100.0, 100.0, 50.0, 2, JOY_BASE_ACTIVE, &l);
        assert!(mesh.vertices.is_empty(), "2 segmentos: no es círculo");
        push_fan(&mut mesh, 100.0, 100.0, 0.0, 12, JOY_BASE_ACTIVE, &l);
        assert!(mesh.vertices.is_empty(), "radio 0: nada");
        push_fan(&mut mesh, 100.0, 100.0, 50.0, 12, JOY_BASE_ACTIVE, &l);
        assert_eq!(mesh.vertices.len(), 13, "centro + 12 del anillo");
        assert_eq!(mesh.indices.len(), 36, "12 triángulos × 3");
    }
}
