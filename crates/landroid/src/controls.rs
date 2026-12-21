//! Máquina de estados de los controles táctiles — LÓGICA PURA (testeable en
//! host, sin winit ni GPU).
//!
//! # Mapeo elegido (propuesta Minecraft-mobile, documentada en el README)
//!
//! La pantalla se divide en dos mitades por el ancho **en el instante del
//! toque** (`TouchZone`), CON prioridad a los botones visibles del HUD (fase
//! 7a — petición del Gate 3 del propietario: controles invisibles e
//! indescubribles):
//!
//! * **Botones del HUD (ROMPER/PONER, abajo-derecha)**: un toque que nace
//!   dentro de su rect ([`crate::hud::HudLayout`]) lo pisa: no mira, no mueve
//!   y no cava por tap. Al soltarlo DENTRO se encola [`TapAction::Dig`] /
//!   [`TapAction::Place`] (el frontend los resuelve con raycast, igual que los
//!   gestos). Estado pisado: [`TouchControls::button_pressed`] (feedback
//!   visual del HUD).
//! * **Mitad izquierda = zona de movimiento (`Move`)**: joystick virtual
//!   (AHORA VISIBLE: [`TouchControls::joystick_visual`] aporta base + knob al
//!   HUD). El punto inicial del dedo es el ancla; el desplazamiento se
//!   normaliza por el radio del joystick del layout (proporcional a la
//!   pantalla) y se clampa al disco unitario. El eje alimenta
//!   [`TouchControls::move_axis`] como `(adelante, strafe)` en `[-1, 1]`
//!   (orden corregido en el Gate 3: antes venía invertido). El frontend
//!   proyecta el eje en el plano horizontal de la cámara y simula al jugador
//!   con `lphys` (gravedad, colisión y daño por caída).
//! * **Mitad derecha = zona de mirada (`Look`)**: swipe. Cada evento
//!   `Moved` acumula delta de yaw/pitch en grados en
//!   [`TouchControls::take_look_delta`] (se consume cada frame). Convención de
//!   signos: arrastrar a la derecha gira la cámara a la derecha (yaw
//!   disminuye, porque el yaw positivo de [`lrender::Camera`] gira hacia la
//!   izquierda); arrastrar hacia arriba levanta la mirada (pitch aumenta).
//! * **Tap en la zona de mirada** (se suelta con movimiento total <
//!   [`TAP_SLOP_PX`] y duración < [`TAP_MAX_DURATION_MS`]): **cavar** el
//!   bloque objetivo (el frontend lo resuelve con raycast DDA +
//!   `send_edit(pos, "air")`). Complementa al botón ROMPER (gesto rápido para
//!   quien ya lo conoce).
//! * **Segundo dedo que aterriza en la zona de mirada** mientras ya hay otro
//!   toque de mirada activo: **colocar** (el frontend lo resuelve con raycast
//!   + cara adyacente). El segundo dedo queda "consumido": no controla la
//!   mirada mientras esté activo. Complementa al botón PONER.
//!
//! Todo el estado es propio de este módulo: el frontend solo le alimenta
//! eventos de toque con coordenadas físicas y consume los resultados. El
//! tiempo lo aporta el llamador (`now_ms`), así el módulo no depende del
//! reloj del sistema y es determinista en tests.

use std::collections::BTreeMap;

use crate::hud::{HudButton, HudLayout, JoystickVisual};

/// Movimiento máximo (px) para que un toque de la zona de mirada cuente como
/// tap (cavar) al soltarse.
pub const TAP_SLOP_PX: f64 = 14.0;

/// Duración máxima (ms) de un toque para contar como tap.
pub const TAP_MAX_DURATION_MS: u128 = 350;

/// Sensibilidad de la mirada: grados de yaw/pitch por píxel de swipe.
pub const LOOK_SENSITIVITY_DEG_PER_PX: f32 = 0.22;

/// Radio muerto del joystick: fracción (0..1) del radio del joystick por
/// debajo de la cual el eje se devuelve como [0, 0]. Evita el "tembleque"
/// del personaje cuando el dedo está quieto pero hay ruido táctil o el
/// dedo no vuelve exactamente al ancla al soltar.
pub const JOYSTICK_DEAD_ZONE: f32 = 0.15;

/// Velocidad de movimiento por defecto (bloques/segundo) del ajuste
/// `controls.toml`. Se conserva en el formato por compatibilidad; la
/// velocidad efectiva del jugador la fija `lphys`/`SetPhysics`.
pub const DEFAULT_MOVE_SPEED: f32 = 8.0;

/// Ajuste de controles configurable por datos (ola A2c): el juego por
/// defecto (o el propietario, desde `/sdcard`) lo declara en un
/// `controls.toml` junto a los mods; los valores por defecto son las
/// constantes históricas de este módulo, así que un fichero ausente o
/// parcial deja los controles EXACTAMENTE como hasta ahora.
///
/// Campos: sensibilidad de mirada, slop y duración máxima de tap (los aplica
/// [`TouchControls::apply_config`]) y `move_speed` (se conserva por
/// compatibilidad; la velocidad efectiva del jugador la fija `lphys`). La
/// geometría de botones/joystick del HUD no es configurable.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ControlsConfig {
    /// Velocidad en bloques/segundo (se conserva por compatibilidad; la
    /// velocidad efectiva del jugador la fija `lphys`/`SetPhysics`).
    #[serde(default = "default_move_speed")]
    pub move_speed: f32,
    /// Grados de yaw/pitch por píxel de swipe (mirada).
    #[serde(default = "default_look_sensitivity")]
    pub look_sensitivity_deg_per_px: f32,
    /// Movimiento máximo (px) para que un toque cuente como tap (cavar).
    #[serde(default = "default_tap_slop")]
    pub tap_slop_px: f64,
    /// Duración máxima (ms) de un toque para contar como tap.
    #[serde(default = "default_tap_max_duration")]
    pub tap_max_duration_ms: u128,
}

fn default_move_speed() -> f32 {
    DEFAULT_MOVE_SPEED
}

fn default_look_sensitivity() -> f32 {
    LOOK_SENSITIVITY_DEG_PER_PX
}

