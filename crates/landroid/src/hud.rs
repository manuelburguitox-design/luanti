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
//!
//! # Capa visual 2 (ola A4)
//!
//! Además del HUD base, este módulo construye las mallas 2D de los
//! formularios de mods ([`build_forms_overlay`], con hit-test puro
//! [`hit_test_forms`]) y de las partículas vivas ([`build_particles_overlay`],
//! proyectadas con una cámara matemática propia [`ParticleCamera`] para no
//! depender de `lrender`). [`append_mesh`] combina las tres mallas.

use lmods::api::{FormDef, FormId, UiColor, UiElementId, UiRect};
use lmods::visual::LiveParticle;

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

/// Pliega vocales acentuadas y letras españolas a su letra base ASCII
/// (`á → a`, `Ñ → n`, `ü → u`, `ç → c`); el resto se devuelve tal cual.
fn fold_accent(c: char) -> char {
    match c {
        'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' | 'Á' | 'À' | 'Â' | 'Ä' | 'Ã' | 'Å' => 'a',
        'é' | 'è' | 'ê' | 'ë' | 'É' | 'È' | 'Ê' | 'Ë' => 'e',
        'í' | 'ì' | 'î' | 'ï' | 'Í' | 'Ì' | 'Î' | 'Ï' => 'i',
        'ó' | 'ò' | 'ô' | 'ö' | 'õ' | 'Ó' | 'Ò' | 'Ô' | 'Ö' | 'Õ' => 'o',
        'ú' | 'ù' | 'û' | 'ü' | 'Ú' | 'Ù' | 'Û' | 'Ü' => 'u',
        'ñ' | 'Ñ' => 'n',
        'ç' | 'Ç' => 'c',
        'ý' | 'ÿ' | 'Ý' | 'Ÿ' => 'y',
        other => other,
    }
}