fn default_tap_slop() -> f64 {
    TAP_SLOP_PX
}

fn default_tap_max_duration() -> u128 {
    TAP_MAX_DURATION_MS
}

impl Default for ControlsConfig {
    /// Config histórica: las constantes de este módulo (comportamiento
    /// idéntico al de la fase 7b).
    fn default() -> Self {
        Self {
            move_speed: DEFAULT_MOVE_SPEED,
            look_sensitivity_deg_per_px: LOOK_SENSITIVITY_DEG_PER_PX,
            tap_slop_px: TAP_SLOP_PX,
            tap_max_duration_ms: TAP_MAX_DURATION_MS,
        }
    }
}

impl ControlsConfig {
    /// Parsea desde texto TOML (fichero parcial válido: los campos ausentes
    /// toman su default).
    ///
    /// # Errors
    ///
    /// [`toml::de::Error`] si el texto no es TOML válido o un campo tiene un
    /// tipo equivocado.
    pub fn from_toml_str(text: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(text)
    }

    /// Serializa a TOML (espejo de [`ControlsConfig::from_toml_str`]; útil
    /// para el juego por defecto que genera la config desde datos).
    ///
    /// # Panics
    ///
    /// Nunca: `toml::ser` sobre este struct (campos primitivos con default)
    /// no puede fallar; se loguea y devuelve la entrada vacía si algún día
    /// cambiara (defensa en profundidad, sin pánico en ruta de usuario).
    #[must_use]
    pub fn to_toml_string(&self) -> String {
        toml::to_string(self).unwrap_or_default()
    }

    /// Carga la config desde `path`: fichero ausente → defaults SIN error;
    /// TOML inválido → defaults + el mensaje de error (el llamador lo
    /// loguea: el arranque jamás falla por la config de controles).
    #[must_use]
    pub fn load_or_default(path: &std::path::Path) -> (Self, Option<String>) {
        match std::fs::read_to_string(path) {
            Ok(text) => match Self::from_toml_str(&text) {
                Ok(config) => (config, None),
                Err(err) => (
                    Self::default(),
                    Some(format!(
                        "controls.toml inválido ({err}); se usan los defaults"
                    )),
                ),
            },
            Err(_) => (Self::default(), None),
        }
    }
}

/// Zona de la pantalla donde nació un toque.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TouchZone {
    /// Mitad izquierda: joystick virtual de movimiento.
    Move,
    /// Mitad derecha: swipe de mirada + tap para cavar.
    Look,
}

/// Acción discreta encolada por una máquina de estados (el frontend la drena
/// y la resuelve contra el mundo: raycast + edición por red).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TapAction {
    /// Tap simple en la zona de mirada: cavar el bloque objetivo.
    Dig,
    /// Segundo dedo en la zona de mirada: colocar un bloque en la cara
    /// adyacente del objetivo.
    Place,
}

/// Estado de un toque activo.
#[derive(Clone, Copy, Debug)]
struct TrackedTouch {
    zone: TouchZone,
    /// Punto de partida (ancla del joystick / origen del swipe).
    anchor: (f64, f64),
    /// Última posición recibida (para deltas por evento).
    last: (f64, f64),
    /// Instante de inicio (ms, aportado por el llamador).
    started_ms: u128,
    /// Máximo desplazamiento total desde el ancla (detección de tap).
    max_move: f64,
    /// Un toque de mirada "consumido" (segundo dedo = colocar) no controla la
    /// mirada ni cuenta como tap.
    consumed: bool,
    /// Toque de botón del HUD (ROMPER/PONER): no mira, no mueve, no cava por
    /// tap; la acción se encola al soltarlo DENTRO de su botón (fase 7a —
    /// botones visibles, petición del Gate 3 del propietario).
    button: Option<HudButton>,
}

/// Máquina de estados de los controles táctiles.
///
/// Flujo de uso (el frontend de Android lo hace desde `WindowEvent::Touch`):
///
/// 1. [`TouchControls::set_screen_size`] al crear/redimensionar la ventana.
/// 2. [`TouchControls::on_start`] / [`TouchControls::on_move`] /
///    [`TouchControls::on_end`] por cada evento de toque (con
///    `now_ms` monotónico).
/// 3. Cada frame: [`TouchControls::take_look_delta`] y
///    [`TouchControls::take_actions`] para consumir la mirada acumulada y las
///    acciones pendientes; [`TouchControls::move_axis`] para la velocidad de
///    vuelo.
/// 4. [`TouchControls::cancel_all`] al suspender la app (mueren los toques).
#[derive(Clone, Debug)]
pub struct TouchControls {
    /// Toques activos por id (BTreeMap: iteración determinista en tests).
    touches: BTreeMap<u64, TrackedTouch>,
    screen_width: f64,
    screen_height: f64,
    /// Delta de mirada acumulado desde el último `take_look_delta`, en grados
    /// `(yaw, pitch)`.
    look_delta_deg: [f32; 2],
    /// Eje de movimiento vivo `(adelante, strafe)` en `[-1, 1]`.
    move_axis: [f32; 2],
    /// Acciones de tap encoladas (se drenan con `take_actions`).
    pending: Vec<TapAction>,
    /// Posición final (px físicos) de cada acción de `pending`, en el mismo
    /// orden (ola A4: hit-test de formularios de mods sobre el tap). `None`
    /// para acciones sin coordenada asociada.
    pending_tap_positions: Vec<Option<(f64, f64)>>,
    /// Geometría del HUD visible (botones + joystick) para el tamaño de
    /// pantalla actual (fase 7a): hit-test de botones en `on_start`/`on_end`
    /// y visualización en el frontend.
    layout: HudLayout,
    /// Ajuste por datos (ola A2c): sensibilidad de mirada, slop y duración
    /// máxima de tap. Defaults = constantes del módulo; el frontend los
    /// fija con [`TouchControls::apply_config`] al cargar `controls.toml`.
    look_sensitivity_deg_per_px: f32,
    tap_slop_px: f64,
    tap_max_duration_ms: u128,
}

impl Default for TouchControls {
    /// Controles sin pantalla conocida (0×0): todo toque cae en la zona de
    /// mirada (el frontend fija el tamaño real en `Resumed`/`Resized`).
    fn default() -> Self {
        Self::new()
    }
}

impl TouchControls {
    /// Controles nuevos, sin toques activos.
    #[must_use]
    pub fn new() -> Self {
        Self {
            touches: BTreeMap::new(),
            screen_width: 0.0,
            screen_height: 0.0,
            look_delta_deg: [0.0; 2],
            move_axis: [0.0; 2],
            pending: Vec::new(),
            pending_tap_positions: Vec::new(),
            layout: HudLayout::new(0.0, 0.0),
            look_sensitivity_deg_per_px: LOOK_SENSITIVITY_DEG_PER_PX,
            tap_slop_px: TAP_SLOP_PX,
            tap_max_duration_ms: TAP_MAX_DURATION_MS,
        }
    }

    /// Aplica el ajuste por datos (ola A2c): sensibilidad de mirada, slop y
    /// duración máxima de tap. `move_speed` se conserva por compatibilidad
    /// (la velocidad efectiva la fija `lphys`); la geometría del HUD no es
    /// configurable. Sanitización: valores no finitos o
    /// negativos se ignoran (se conserva el anterior) — un `controls.toml`
    /// roto no puede dejar los controles inutilizables.
    pub fn apply_config(&mut self, config: &ControlsConfig) {
        if config.look_sensitivity_deg_per_px.is_finite()
            && config.look_sensitivity_deg_per_px > 0.0
        {
            self.look_sensitivity_deg_per_px = config.look_sensitivity_deg_per_px;
        }
        if config.tap_slop_px.is_finite() && config.tap_slop_px >= 0.0 {
            self.tap_slop_px = config.tap_slop_px;
        }
        self.tap_max_duration_ms = config.tap_max_duration_ms;
    }

    /// Fija el tamaño de pantalla (píxeles físicos) usado para dividir las
    /// zonas de toque y para la geometría del HUD. Con ancho ≤ 0, todo toque
    /// cae en [`TouchZone::Look`] y el HUD no se dibuja.
    pub fn set_screen_size(&mut self, width: f64, height: f64) {
        self.screen_width = if width.is_finite() {
            width.max(0.0)
        } else {
            0.0
        };
        self.screen_height = if height.is_finite() {
            height.max(0.0)
        } else {
            0.0
        };
        self.layout = HudLayout::new(self.screen_width, self.screen_height);
    }

    /// Geometría del HUD del tamaño de pantalla actual (botones + joystick).
    #[must_use]
    pub fn hud_layout(&self) -> &HudLayout {
        &self.layout
    }

    /// ¿Qué botón del HUD (si hay) contiene el punto `(x, y)`? (hit-test de
    /// `on_start`: un toque que nace en un botón lo pisa —no mira ni cava—).
    #[must_use]
    pub fn button_at(&self, x: f64, y: f64) -> Option<HudButton> {
        self.layout.button_at(x, y)
    }

    /// Estado de los botones del HUD pisados: `[break, place]` (true mientras
    /// hay un toque activo sobre el botón). Lo consume el frontend para el
    /// feedback visual del HUD.
    #[must_use]
    pub fn button_pressed(&self) -> [bool; 2] {
        let mut pressed = [false, false];
        for touch in self.touches.values() {
            if let Some(button) = touch.button {
                let idx = match button {
                    HudButton::Break => 0,
                    HudButton::Place => 1,
                };
                pressed[idx] = true;
            }
        }
        pressed
    }

    /// Estado visual del joystick activo (toque de movimiento más viejo):
    /// centro = ancla, knob = dedo clamped al disco de [`JOYSTICK_RADIUS_PX`].
    /// `None` si no hay toque de movimiento (el frontend dibuja el joystick de
    /// reposo: [`crate::hud::HudLayout::home_joystick`]).
    #[must_use]
    pub fn joystick_visual(&self) -> Option<JoystickVisual> {
        let oldest = self
            .touches
            .iter()
            .filter(|(_, t)| t.zone == TouchZone::Move && t.button.is_none())
            .min_by_key(|&(id, _)| id)
            .map(|(_, t)| *t)?;
        let radius = self.layout.joystick_radius;
        let dx = oldest.last.0 - oldest.anchor.0;
        let dy = oldest.last.1 - oldest.anchor.1;
        let length = (dx * dx + dy * dy).sqrt();
        let (kx, ky) = if length > radius && length > 0.0 {
            (
                oldest.anchor.0 + dx * radius / length,
                oldest.anchor.1 + dy * radius / length,
            )
        } else {
            oldest.last
        };
        Some(JoystickVisual {
            center: oldest.anchor,
            knob: (kx, ky),
            radius,
            active: true,
        })
    }

    /// Ancho de pantalla conocido (px físicos).
    #[must_use]
    pub fn screen_width(&self) -> f64 {
        self.screen_width
    }

    /// Alto de pantalla conocido (px físicos).
    #[must_use]
    pub fn screen_height(&self) -> f64 {
        self.screen_height
    }

    /// ¿Hay algún toque activo?
    #[must_use]
    pub fn active_touches(&self) -> usize {
        self.touches.len()
    }

    /// Registra el inicio del toque `id` en `(x, y)` (px físicos) al instante
    /// `now_ms`.
    ///
    /// * **Botón del HUD** (ROMPER/PONER, fase 7a): el toque lo pisa —no es
    ///   mirada, ni movimiento, ni tap—; la acción se encola al soltarlo
    ///   dentro de su botón ([`TouchControls::on_end`]).
    /// * Mitad izquierda de la pantalla → [`TouchZone::Move`] (nuevo ancla de
    ///   joystick).
    /// * Mitad derecha → [`TouchZone::Look`]; si ya hay otro toque de mirada
    ///   activo no consumido, el nuevo dedo encola [`TapAction::Place`] y
    ///   queda consumido (no mira ni cava).
    pub fn on_start(&mut self, id: u64, x: f64, y: f64, now_ms: u128) {
        if let Some(button) = self.layout.button_at(x, y) {
            self.touches.insert(
                id,
                TrackedTouch {
                    // zone irrelevante para un toque de botón: `button` manda.
                    zone: TouchZone::Look,
                    anchor: (x, y),
                    last: (x, y),
                    started_ms: now_ms,
                    max_move: 0.0,
                    consumed: false,
                    button: Some(button),
                },
            );
            return;
        }
        let zone = self.zone_of(x);
        let consumed = zone == TouchZone::Look && self.has_active_look();
        if consumed {
            self.pending.push(TapAction::Place);
            self.pending_tap_positions.push(Some((x, y)));
        }
        self.touches.insert(
            id,
            TrackedTouch {
                zone,
                anchor: (x, y),
                last: (x, y),
                started_ms: now_ms,
                max_move: 0.0,
                consumed,
                button: None,
            },
        );
        if zone == TouchZone::Move {
            self.recompute_move_axis();
        }
    }