/// Glifo 5×7 de un carácter imprimible ASCII (0x20..=0x7E). Las minúsculas
/// usan la forma de mayúscula; las letras acentuadas españolas se pliegan a
/// su letra base (`glyph('á') == glyph('a')`). Fuera del conjunto → `None`
/// (se dibuja un hueco: sin pánicos ni glifos inventados).
#[must_use]
pub fn glyph(c: char) -> Option<[u8; 7]> {
    let ascii = fold_accent(c).to_ascii_uppercase();
    let rows = match ascii {
        ' ' => [0; 7],
        '!' => [
            0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00000, 0b00100,
        ],
        '"' => [
            0b01010, 0b01010, 0b01010, 0b00000, 0b00000, 0b00000, 0b00000,
        ],
        '#' => [
            0b01010, 0b01010, 0b11111, 0b01010, 0b11111, 0b01010, 0b01010,
        ],
        '$' => [
            0b00100, 0b01111, 0b10100, 0b01110, 0b00101, 0b11110, 0b00100,
        ],
        '%' => [
            0b11001, 0b11010, 0b00010, 0b00100, 0b01000, 0b01011, 0b10011,
        ],
        '&' => [
            0b01100, 0b10010, 0b10100, 0b01000, 0b10101, 0b10010, 0b01101,
        ],
        '\'' => [
            0b00100, 0b00100, 0b01000, 0b00000, 0b00000, 0b00000, 0b00000,
        ],
        '(' => [
            0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010,
        ],
        ')' => [
            0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000,
        ],
        '*' => [
            0b00000, 0b00100, 0b10101, 0b01110, 0b10101, 0b00100, 0b00000,
        ],
        '+' => [
            0b00000, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0b00000,
        ],
        ',' => [
            0b00000, 0b00000, 0b00000, 0b00000, 0b00100, 0b00100, 0b01000,
        ],
        '-' => [
            0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000,
        ],
        '.' => [
            0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b01100, 0b01100,
        ],
        '/' => [
            0b00001, 0b00010, 0b00010, 0b00100, 0b01000, 0b01000, 0b10000,
        ],
        '0' => [
            0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110,
        ],
        '1' => [
            0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        '2' => [
            0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111,
        ],
        '3' => [
            0b11111, 0b00010, 0b00100, 0b00010, 0b00001, 0b10001, 0b01110,
        ],
        '4' => [
            0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010,
        ],
        '5' => [
            0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110,
        ],
        '6' => [
            0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110,
        ],
        '7' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000,
        ],
        '8' => [
            0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110,
        ],
        '9' => [
            0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100,
        ],
        ':' => [
            0b00000, 0b01100, 0b01100, 0b00000, 0b01100, 0b01100, 0b00000,
        ],
        ';' => [
            0b00000, 0b01100, 0b01100, 0b00000, 0b01100, 0b00100, 0b01000,
        ],
        '<' => [
            0b00010, 0b00100, 0b01000, 0b10000, 0b01000, 0b00100, 0b00010,
        ],
        '=' => [
            0b00000, 0b00000, 0b11111, 0b00000, 0b11111, 0b00000, 0b00000,
        ],
        '>' => [
            0b01000, 0b00100, 0b00010, 0b00001, 0b00010, 0b00100, 0b01000,
        ],
        '?' => [
            0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b00000, 0b00100,
        ],
        '@' => [
            0b01110, 0b10001, 0b00001, 0b01101, 0b10101, 0b10101, 0b01110,
        ],
        'A' => [
            0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        'B' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110,
        ],
        'C' => [
            0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110,
        ],
        'D' => [
            0b11100, 0b10010, 0b10001, 0b10001, 0b10001, 0b10010, 0b11100,
        ],
        'E' => GLYPH_E,
        'F' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'G' => [
            0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01111,
        ],
        'H' => [
            0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        'I' => [
            0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        'J' => [
            0b00111, 0b00010, 0b00010, 0b00010, 0b00010, 0b10010, 0b01100,
        ],
        'K' => [
            0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001,
        ],
        'L' => [
            0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111,
        ],
        'M' => GLYPH_M,
        'N' => GLYPH_N,
        'O' => GLYPH_O,
        'P' => GLYPH_P,
        'Q' => [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101,
        ],
        'R' => GLYPH_R,
        'S' => [
            0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
        'T' => [
            0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        'U' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        'V' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100,
        ],
        'W' => [
            0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b10101, 0b01010,
        ],
        'X' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001,
        ],
        'Y' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        'Z' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111,
        ],
        '[' => [
            0b01110, 0b01000, 0b01000, 0b01000, 0b01000, 0b01000, 0b01110,
        ],
        '\\' => [
            0b10000, 0b01000, 0b01000, 0b00100, 0b00010, 0b00010, 0b00001,
        ],
        ']' => [
            0b01110, 0b00010, 0b00010, 0b00010, 0b00010, 0b00010, 0b01110,
        ],
        '^' => [
            0b00100, 0b01010, 0b10001, 0b00000, 0b00000, 0b00000, 0b00000,
        ],
        '_' => [
            0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b11111,
        ],
        '`' => [
            0b01000, 0b00100, 0b00010, 0b00000, 0b00000, 0b00000, 0b00000,
        ],
        '{' => [
            0b00010, 0b00100, 0b00100, 0b01000, 0b00100, 0b00100, 0b00010,
        ],
        '|' => [
            0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        '}' => [
            0b01000, 0b00100, 0b00100, 0b00010, 0b00100, 0b00100, 0b01000,
        ],
        '~' => [
            0b00000, 0b00000, 0b01000, 0b10101, 0b00010, 0b00000, 0b00000,
        ],
        _ => return None,
    };
    Some(rows)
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

/// Añade la malla `src` al final de `dst` reindexando sus índices (mismo
/// espacio clip). Vacía `src` es no-op.
pub fn append_mesh(dst: &mut HudMesh, src: HudMesh) {
    let base = dst.vertices.len() as u32;
    dst.vertices.extend(src.vertices);
    dst.indices
        .extend(src.indices.into_iter().map(|index| index + base));
}

/// Rectángulo finito y no degenerado, o `None`.
fn finite_rect(x: f64, y: f64, w: f64, h: f64) -> Option<Rect> {
    (x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0)
        .then_some(Rect { x, y, w, h })
}

/// Rect de un formulario en px de pantalla: `relative = true` → fracciones
/// de la pantalla; `false` → px absolutos.
fn resolve_form_rect(layout: &HudLayout, rect: &UiRect) -> Option<Rect> {
    if rect.relative {
        finite_rect(
            rect.x as f64 * layout.screen_w,
            rect.y as f64 * layout.screen_h,
            rect.width as f64 * layout.screen_w,
            rect.height as f64 * layout.screen_h,
        )
    } else {
        finite_rect(
            rect.x as f64,
            rect.y as f64,
            rect.width as f64,
            rect.height as f64,
        )
    }
}

/// Rect de un elemento de formulario en px de pantalla: `relative = true` →
/// fracciones del rect del formulario padre; `false` → px absolutos.
fn resolve_element_rect(form: Rect, layout: &HudLayout, rect: &UiRect) -> Option<Rect> {
    if rect.relative {
        finite_rect(
            form.x + rect.x as f64 * form.w,
            form.y + rect.y as f64 * form.h,
            rect.width as f64 * form.w,
            rect.height as f64 * form.h,
        )
    } else {
        resolve_form_rect(layout, rect)
    }
}

/// Color `UiColor` saneado a rgba finito 0..1.
fn ui_color(color: UiColor) -> [f32; 4] {
    clamp_color(color.r, color.g, color.b, color.a)
}

/// Sanea un color a rgba finito 0..1 (no finitos → 0).
fn clamp_color(r: f32, g: f32, b: f32, a: f32) -> [f32; 4] {
    let component = |value: f32| {
        if value.is_finite() {
            value.clamp(0.0, 1.0)
        } else {
            0.0
        }
    };
    [component(r), component(g), component(b), component(a)]
}

/// Dibuja `text` centrado en `rect`, con la mayor escala entera que quepa
/// (recorta caracteres sobrantes si ni a escala 1 cabe).
fn push_fitted_text(
    mesh: &mut HudMesh,
    text: &str,
    rect: Rect,
    color: [f32; 4],
    layout: &HudLayout,
) {
    let trimmed = text.trim();
    if trimmed.is_empty() || rect.w <= 0.0 || rect.h <= 0.0 {
        return;
    }
    let raw_w = text_font_width(trimmed, 1.0);
    if raw_w <= 0.0 {
        return;
    }
    let max_scale_w = ((rect.w * 0.88) / raw_w).floor();
    let max_scale_h = ((rect.h * 0.72) / 7.0).floor();
    let scale = max_scale_w.min(max_scale_h).clamp(1.0, 8.0);
    let mut display: String = trimmed.chars().collect();
    if text_font_width(&display, scale) > rect.w * 0.94 {
        let max_chars = ((rect.w * 0.94 / scale + 1.0) / 6.0).floor().max(0.0) as usize;
        display = trimmed.chars().take(max_chars).collect();
    }
    if display.is_empty() {
        return;
    }
    let text_w = text_font_width(&display, scale);
    let text_h = 7.0 * scale;
    let x = rect.x + (rect.w - text_w) / 2.0;
    let y = rect.y + (rect.h - text_h) / 2.0;
    push_text(mesh, &display, x, y, scale, color, layout);
}

/// Resultado del hit-test de un tap sobre los formularios abiertos de mods.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FormHit {
    /// El tap cayó sobre un elemento interactivo: el frontend debe emitir
    /// `ModEvent::FormEvent { form_id, element }`.
    Element {
        /// Formulario pulsado.
        form_id: FormId,
        /// Elemento interactivo pulsado.
        element: UiElementId,
    },
    /// El tap cayó sobre el panel de un formulario (consumir sin evento).
    Panel,
}

/// Busca el formulario/elemento de mod bajo `(x, y)` (px físicos). Los
/// formularios se apilan en orden de apertura (el último dibujado encima
/// tiene prioridad); dentro de cada uno, los elementos se recorren en orden
/// inverso. Solo los elementos `interactive` generan [`FormHit::Element`].
#[must_use]
pub fn hit_test_forms(layout: &HudLayout, forms: &[&FormDef], x: f64, y: f64) -> Option<FormHit> {
    if layout.screen_w <= 0.0 || layout.screen_h <= 0.0 || !x.is_finite() || !y.is_finite() {
        return None;
    }
    for form in forms.iter().rev() {
        let Some(panel) = resolve_form_rect(layout, &form.rect) else {
            continue;
        };
        if !panel.contains(x, y) {
            continue;
        }
        for element in form.elements.iter().rev() {
            if !element.interactive {
                continue;
            }
            let Some(rect) = resolve_element_rect(panel, layout, &element.rect) else {
                continue;
            };
            if rect.contains(x, y) {
                return Some(FormHit::Element {
                    form_id: form.id.clone(),
                    element: element.id.clone(),
                });
            }
        }
        return Some(FormHit::Panel);
    }
    None
}

/// Malla 2D de los formularios abiertos de mods (ola A4): panel oscuro con
/// borde, título y un rect por elemento (color de fondo, borde si es
/// interactivo y texto centrado). Pantalla desconocida → malla vacía.
#[must_use]
pub fn build_forms_overlay(layout: &HudLayout, forms: &[&FormDef]) -> HudMesh {
    let mut mesh = HudMesh::default();
    if layout.screen_w <= 0.0 || layout.screen_h <= 0.0 {
        return mesh;
    }
    const PANEL_BG: [f32; 4] = [0.05, 0.06, 0.10, 0.80];
    const PANEL_BORDER: [f32; 4] = [0.72, 0.76, 0.86, 0.90];
    const TITLE_COLOR: [f32; 4] = [0.98, 0.98, 1.0, 0.98];
    const INTERACTIVE_BORDER: [f32; 4] = [1.0, 1.0, 1.0, 0.35];
    let screen_border = (layout.screen_w.min(layout.screen_h) * 0.004).clamp(1.0, 6.0);
    for form in forms {
        let Some(panel) = resolve_form_rect(layout, &form.rect) else {
            continue;
        };
        push_quad(
            &mut mesh, panel.x, panel.y, panel.w, panel.h, PANEL_BG, layout,
        );
        push_quad(
            &mut mesh,
            panel.x,
            panel.y,
            panel.w,
            screen_border,
            PANEL_BORDER,
            layout,
        );
        push_quad(
            &mut mesh,
            panel.x,
            panel.y + panel.h - screen_border,
            panel.w,
            screen_border,
            PANEL_BORDER,
            layout,
        );
        push_quad(
            &mut mesh,
            panel.x,
            panel.y,
            screen_border,
            panel.h,
            PANEL_BORDER,
            layout,
        );
        push_quad(
            &mut mesh,
            panel.x + panel.w - screen_border,
            panel.y,
            screen_border,
            panel.h,
            PANEL_BORDER,
            layout,
        );
        for element in &form.elements {
            let Some(rect) = resolve_element_rect(panel, layout, &element.rect) else {
                continue;
            };
            let bg = ui_color(element.bg_color);
            if bg[3] > 0.0 {
                push_quad(&mut mesh, rect.x, rect.y, rect.w, rect.h, bg, layout);
                if element.interactive {
                    let edge = (rect.h.min(rect.w) * 0.06).clamp(1.0, 4.0);
                    push_quad(
                        &mut mesh,
                        rect.x,
                        rect.y,
                        rect.w,
                        edge,
                        INTERACTIVE_BORDER,
                        layout,
                    );
                    push_quad(
                        &mut mesh,
                        rect.x,
                        rect.y + rect.h - edge,
                        rect.w,
                        edge,
                        INTERACTIVE_BORDER,
                        layout,
                    );
                    push_quad(
                        &mut mesh,
                        rect.x,
                        rect.y,
                        edge,
                        rect.h,
                        INTERACTIVE_BORDER,
                        layout,
                    );
                    push_quad(
                        &mut mesh,
                        rect.x + rect.w - edge,
                        rect.y,
                        edge,
                        rect.h,
                        INTERACTIVE_BORDER,
                        layout,
                    );
                }
            }
            let text_color = ui_color(element.text_color);
            if text_color[3] > 0.0 {
                push_fitted_text(&mut mesh, &element.text, rect, text_color, layout);
            }
        }
        if !form.title.trim().is_empty() {
            let pad = (panel.w.min(panel.h) * 0.03).clamp(4.0, 24.0);
            let title_h = (panel.h * 0.10).clamp(12.0, (panel.h * 0.25).max(12.0));
            let title_rect = Rect {
                x: panel.x + pad,
                y: panel.y + pad,
                w: (panel.w - 2.0 * pad).max(0.0),
                h: title_h,
            };
            push_fitted_text(&mut mesh, &form.title, title_rect, TITLE_COLOR, layout);
        }
    }
    mesh
}

/// Parámetros de cámara para proyectar partículas al overlay 2D (misma
/// convención que `lrender::Camera`: yaw 0 mira a -Z, pitch positivo arriba).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParticleCamera {
    /// Posición de la cámara (bloques).
    pub position: [f32; 3],
    /// Yaw en grados.
    pub yaw_deg: f32,
    /// Pitch en grados.
    pub pitch_deg: f32,
    /// Campo de visión vertical en grados.
    pub fov_y_deg: f32,
    /// Relación de aspecto (ancho / alto).
    pub aspect: f32,
}

/// Proyecta un punto del mundo a px de pantalla. Devuelve `(x, y, depth)` o
/// `None` si queda detrás de la cámara, fuera del frustum (con margen) o hay
/// valores no finitos.
#[must_use]
pub fn project_to_screen(
    point: [f32; 3],
    camera: &ParticleCamera,
    screen_w: f64,
    screen_h: f64,
) -> Option<(f64, f64, f32)> {
    if screen_w <= 0.0 || screen_h <= 0.0 {
        return None;
    }
    if !point.iter().all(|value| value.is_finite())
        || !camera.position.iter().all(|value| value.is_finite())
        || !camera.yaw_deg.is_finite()
        || !camera.pitch_deg.is_finite()
        || !camera.fov_y_deg.is_finite()
        || !camera.aspect.is_finite()
        || camera.aspect <= 0.0
        || camera.fov_y_deg <= 1.0
        || camera.fov_y_deg >= 179.0
    {
        return None;
    }
    let yaw = camera.yaw_deg.to_radians();
    let pitch = camera.pitch_deg.to_radians();
    let (sin_yaw, cos_yaw) = (yaw.sin(), yaw.cos());
    let (sin_pitch, cos_pitch) = (pitch.sin(), pitch.cos());
    let forward = [-sin_yaw * cos_pitch, sin_pitch, -cos_yaw * cos_pitch];
    let right = [cos_yaw, 0.0, -sin_yaw];
    let up = [sin_yaw * sin_pitch, cos_pitch, cos_yaw * sin_pitch];
    let rel = [
        point[0] - camera.position[0],
        point[1] - camera.position[1],
        point[2] - camera.position[2],
    ];
    let depth = rel[0] * forward[0] + rel[1] * forward[1] + rel[2] * forward[2];
    if !depth.is_finite() || depth <= 0.05 {
        return None;
    }
    let view_x = rel[0] * right[0] + rel[1] * right[1] + rel[2] * right[2];
    let view_y = rel[0] * up[0] + rel[1] * up[1] + rel[2] * up[2];
    let focal = 1.0 / (camera.fov_y_deg * 0.5).to_radians().tan();
    let ndc_x = view_x * focal / (camera.aspect * depth);
    let ndc_y = view_y * focal / depth;
    if !ndc_x.is_finite() || !ndc_y.is_finite() || ndc_x.abs() > 1.25 || ndc_y.abs() > 1.25 {
        return None;
    }
    let px = (ndc_x as f64 * 0.5 + 0.5) * screen_w;
    let py = (0.5 - ndc_y as f64 * 0.5) * screen_h;
    Some((px, py, depth))
}

/// Malla 2D de las partículas vivas de mods (ola A4): un quad por partícula
/// con su color (alfa ya desvanecido por edad) y tamaño proyectado desde su
/// posición en el mundo. Sin pantalla/cámara válidas → malla vacía.
#[must_use]
pub fn build_particles_overlay(
    layout: &HudLayout,
    particles: &[LiveParticle],
    camera: &ParticleCamera,
) -> HudMesh {
    let mut mesh = HudMesh::default();
    if layout.screen_w <= 0.0 || layout.screen_h <= 0.0 {
        return mesh;
    }
    if !camera.aspect.is_finite()
        || camera.aspect <= 0.0
        || !camera.fov_y_deg.is_finite()
        || camera.fov_y_deg <= 1.0
        || camera.fov_y_deg >= 179.0
    {
        return mesh;
    }
    let focal_px = (layout.screen_h as f32 * 0.5) / (camera.fov_y_deg * 0.5).to_radians().tan();
    let max_side = (layout.screen_h as f32 * 0.5).max(1.0);
    for particle in particles {
        let Some((sx, sy, depth)) =
            project_to_screen(particle.position, camera, layout.screen_w, layout.screen_h)
        else {
            continue;
        };
        let color = clamp_color(
            particle.color[0],
            particle.color[1],
            particle.color[2],
            particle.color[3],
        );
        if color[3] <= 0.0 {
            continue;
        }
        let side = if particle.size.is_finite() && particle.size > 0.0 {
            (particle.size * focal_px / depth).clamp(1.0, max_side) as f64
        } else {
            1.0
        };
        push_quad(
            &mut mesh,
            sx - side * 0.5,
            sy - side * 0.5,
            side,
            side,
            color,
            layout,
        );
    }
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
        // Ola A4: ASCII imprimible completo (formularios/partículas).
        for code in 0x20u8..=0x7E {
            let c = code as char;
            let rows = glyph(c).unwrap_or_else(|| panic!("falta glifo ASCII {c:?}"));
            assert!(rows.iter().all(|row| *row <= 0b11111), "glifo {c:?}");
        }
        assert_ne!(glyph('Z'), glyph(' '), "Z ya tiene glifo propio");
        // Acentos españoles plegados a la letra base.
        assert_eq!(glyph('á'), glyph('a'));
        assert_eq!(glyph('é'), glyph('E'));
        assert_eq!(glyph('ñ'), glyph('n'));
        assert_eq!(glyph('Ñ'), glyph('N'));
        assert_eq!(glyph('ü'), glyph('u'));
        assert_eq!(glyph('ç'), glyph('c'));
        // Fuera del conjunto: sin glifo (hueco, sin pánico).
        assert!(glyph('€').is_none());
        assert!(glyph('☃').is_none());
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

    fn sample_form() -> lmods::api::FormDef {
        use lmods::api::{
            FormDef, FormId, UiColor, UiElementDef, UiElementId, UiElementType, UiRect,
        };
        let element = |id: &str, element_type, interactive, bg_alpha| UiElementDef {
            id: UiElementId(id.into()),
            element_type,
            rect: UiRect {
                x: 0.1,
                y: if interactive { 0.1 } else { 0.3 },
                width: 0.5,
                height: if interactive { 0.15 } else { 0.1 },
                relative: true,
            },
            text: if interactive { "Aceptar" } else { "Info" }.into(),
            texture: None,
            bg_color: UiColor {
                r: 0.2,
                g: 0.4,
                b: 0.3,
                a: bg_alpha,
            },
            text_color: UiColor {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 1.0,
            },
            interactive,
            initial_value: 0.0,
            min_value: 0.0,
            max_value: 1.0,
            tooltip: None,
        };
        FormDef {
            id: FormId("menu".into()),
            title: "Menú".into(),
            rect: UiRect {
                x: 0.25,
                y: 0.2,
                width: 0.5,
                height: 0.6,
                relative: true,
            },
            elements: vec![
                element("ok", UiElementType::Button, true, 1.0),
                element("label", UiElementType::Text, false, 0.0),
            ],
            modal: false,
            closable: true,
        }
    }

    #[test]
    fn build_forms_overlay_draws_panel_elements_and_title() {
        let l = HudLayout::new(W, H);
        let form = sample_form();
        let forms = [&form];
        let mesh = build_forms_overlay(&l, &forms);
        // Panel (4 quads) + borde de 4 quads + elemento botón (fondo + 4
        // bordes) + por lo menos el texto del título/botón/label.
        assert!(
            mesh.vertices.len() > 8 * 4,
            "vértices: {}",
            mesh.vertices.len()
        );
        assert!(!mesh.indices.is_empty());
        assert!(
            mesh.vertices
                .iter()
                .all(|v| v.pos[0].is_finite() && v.pos[1].is_finite()),
            "vértices finitos"
        );
        assert!(mesh.vertices.iter().all(|v| v
            .color
            .iter()
            .all(|c| c.is_finite() && (0.0..=1.0).contains(c))));
        // Pantalla desconocida: vacío.
        let empty = HudLayout::new(0.0, 0.0);
        assert!(build_forms_overlay(&empty, &forms).vertices.is_empty());
    }

    #[test]
    fn hit_test_forms_distinguishes_element_panel_and_outside() {
        let l = HudLayout::new(W, H);
        let form = sample_form();
        let forms = [&form];
        // Panel: x 585..1755, y 216..864. Botón "ok": x 702..1287,
        // y 280.8..378. Label no interactivo: y 410.4..475.2.
        match hit_test_forms(&l, &forms, 800.0, 300.0) {
            Some(FormHit::Element { form_id, element }) => {
                assert_eq!(form_id.0, "menu");
                assert_eq!(element.0, "ok");
            }
            other => panic!("esperaba Element(ok), fue {other:?}"),
        }
        assert_eq!(
            hit_test_forms(&l, &forms, 800.0, 430.0),
            Some(FormHit::Panel)
        );
        assert_eq!(hit_test_forms(&l, &forms, 10.0, 10.0), None);
        // El formulario más reciente (dibujado encima) tiene prioridad.
        let mut top = sample_form();
        top.id = lmods::api::FormId("top".into());
        top.elements[0].id = lmods::api::UiElementId("top_ok".into());
        let forms = [&form, &top];
        match hit_test_forms(&l, &forms, 800.0, 300.0) {
            Some(FormHit::Element { form_id, .. }) => assert_eq!(form_id.0, "top"),
            other => panic!("esperaba el form de encima, fue {other:?}"),
        }
    }

    #[test]
    fn particle_projection_centers_point_in_front_and_rejects_behind() {
        let camera = ParticleCamera {
            position: [0.0, 0.0, 0.0],
            yaw_deg: 0.0,
            pitch_deg: 0.0,
            fov_y_deg: 72.0,
            aspect: (W / H) as f32,
        };
        let (x, y, depth) = project_to_screen([0.0, 0.0, -10.0], &camera, W, H).expect("visible");
        assert!((x - W / 2.0).abs() < 1e-6, "x centrado: {x}");
        assert!((y - H / 2.0).abs() < 1e-6, "y centrado: {y}");
        assert!((depth - 10.0).abs() < 1e-5);
        // Detrás de la cámara: no se proyecta.
        assert!(project_to_screen([0.0, 0.0, 10.0], &camera, W, H).is_none());
        // Arriba (+Y) → mitad superior de la pantalla (y menor).
        let (_, up_y, _) = project_to_screen([0.0, 2.0, -10.0], &camera, W, H).expect("visible");
        assert!(up_y < H / 2.0, "arriba en pantalla: {up_y}");
        // Derecha (+X) → mitad derecha.
        let (right_x, _, _) = project_to_screen([2.0, 0.0, -10.0], &camera, W, H).expect("visible");
        assert!(right_x > W / 2.0, "derecha en pantalla: {right_x}");
    }

    #[test]
    fn build_particles_overlay_draws_visible_particles_only() {
        let l = HudLayout::new(W, H);
        let camera = ParticleCamera {
            position: [0.0, 0.0, 0.0],
            yaw_deg: 0.0,
            pitch_deg: 0.0,
            fov_y_deg: 72.0,
            aspect: (W / H) as f32,
        };
        let particle = |z: f32, alpha: f32| lmods::visual::LiveParticle {
            emitter: lmods::api::EmitterId(0),
            position: [0.0, 0.0, z],
            color: [1.0, 0.5, 0.25, alpha],
            size: 0.5,
            age: 0.0,
            life: 1.0,
        };
        let particles = [
            particle(-10.0, 1.0),
            particle(10.0, 1.0),
            particle(-5.0, 0.0),
        ];
        let mesh = build_particles_overlay(&l, &particles, &camera);
        // Solo la primera es visible y opaca: 1 quad = 4 vértices, 6 índices.
        assert_eq!(mesh.vertices.len(), 4);
        assert_eq!(mesh.indices, vec![0, 1, 2, 0, 2, 3]);
        assert_eq!(mesh.vertices[0].color, [1.0, 0.5, 0.25, 1.0]);
    }

    #[test]
    fn append_mesh_reindexes_and_skips_empty() {
        let l = HudLayout::new(W, H);
        let mut dst = build_particles_overlay(
            &l,
            &[lmods::visual::LiveParticle {
                emitter: lmods::api::EmitterId(0),
                position: [0.0, 0.0, -10.0],
                color: [1.0, 1.0, 1.0, 1.0],
                size: 1.0,
                age: 0.0,
                life: 1.0,
            }],
            &ParticleCamera {
                position: [0.0, 0.0, 0.0],
                yaw_deg: 0.0,
                pitch_deg: 0.0,
                fov_y_deg: 72.0,
                aspect: (W / H) as f32,
            },
        );
        assert_eq!(dst.vertices.len(), 4);
        append_mesh(&mut dst, HudMesh::default());
        assert_eq!(dst.vertices.len(), 4);
        let mut src = HudMesh::default();
        push_quad(&mut src, 0.0, 0.0, 10.0, 10.0, [1.0; 4], &l);
        append_mesh(&mut dst, src);
        assert_eq!(dst.vertices.len(), 8);
        assert_eq!(dst.indices, vec![0, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7]);
    }
}