    /// Procesa el desplazamiento del toque `id` a `(x, y)` (px físicos).
    ///
    /// * Toque de movimiento: actualiza [`TouchControls::move_axis`] desde el
    ///   ancla (normalizado y clamped al disco unitario).
    /// * Toque de mirada no consumido: acumula el delta del evento en grados
    ///   en [`TouchControls::look_delta_deg`] y actualiza `max_move` (para la
    ///   detección de tap al soltar).
    ///
    /// Un toque desconocido es un no-op.
    pub fn on_move(&mut self, id: u64, x: f64, y: f64) {
        let Some(touch) = self.touches.get_mut(&id) else {
            return;
        };
        let dx = x - touch.last.0;
        let dy = y - touch.last.1;
        touch.last = (x, y);
        let from_anchor = distance_from_anchor(touch, x, y);
        touch.max_move = touch.max_move.max(from_anchor);
        match touch.zone {
            TouchZone::Move => {
                let radius = self.layout.joystick_radius;
                let axis = joystick_axis(touch.anchor, (x, y), radius);
                self.move_axis = axis;
            }
            // Toque de botón del HUD: solo actualiza `last` (check de
            // "soltar dentro" en on_end); ni mira ni cava.
            TouchZone::Look if touch.button.is_some() => {}
            TouchZone::Look if !touch.consumed => {
                // Arrastrar a la derecha → girar a la derecha (yaw
                // disminuye: el yaw positivo de lrender gira a la izquierda);
                // arrastrar arriba → levantar la mirada (pitch aumenta).
                // La sensibilidad es configurable por datos (ola A2c).
                self.look_delta_deg[0] -= (dx as f32) * self.look_sensitivity_deg_per_px;
                self.look_delta_deg[1] -= (dy as f32) * self.look_sensitivity_deg_per_px;
            }
            TouchZone::Look => {} // consumido: ignora el desplazamiento
        }
    }

    /// Registra el fin (o la cancelación) del toque `id`.
    ///
    /// * Toque de **botón del HUD**: encola [`TapAction::Dig`] (ROMPER) o
    ///   [`TapAction::Place`] (PONER) SOLO si se suelta dentro del mismo
    ///   botón (on_end no trae coordenadas: se usa la última posición).
    /// * Toque de mirada no consumido que se soltó con movimiento total <
    ///   [`TAP_SLOP_PX`] y duración < [`TAP_MAX_DURATION_MS`]: encola
    ///   [`TapAction::Dig`].
    ///
    /// Al irse el último toque de movimiento, el eje vuelve a cero.
    pub fn on_end(&mut self, id: u64, now_ms: u128) {
        let Some(touch) = self.touches.remove(&id) else {
            return;
        };
        if let Some(button) = touch.button {
            let rect = self.layout.button_rect(button);
            if rect.contains(touch.last.0, touch.last.1) {
                self.pending.push(match button {
                    HudButton::Break => TapAction::Dig,
                    HudButton::Place => TapAction::Place,
                });
                self.pending_tap_positions
                    .push(Some((touch.last.0, touch.last.1)));
            }
            return;
        }
        // Slop y duración máxima configurables por datos (ola A2c).
        let is_tap = touch.zone == TouchZone::Look
            && !touch.consumed
            && touch.max_move < self.tap_slop_px
            && now_ms.saturating_sub(touch.started_ms) < self.tap_max_duration_ms;
        if is_tap {
            self.pending.push(TapAction::Dig);
            self.pending_tap_positions
                .push(Some((touch.last.0, touch.last.1)));
        }
        if touch.zone == TouchZone::Move {
            self.recompute_move_axis();
        }
    }

    /// Cancela todos los toques activos (suspensión de la app): el eje de
    /// movimiento vuelve a cero; la mirada acumulada y las acciones pendientes
    /// se conservan (el frontend las consume o las descarta).
    pub fn cancel_all(&mut self) {
        self.touches.clear();
        self.move_axis = [0.0; 2];
    }

    /// Eje de movimiento vivo `(adelante, strafe)` en `[-1, 1]` (joystick de
    /// la mitad izquierda).
    #[must_use]
    pub fn move_axis(&self) -> [f32; 2] {
        self.move_axis
    }

    /// Consume y devuelve el delta de mirada acumulado `(yaw, pitch)` en
    /// grados desde la última llamada.
    pub fn take_look_delta(&mut self) -> [f32; 2] {
        std::mem::take(&mut self.look_delta_deg)
    }

    /// Consume y devuelve las acciones de tap encoladas (en orden).
    pub fn take_actions(&mut self) -> Vec<TapAction> {
        self.pending_tap_positions.clear();
        std::mem::take(&mut self.pending)
    }

    /// Consume y devuelve las acciones de tap encoladas junto a la posición
    /// final del toque en px físicos (ola A4: hit-test de formularios de
    /// mods en el frontend). Mismo orden que [`TouchControls::take_actions`].
    pub fn take_action_hits(&mut self) -> Vec<(TapAction, Option<(f64, f64)>)> {
        let positions = std::mem::take(&mut self.pending_tap_positions);
        std::mem::take(&mut self.pending)
            .into_iter()
            .enumerate()
            .map(|(index, action)| (action, positions.get(index).copied().flatten()))
            .collect()
    }

    /// Zona de la pantalla a la que pertenece una abscisa `x` (px físicos).
    #[must_use]
    pub fn zone_of(&self, x: f64) -> TouchZone {
        if self.screen_width > 0.0 && x < self.screen_width / 2.0 {
            TouchZone::Move
        } else {
            TouchZone::Look
        }
    }

    /// ¿Hay un toque de mirada activo no consumido? (regla del segundo dedo
    /// = colocar).
    fn has_active_look(&self) -> bool {
        self.touches
            .values()
            .any(|t| t.zone == TouchZone::Look && !t.consumed)
    }

    /// Recalcula el eje de movimiento desde el toque de movimiento más viejo
    /// activo (cero si no queda ninguno).
    fn recompute_move_axis(&mut self) {
        let radius = self.layout.joystick_radius;
        let oldest = self
            .touches
            .iter()
            .filter(|(_, t)| t.zone == TouchZone::Move)
            .min_by_key(|&(id, _)| id);
        self.move_axis = match oldest {
            Some((_, touch)) => joystick_axis(touch.anchor, touch.last, radius),
            None => [0.0; 2],
        };
    }
}

/// Distancia euclídea desde el ancla del toque a `(x, y)`.
fn distance_from_anchor(touch: &TrackedTouch, x: f64, y: f64) -> f64 {
    let dx = x - touch.anchor.0;
    let dy = y - touch.anchor.1;
    (dx * dx + dy * dy).sqrt()
}

/// Eje del joystick `(adelante, strafe)` desde el ancla hacia `(x, y)`:
/// desplazamiento normalizado por `radius` (el radio del joystick del HUD,
/// proporcional a la pantalla — [`HudLayout::joystick_radius`]) y clamped al
/// disco unitario (arriba = adelante = `+1`, derecha = strafe = `+1`).
///
/// Bug corregido (Gate 3 del propietario, 2026-12-19): la versión vieja
/// devolvía `[dx, -dy]` = `(strafe, adelante)` — INVERTIDO respecto al
/// contrato documentado de [`TouchControls::move_axis`] `(adelante, strafe)`
/// que consume `app.rs`. Empujar el joystick hacia adelante movía hacia el
/// lado y viceversa. Ahora: `[-dy, dx]` = `(adelante, strafe)` (la pantalla
/// mide `dy` hacia ABAJO, así que arriba es `dy < 0` = adelante `+1`).
fn joystick_axis(anchor: (f64, f64), pos: (f64, f64), radius: f64) -> [f32; 2] {
    let radius = if radius.is_finite() && radius > 0.0 {
        radius
    } else {
        // Pantalla desconocida (layout degenerado): radio de referencia para
        // no dividir por cero (el toque de movimiento no existe sin tamaño de
        // pantalla, pero la fn es total).
        140.0
    };
    let dx = (pos.0 - anchor.0) / radius;
    let dy = (pos.1 - anchor.1) / radius;
    // (adelante, strafe): arriba (dy < 0) = adelante (+1); derecha (dx > 0)
    // = strafe (+1). La normalización es una rotación: da igual aplicarla
    // antes o después del intercambio de ejes.
    let mut axis = [-dy as f32, dx as f32];
    let length = (axis[0] * axis[0] + axis[1] * axis[1]).sqrt();
    // Dead zone: desplazamientos muy pequeños del dedo (ruido táctil, dedo
    // quieto) no mueven al personaje.
    if length < JOYSTICK_DEAD_ZONE {
        return [0.0; 2];
    }
    if length > 1.0 {
        axis[0] /= length;
        axis[1] /= length;
    }
    axis
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: f64 = 1000.0;
    const H: f64 = 500.0;

    fn controls() -> TouchControls {
        let mut c = TouchControls::new();
        c.set_screen_size(W, H);
        c
    }

    #[test]
    fn zones_split_at_half_width() {
        let c = controls();
        assert_eq!(c.zone_of(100.0), TouchZone::Move);
        assert_eq!(c.zone_of(499.0), TouchZone::Move);
        assert_eq!(c.zone_of(500.0), TouchZone::Look);
        assert_eq!(c.zone_of(900.0), TouchZone::Look);
        // Sin tamaño conocido, todo es mirada (el frontend aún no midió).
        let bare = TouchControls::new();
        assert_eq!(bare.zone_of(0.0), TouchZone::Look);
        assert_eq!(bare.zone_of(5000.0), TouchZone::Look);
    }

    #[test]
    fn left_touch_moves_joystick_up_is_forward() {
        let mut c = controls();
        c.on_start(1, 100.0, 400.0, 0);
        // Dedo hacia arriba: adelante (+1 en el PRIMER eje — contrato
        // (adelante, strafe) de move_axis; bug del orden invertido corregido
        // en el Gate 3, 2026-12-19).
        c.on_move(1, 100.0, 260.0);
        let axis = c.move_axis();
        assert!(
            (axis[0] - 1.0).abs() < 1e-6,
            "arriba = adelante completo (eje 0): {axis:?}"
        );
        assert!((axis[1]).abs() < 1e-6, "sin componente lateral: {axis:?}");
    }

    #[test]
    fn left_touch_moves_joystick_right_is_strafe() {
        let mut c = controls();
        c.on_start(1, 100.0, 250.0, 0);
        // Dedo hacia la derecha: strafe (+1 en el SEGUNDO eje).
        c.on_move(1, 240.0, 250.0);
        let axis = c.move_axis();
        assert!(
            (axis[1] - 1.0).abs() < 1e-6,
            "derecha = strafe (eje 1): {axis:?}"
        );
        assert!((axis[0]).abs() < 1e-6, "sin componente de avance: {axis:?}");
    }

    #[test]
    fn joystick_clamps_to_unit_disc() {
        let mut c = controls();
        c.on_start(1, 100.0, 100.0, 0);
        // Desplazamiento enorme en diagonal: normalizado al disco unitario.
        c.on_move(1, 100.0 + 10_000.0, 100.0 + 10_000.0);
        let axis = c.move_axis();
        let length = (axis[0] * axis[0] + axis[1] * axis[1]).sqrt();
        assert!((length - 1.0).abs() < 1e-5, "longitud {length}");
        // Diagonal abajo-derecha: strafe +1 (eje 1), adelante -1 (eje 0:
        // abajo = atrás).
        assert!(axis[1] > 0.7, "strafe derecha: {axis:?}");
        assert!(axis[0] < -0.7, "abajo = atrás: {axis:?}");
    }

    #[test]
    fn joystick_dead_zone_returns_zero_for_small_displacement() {
        let mut c = controls();
        c.on_start(1, 100.0, 100.0, 0);
        // Desplazamiento de 5 px con radio 80 → longitud normalizada 5/80 =
        // 0.0625 < dead_zone 0.15 → eje cero (sin tembleque).
        c.on_move(1, 105.0, 100.0);
        let axis = c.move_axis();
        assert_eq!(axis, [0.0; 2], "desplazamiento dentro del dead zone");
    }

    #[test]
    fn joystick_beyond_dead_zone_returns_nonzero() {
        let mut c = controls();
        c.on_start(1, 100.0, 100.0, 0);
        // Desplazamiento de 20 px con radio 80 → 20/80 = 0.25 > 0.15 → eje
        // distinto de cero.
        c.on_move(1, 120.0, 100.0);
        let axis = c.move_axis();
        assert_ne!(axis, [0.0; 2], "desplazamiento fuera del dead zone");
    }

    #[test]
    fn move_axis_zero_when_last_move_touch_ends() {
        let mut c = controls();
        c.on_start(1, 100.0, 100.0, 0);
        c.on_move(1, 240.0, 100.0);
        assert_ne!(c.move_axis(), [0.0; 2]);
        c.on_end(1, 100);
        assert_eq!(c.move_axis(), [0.0; 2]);
        assert_eq!(c.active_touches(), 0);
    }

    #[test]
    fn right_swipe_accumulates_look_delta() {
        let mut c = controls();
        c.on_start(1, 800.0, 250.0, 0);
        c.on_move(1, 850.0, 250.0); // +50 px a la derecha
        let delta = c.take_look_delta();
        // Derecha → yaw disminuye.
        assert!(
            (delta[0] + 50.0 * LOOK_SENSITIVITY_DEG_PER_PX).abs() < 1e-4,
            "yaw: {:?}",
            delta[0]
        );
        assert!(delta[1].abs() < 1e-6, "sin pitch: {:?}", delta[1]);
        // Consumido: la siguiente lectura es cero.
        assert_eq!(c.take_look_delta(), [0.0; 2]);
    }

    #[test]
    fn swipe_up_looks_up() {
        let mut c = controls();
        c.on_start(1, 800.0, 250.0, 0);
        c.on_move(1, 800.0, 200.0); // -50 px verticalmente (hacia arriba)
        let delta = c.take_look_delta();
        assert!(
            (delta[1] - 50.0 * LOOK_SENSITIVITY_DEG_PER_PX).abs() < 1e-4,
            "arriba = pitch+: {:?}",
            delta[1]
        );
    }

    #[test]
    fn quick_release_in_look_zone_digs() {
        let mut c = controls();
        c.on_start(1, 800.0, 250.0, 1000);
        c.on_move(1, 805.0, 252.0); // movimiento < slop
        c.on_end(1, 1100); // 100 ms < duración máxima
        assert_eq!(c.take_actions(), vec![TapAction::Dig]);
        assert!(c.take_actions().is_empty());
    }

    #[test]
    fn long_press_does_not_dig() {
        let mut c = controls();
        c.on_start(1, 800.0, 250.0, 0);
        c.on_end(1, TAP_MAX_DURATION_MS + 1);
        assert!(c.take_actions().is_empty());
    }

    #[test]
    fn drag_beyond_slop_does_not_dig() {
        let mut c = controls();
        c.on_start(1, 800.0, 250.0, 0);
        c.on_move(1, 800.0 + TAP_SLOP_PX + 1.0, 250.0);
        c.on_end(1, 50);
        assert!(c.take_actions().is_empty());
    }

    #[test]
    fn second_look_finger_places_and_is_consumed() {
        let mut c = controls();
        // Primer dedo: mirada normal.
        c.on_start(1, 800.0, 250.0, 0);
        c.on_move(1, 820.0, 250.0);
        assert_eq!(c.take_actions(), vec![]);
        // Consume el delta de este primer movimiento: lo que queda abajo
        // corresponde SOLO al segundo movimiento del dedo 1 (+20 px).
        c.take_look_delta();
        // Segundo dedo en la zona de mirada: coloca y queda consumido.
        c.on_start(2, 900.0, 300.0, 10);
        assert_eq!(c.take_actions(), vec![TapAction::Place]);
        // El dedo consumido no acumula mirada...
        c.on_move(2, 950.0, 300.0);
        // ...pero el primer dedo sí (su delta sigue fluyendo).
        c.on_move(1, 840.0, 250.0);
        let delta = c.take_look_delta();
        assert!(
            (delta[0] + 20.0 * LOOK_SENSITIVITY_DEG_PER_PX).abs() < 1e-4,
            "solo el dedo 1 mira: {delta:?}"
        );
        // Soltar el dedo consumido NO cava.
        c.on_end(2, 20);
        assert!(c.take_actions().is_empty());
        // Y con el dedo 1 STILL activo, un tercer dedo también coloca.
        c.on_start(3, 700.0, 300.0, 30);
        assert_eq!(c.take_actions(), vec![TapAction::Place]);
    }

    #[test]
    fn move_touch_does_not_queue_actions() {
        let mut c = controls();
        // Tap en la zona de MOVEMENT: no es tap de cavar.
        c.on_start(1, 100.0, 250.0, 0);
        c.on_end(1, 50);
        assert!(c.take_actions().is_empty());
    }

    #[test]
    fn unknown_touch_ids_are_noops() {
        let mut c = controls();
        c.on_move(42, 10.0, 10.0);
        c.on_end(42, 10);
        assert_eq!(c.active_touches(), 0);
        assert_eq!(c.take_look_delta(), [0.0; 2]);
        assert!(c.take_actions().is_empty());
    }

    #[test]
    fn cancel_all_resets_motion_but_keeps_pending() {
        let mut c = controls();
        c.on_start(1, 100.0, 100.0, 0);
        c.on_move(1, 200.0, 100.0);
        c.on_start(2, 800.0, 250.0, 0);
        c.on_end(2, 50); // encola Dig
        c.cancel_all();
        assert_eq!(c.move_axis(), [0.0; 2]);
        assert_eq!(c.active_touches(), 0);
        assert_eq!(c.take_actions(), vec![TapAction::Dig]);
    }

    #[test]
    fn screen_size_sanitizes_non_finite() {
        let mut c = TouchControls::new();
        c.set_screen_size(f64::NAN, f64::INFINITY);
        assert_eq!(c.screen_width(), 0.0);
        assert_eq!(c.screen_height(), 0.0);
        c.set_screen_size(-5.0, -5.0);
        assert_eq!(c.screen_width(), 0.0);
    }

    #[test]
    fn second_move_touch_takes_over_when_oldest_ends() {
        let mut c = controls();
        c.on_start(1, 100.0, 100.0, 0);
        c.on_start(2, 200.0, 100.0, 1);
        c.on_move(1, 240.0, 100.0); // dedo 1 a strafe completo (eje 1)
        assert!(c.move_axis()[1] > 0.99);
        c.on_end(1, 10);
        // El dedo 2 pasa a gobernar: sin movimiento propio → eje cero.
        assert_eq!(c.move_axis(), [0.0; 2]);
        c.on_move(2, 340.0, 100.0);
        assert!(c.move_axis()[1] > 0.99);
    }

    // --- Botones del HUD (fase 7a) ---
    // Pantalla de test 1000×500 → layout: minor 500, margen 30, botón 110,
    // radio joystick 80. place_button = (860,360)-(970,470);
    // break_button = (720,360)-(830,470).

    #[test]
    fn break_button_press_queues_dig_on_release_inside() {
        let mut c = controls();
        c.on_start(1, 775.0, 415.0, 0); // centro de ROMPER
        assert_eq!(c.button_pressed(), [true, false]);
        assert!(c.take_actions().is_empty(), "la acción es al soltar");
        c.on_end(1, 100);
        assert_eq!(c.take_actions(), vec![TapAction::Dig]);
        assert_eq!(c.button_pressed(), [false, false]);
    }

    #[test]
    fn place_button_press_queues_place_on_release_inside() {
        let mut c = controls();
        c.on_start(2, 915.0, 415.0, 0); // centro de PONER
        assert_eq!(c.button_pressed(), [false, true]);
        c.on_end(2, 100);
        assert_eq!(c.take_actions(), vec![TapAction::Place]);
    }

    #[test]
    fn button_release_outside_queues_nothing() {
        let mut c = controls();
        c.on_start(1, 775.0, 415.0, 0); // nace en ROMPER
        c.on_move(1, 400.0, 250.0); // el dedo se va (fuera del botón)
        c.on_end(1, 100);
        assert!(
            c.take_actions().is_empty(),
            "soltar fuera del botón no encola acción"
        );
    }

    #[test]
    fn button_touch_does_not_look_nor_dig_as_tap() {
        let mut c = controls();
        // Arrastre DENTRO del botón: ni mirada (no es swipe) ni tap-cavar.
        c.on_start(1, 775.0, 415.0, 0);
        c.on_move(1, 800.0, 430.0); // sigue dentro de ROMPER (720..830, 360..470)
        assert_eq!(c.take_look_delta(), [0.0; 2], "el botón no mira");
        c.on_end(1, 50); // 50ms < duración máx: NO es tap (es botón)
        assert_eq!(c.take_actions(), vec![TapAction::Dig], "acción del botón");
        // Y el mismo toque NO encola además un Dig de tap (un solo evento).
        assert!(c.take_actions().is_empty());
    }

    #[test]
    fn look_touch_next_to_buttons_still_works() {
        let mut c = controls();
        // Tap lejos de los botones (arriba-derecha): sigue cavando por tap.
        c.on_start(1, 800.0, 100.0, 0);
        c.on_end(1, 100);
        assert_eq!(c.take_actions(), vec![TapAction::Dig]);
        // Swipe lejos de los botones: sigue mirando.
        c.on_start(2, 800.0, 100.0, 0);
        c.on_move(2, 850.0, 100.0);
        assert!(c.take_look_delta()[0] != 0.0);
    }

    #[test]
    fn joystick_visual_tracks_finger_clamped_to_radius() {
        let mut c = controls();
        assert!(c.joystick_visual().is_none(), "sin toque: reposo (None)");
        // Pantalla 1000×500 → radio del layout = 80.
        c.on_start(1, 100.0, 250.0, 0); // zona Move (mitad izquierda)
        c.on_move(1, 150.0, 250.0); // +50 px (< radio 80): knob = dedo
        let vis = c.joystick_visual().expect("toque activo");
        assert_eq!(vis.center, (100.0, 250.0));
        assert_eq!(vis.knob, (150.0, 250.0));
        assert!((vis.radius - 80.0).abs() < 1e-9, "radio del layout");
        assert!(vis.active);
        // Dedo MUY lejos: el knob se clampa al disco (radio 80).
        c.on_move(1, 1000.0, 250.0);
        let vis = c.joystick_visual().expect("toque activo");
        assert_eq!(vis.knob, (180.0, 250.0), "knob clampado a center+radius");
        c.on_end(1, 10);
        assert!(c.joystick_visual().is_none());
    }

    // --- Controles por datos (ola A2c): ControlsConfig ---

    #[test]
    fn controls_config_defaults_match_the_historical_constants() {
        let config = ControlsConfig::default();
        assert_eq!(config.move_speed, DEFAULT_MOVE_SPEED);
        assert!((config.look_sensitivity_deg_per_px - LOOK_SENSITIVITY_DEG_PER_PX).abs() < 1e-9);
        assert!((config.tap_slop_px - TAP_SLOP_PX).abs() < 1e-9);
        assert_eq!(config.tap_max_duration_ms, TAP_MAX_DURATION_MS);
    }

    #[test]
    fn controls_config_parses_partial_and_full_toml() {
        // Fichero parcial: los campos ausentes toman su default.
        let partial = ControlsConfig::from_toml_str("move_speed = 12.0\n").expect("parcial");
        assert_eq!(partial.move_speed, 12.0);
        assert!((partial.look_sensitivity_deg_per_px - LOOK_SENSITIVITY_DEG_PER_PX).abs() < 1e-9);
        assert!((partial.tap_slop_px - TAP_SLOP_PX).abs() < 1e-9);
        assert_eq!(partial.tap_max_duration_ms, TAP_MAX_DURATION_MS);

        // Fichero completo + ida y vuelta por to_toml_string.
        let full = ControlsConfig {
            move_speed: 4.5,
            look_sensitivity_deg_per_px: 0.5,
            tap_slop_px: 20.0,
            tap_max_duration_ms: 500,
        };
        let text = full.to_toml_string();
        let parsed = ControlsConfig::from_toml_str(&text).expect("ida y vuelta");
        assert_eq!(parsed, full);

        // TOML inválido → error (el llamador degrada a defaults).
        assert!(ControlsConfig::from_toml_str("move_speed = \"no-numero\"\n").is_err());
    }

    #[test]
    fn controls_config_load_or_default_handles_missing_and_broken_files() {
        let dir = std::env::temp_dir().join("landroid-controls-config-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("crear dir");

        // Ausente → defaults SIN error.
        let (config, err) = ControlsConfig::load_or_default(&dir.join("no-existe.toml"));
        assert_eq!(config, ControlsConfig::default());
        assert!(err.is_none());

        // Inválido → defaults + mensaje de error (el arranque nunca falla).
        std::fs::write(dir.join("roto.toml"), "move_speed = [1, 2, 3]\n").expect("escribir");
        let (config, err) = ControlsConfig::load_or_default(&dir.join("roto.toml"));
        assert_eq!(config, ControlsConfig::default());
        assert!(err.is_some(), "el TOML roto se reporta");

        // Valid → se aplica.
        std::fs::write(dir.join("bueno.toml"), "move_speed = 3.0\n").expect("escribir");
        let (config, err) = ControlsConfig::load_or_default(&dir.join("bueno.toml"));
        assert_eq!(config.move_speed, 3.0);
        assert!(err.is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn apply_config_changes_look_and_tap_behavior() {
        // Mirada: con sensibilidad doble, el mismo swipe gira el doble.
        let mut c = controls();
        c.apply_config(&ControlsConfig {
            look_sensitivity_deg_per_px: LOOK_SENSITIVITY_DEG_PER_PX * 2.0,
            ..ControlsConfig::default()
        });
        c.set_screen_size(W, H);
        c.on_start(1, 750.0, 250.0, 0); // zona Look
        c.on_move(1, 800.0, 250.0); // +50 px de swipe
        let delta = c.take_look_delta();
        assert!(
            (delta[0].abs() - 50.0 * LOOK_SENSITIVITY_DEG_PER_PX * 2.0).abs() < 1e-3,
            "yaw con sensibilidad doble: {:?}",
            delta
        );

        // Tap: con slop 0, cualquier movimiento descalifica el tap.
        let mut c = controls();
        c.apply_config(&ControlsConfig {
            tap_slop_px: 0.0,
            ..ControlsConfig::default()
        });
        c.set_screen_size(W, H);
        c.on_start(2, 750.0, 250.0, 0);
        c.on_move(2, 751.0, 250.0); // 1 px > slop 0
        c.on_end(2, 50);
        assert!(c.take_actions().is_empty(), "slop 0: el tap no cuenta");

        // Duración máxima configurable: con 100 ms, un toque de 150 ms no es tap.
        let mut c = controls();
        c.apply_config(&ControlsConfig {
            tap_max_duration_ms: 100,
            ..ControlsConfig::default()
        });
        c.set_screen_size(W, H);
        c.on_start(3, 750.0, 250.0, 0);
        c.on_end(3, 150);
        assert!(c.take_actions().is_empty(), "150 ms > 100 ms: no es tap");
    }

    #[test]
    fn apply_config_sanitizes_nonsense_values() {
        // NaN/negativos en sensibilidad y slop se ignoran (se conserva el
        // default); un controls.toml roto no deja los controles inutilizables.
        let mut c = controls();
        c.apply_config(&ControlsConfig {
            look_sensitivity_deg_per_px: f32::NAN,
            tap_slop_px: -5.0,
            ..ControlsConfig::default()
        });
        c.set_screen_size(W, H);
        c.on_start(1, 750.0, 250.0, 0);
        c.on_move(1, 800.0, 250.0);
        let delta = c.take_look_delta();
        assert!(
            (delta[0].abs() - 50.0 * LOOK_SENSITIVITY_DEG_PER_PX).abs() < 1e-3,
            "la sensibilidad NaN no debe aplicarse: {:?}",
            delta
        );
    }

    #[test]
    fn take_action_hits_carries_tap_positions() {
        // Ola A4: cada acción de tap trae la posición final del toque
        // (hit-test de formularios de mods en el frontend).
        let mut c = controls();
        c.on_start(1, 750.0, 250.0, 0); // zona Look
        c.on_end(1, 10);
        assert_eq!(
            c.take_action_hits(),
            vec![(TapAction::Dig, Some((750.0, 250.0)))]
        );
        // take_action_hits drena la cola: la segunda llamada viene vacía.
        assert!(c.take_action_hits().is_empty());

        // Segundo dedo (colocar) también trae su posición.
        let mut c = controls();
        c.on_start(1, 750.0, 250.0, 0);
        c.on_start(2, 800.0, 300.0, 5); // consumed = Place
        assert_eq!(
            c.take_action_hits(),
            vec![(TapAction::Place, Some((800.0, 300.0)))]
        );

        // take_actions (el camino viejo) también drena las posiciones: no se
        // desincronizan entre sí.
        let mut c = controls();
        c.on_start(1, 750.0, 250.0, 0);
        c.on_end(1, 10);
        assert_eq!(c.take_actions(), vec![TapAction::Dig]);
        assert!(c.take_action_hits().is_empty());
    }
}
