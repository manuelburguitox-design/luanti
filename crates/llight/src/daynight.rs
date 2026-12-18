//! # Ciclo día/noche (fase 6): [`DayNightCycle`], razones sol/luna y mezcla de bancos
//!
//! Espejo en Rust del ciclo día/noche de Luanti, verificado contra el
//! upstream `luanti-org/luanti` (master; la curva de `daynightratio.h` es
//! idéntica en la tag 5.7.0):
//!
//! * `src/daynightratio.h` — `time_to_daynight_ratio(time_of_day, smooth)`:
//!   la curva de razón día/noche (implementada por `ratio_at`, rama
//!   `smooth`).
//! * `src/light.h` — `blend_light(daylight_factor, lightday, lightnight)`:
//!   la mezcla de los bancos día/noche de `param1` (implementada por
//!   [`blend_day_night`]); define también `LIGHT_MAX = 14` y
//!   `LIGHT_SUN = 15`.
//! * `src/mapnode.h` — `MapNode::getLightBlend(daylight_factor, f)`: el
//!   punto de consulta del blend (espejado por [`visible_light`]).
//! * `src/environment.cpp` — `Environment`: las unidades de tiempo
//!   (`m_time_of_day_f`), el avance (`stepTimeOfDay`) y el uso real de la
//!   curva (`getDayNightRatio`).
//!
//! ## Unidades de tiempo: normalizado a 0.0..1.0
//!
//! upstream usa "millihours": `time_of_day` vale 0..24000 y 1000 unidades =
//! 1 hora (`minetest.conf.example`: *"Time of day when a new world is
//! started, in millihours (0-23999)"*). `t = 0` es medianoche (00:00) y
//! `t = 12000` mediodía (12:00): la curva solar es simétrica alrededor de
//! 12000 (`if (t > 12000.0f) t = 24000.0f - t;`).
//!
//! El campo `time` de [`DayNightCycle`] guarda exactamente el flotante
//! normalizado que upstream ya usa internamente (`src/environment.cpp`):
//!
//! ```cpp
//! m_time_of_day = g_settings->getU32("world_start_time");
//! m_time_of_day_f = (float)m_time_of_day / 24000.0f;
//! ```
//!
//! y consulta la curva con `time_to_daynight_ratio(m_time_of_day_f * 24000,
//! true)` (`Environment::getDayNightRatio`). Correspondencia:
//!
//! | `time` | upstream `time_of_day` | momento del día |
//! |---|---|---|
//! | `0.0` | `0` | medianoche (suelo de la curva: 175) |
//! | `0.25` | `6000` | amanecer (razón 937.5) |
//! | `0.5` | `12000` | mediodía (razón 1000) |
//! | `1.0` | `24000` ≡ `0` | medianoche (wrap) |
//!
//! upstream arranca los mundos nuevos en `world_start_time = 6125`
//! (`src/defaultsettings.cpp`) — exactamente el punto donde la curva suave
//! alcanza 1000 (pleno día). wave-2 (`lserver`) puede reproducirlo con
//! [`DayNightCycle::set_time`] pasando `6125.0 / 24000.0`.
//!
//! ## Duración de un día por defecto: 1200 s (`time_speed = 72`)
//!
//! [`DayNightCycle::advance`] recibe segundos y convierte a días con
//! [`DEFAULT_DAY_LENGTH_SECONDS`]. Derivación verificada en upstream:
//!
//! * `src/defaultsettings.cpp`: `settings->setDefault("time_speed", "72");`
//! * `src/environment.cpp` (`Environment::stepTimeOfDay`):
//!
//! ```cpp
//! f32 speed = cached_time_of_day_speed * 24000. / (24. * 3600);
//! ```
//!
//!   → con `time_speed = 72`: `72 * 24000 / 86400 = 20` unidades upstream
//!   por segundo; un día = `24000 / 20 =` **1200 s = 20 min**
//!   (`minetest.conf.example`: *"72 = 20min, 360 = 4min, 1 = 24hour"*).
//!
//! Para emular un `time_speed` S, `lserver` puede pasar
//! `delta_seconds * (S / 72.0)` a [`DayNightCycle::advance`] (o usar
//! [`DayNightCycle::set_time`]); este tipo no posee la velocidad.
//!
//! ## Curva sol/luna (`src/daynightratio.h`)
//!
//! ```cpp
//! inline u32 time_to_daynight_ratio(float time_of_day, bool smooth)
//! {
//!     float t = time_of_day;
//!     if (t < 0.0f)
//!         t += ((int)(-t) / 24000) * 24000.0f;
//!     if (t >= 24000.0f)
//!         t -= ((int)(t) / 24000) * 24000.0f;
//!     if (t > 12000.0f)
//!         t = 24000.0f - t;
//!
//!     const float values[9][2] = {
//!         {4250.0f + 125.0f, 175.0f},
//!         {4500.0f + 125.0f, 175.0f},
//!         {4750.0f + 125.0f, 250.0f},
//!         {5000.0f + 125.0f, 350.0f},
//!         {5250.0f + 125.0f, 500.0f},
//!         {5500.0f + 125.0f, 675.0f},
//!         {5750.0f + 125.0f, 875.0f},
//!         {6000.0f + 125.0f, 1000.0f},
//!         {6250.0f + 125.0f, 1000.0f},
//!     };
//!     // ... rama smooth: plateau 175 hasta 4625, interpolación lineal
//!     // hasta 1000 en 6125, plateau 1000 el resto (ver ratio_at).
//! }
//! ```
//!
//! Hechos verificados y citados:
//!
//! * **Suelo 175**: la curva nunca baja de 175 ni en la rama `smooth`
//!   (`t <= 4625 → values[0][1]`) ni en la no `smooth`. En medianoche la
//!   razón es 175/1000 = 17.5%: por eso en Luanti la noche no es negra
//!   del todo al raso. [`DayNightCycle::daylight_factor`] devuelve por
//!   tanto 175..=1000 (el dominio documentado de `blend_light` es
//!   `0 <= daylight_factor <= 1000`; la curva sólo ocupa la parte alta).
//! * **`smooth = true` en todos los llamadores de upstream**
//!   (`src/environment.cpp:27`, `src/script/lua_api/l_env.cpp:304` y
//!   `:343`, `src/script/lua_api/l_util.cpp:672`); la rama no `smooth`
//!   (escalones) no se expone — si wave-2 la necesitara, se añade.
//! * **Truncamiento**: upstream devuelve `u32`, así que la interpolación
//!   f32 se trunca hacia cero (p. ej. t=6000 → 937.5 → **937**).
//!   [`DayNightCycle::daylight_factor`] replica la truncación con `as
//!   u32`; [`DayNightCycle::sun_ratio`]/[`DayNightCycle::moon_ratio`]
//!   conservan la precisión f32 completa.
//! * **`sun_ratio`/`moon_ratio` no existen como tales en upstream**
//!   (verificado: sin coincidencias en `src/`). Son los pesos que
//!   `blend_light` reparte entre los bancos (fuente: `src/light.h`): sol =
//!   `daylight_factor / 1000`, luna = `(1000 - daylight_factor) / 1000`.
//!   En medianoche: sol = 0.175, luna = 0.825 (no 0/1: el suelo de la
//!   curva upstream lo impide; documentado en los tests).
//! * **Wrap de negativos**: el wrap de upstream para `t < 0` sólo suma un
//!   periodo (`t += ((int)(-t) / 24000) * 24000.0f`), así que p. ej.
//!   `t = -5000` queda en -5000 y cae al suelo 175 en vez de equivaler a
//!   19000. Este subset normaliza con `rem_euclid` (wrap total y
//!   matemáticamente correcto); la diferencia es inalcanzable vía la API
//!   (`time` ∈ [0,1) tras normalizar).
//!
//! ## [`blend_day_night`] (`src/light.h`)
//!
//! ```cpp
//! // 0 <= daylight_factor <= 1000
//! // 0 <= lightday, lightnight <= LIGHT_SUN
//! // 0 <= return value <= LIGHT_SUN
//! inline u8 blend_light(u32 daylight_factor, u8 lightday, u8 lightnight)
//! {
//!     u32 c = 1000;
//!     u32 l = ((daylight_factor * lightday + (c - daylight_factor) * lightnight)) / c;
//!     if (l > LIGHT_SUN)
//!         l = LIGHT_SUN;
//!     return l;
//! }
//! ```
//!
//! Clamps documentados (las preconditiones de upstream se hacen totales
//! aquí — el código de librería no puede tener comportamiento indefinido):
//!
//! * `day`/`night` == 15 (`LIGHT_SUN`): aceptados (techo de upstream; el
//!   nibble de `param1` admite 0..=15 y `getLight` devuelve
//!   `max(light_source, raw)` con ambos campos de 4 bits). En este subset
//!   [`crate::propagate_light`] nunca escribe > 14 ([`crate::LIGHT_MAX`]);
//!   el 15 sólo aparece con datos foráneos o corruptos.
//! * `day`/`night` > 15: clamp a 15 (`LIGHT_SUN`).
//! * `daylight_factor` > 1000: clamp a 1000 (upstream calcularía
//!   `c - daylight_factor` en `u32` con desbordamiento — comportamiento
//!   indefinido en C++; su precondition es `0 <= daylight_factor <= 1000`).
//! * Resultado: clamp a 15 (`LIGHT_SUN`), igual que upstream.
//!
//! ## [`visible_light`] (`src/mapnode.h`)
//!
//! ```cpp
//! // 0 <= daylight_factor <= 1000
//! // 0 <= return value <= LIGHT_SUN
//! u8 getLightBlend(u32 daylight_factor, ContentLightingFlags f) const
//! {
//!     u8 lightday = getLight(LIGHTBANK_DAY, f);
//!     u8 lightnight = getLight(LIGHTBANK_NIGHT, f);
//!     return blend_light(daylight_factor, lightday, lightnight);
//! }
//! ```
//!
//! Diferencia de subset documentada: upstream `getLight` devuelve
//! `max(light_source, raw_nibble)` (`ContentLightingFlags.light_source`,
//! 4 bits); aquí los emisores ya están incrustados en los nibbles por
//! [`crate::propagate_light`], así que [`visible_light`] mezcla los
//! nibbles crudos con [`crate::unpack_param1_day`] y
//! [`crate::unpack_param1_night`]. El resultado (0..=15) cabe en un
//! nibble: para reconstruir un `param1` completo con la luz visible puede
//! usarse [`crate::pack_param1`] con `(result, result)`.
//!
//! ## Wrap y valores no finitos
//!
//! * [`DayNightCycle::set_time`] y [`DayNightCycle::advance`] hacen **wrap**
//!   (no clamp): upstream wrappea `time_of_day` con 24000 y `1.0` ≡ `0.0`
//!   (medianoche). Fuera de rango → wrap vía `rem_euclid`.
//! * Valores no finitos (NaN/±inf — sólo alcanzables escribiendo el campo
//!   público `time` directamente): se normalizan a `0.0` (medianoche).
//!   [`DayNightCycle::advance`] ignora deltas no finitos (el reloj no se
//!   corrompe con un tick basura).
//! * Los accesores (`DayNightCycle::time`, [`DayNightCycle::sun_ratio`],
//!   [`DayNightCycle::moon_ratio`], [`DayNightCycle::daylight_factor`])
//!   normalizan internamente: una escritura directa fuera de rango al
//!   campo `time` nunca produce resultados fuera de contrato.
//!
//! ## Determinismo
//!
//! Todo es función pura de `time`: sin estado compartido, sin hilos y con
//! aritmética f32 IEEE-754 determinista (mismas entradas → mismas salidas,
//! siempre). Los tests lo asiértan.

use crate::lighting::{unpack_param1_day, unpack_param1_night};

/// Duración por defecto de un día de mundo, en segundos: **1200 s (20 min)**.
///
/// Verificada contra upstream (ver la documentación del módulo):
/// `time_speed` vale 72 por defecto (`src/defaultsettings.cpp`) y el avance
/// es `time_speed * 24000 / (24 * 3600)` unidades por segundo
/// (`Environment::stepTimeOfDay`, `src/environment.cpp`) → 20 unidades/s →
/// `24000 / 20 = 1200 s` por día. `minetest.conf.example` lo confirma:
/// *"72 = 20min, 360 = 4min, 1 = 24hour"*.
///
/// [`DayNightCycle::advance`] usa esta constante para convertir segundos a
/// días; para otra velocidad (`time_speed` S), wave-2 (`lserver`) puede
/// escalar el delta (`delta * (S / 72.0)`) o usar
/// [`DayNightCycle::set_time`].
///
/// # Ejemplo
///
/// ```
/// use llight::DEFAULT_DAY_LENGTH_SECONDS;
///
/// // Un día de 1200 s: media vuelta del sol en 600 s.
/// assert!((DEFAULT_DAY_LENGTH_SECONDS / 2.0 - 600.0).abs() < 1e-6);
/// ```
pub const DEFAULT_DAY_LENGTH_SECONDS: f32 = 1200.0;

/// Máximo de la razón día/noche upstream: la `c = 1000` de `blend_light`
/// (`src/light.h`) y el techo de `time_to_daynight_ratio`
/// (`src/daynightratio.h`).
const RATIO_MAX: u32 = 1000;

/// `LIGHT_SUN` de `src/light.h` upstream: **15**, el techo del blend de luz
/// (0..=15; 14 es [`crate::LIGHT_MAX`], la luz "normal" de este subset).
const LIGHT_SUN: u8 = 15;

/// Un día upstream en "millihours": 24000 unidades
/// (`src/daynightratio.h`; `minetest.conf.example`: "millihours (0-23999)").
const DAY_UNITS: f32 = 24000.0;

/// Tabla de la curva suave de `src/daynightratio.h` (master y tag 5.7.0,
/// idénticas). Cada entrada es `(tiempo upstream, razón 0..1000)`; los
/// tiempos son los literales upstream `4250.0f + 125.0f` etc., ya
/// evaluados. La curva es simétrica alrededor del mediodía (t = 12000) por
/// el espejo `if (t > 12000.0f) t = 24000.0f - t;`.
const VALUES: [(f32, f32); 9] = [
    (4375.0, 175.0),  // 4250 + 125
    (4625.0, 175.0),  // 4500 + 125
    (4875.0, 250.0),  // 4750 + 125
    (5125.0, 350.0),  // 5000 + 125
    (5375.0, 500.0),  // 5250 + 125
    (5625.0, 675.0),  // 5500 + 125
    (5875.0, 875.0),  // 5750 + 125
    (6125.0, 1000.0), // 6000 + 125
    (6375.0, 1000.0), // 6250 + 125
];

/// Normaliza un tiempo normalizado a [0, 1): wrap por `rem_euclid` (1.0 ≡
/// 0.0) y valores no finitos → 0.0 (medianoche; sólo alcanzables por
/// escritura directa al campo público, documentado en el módulo).
fn normalize_time(t: f32) -> f32 {
    if t.is_finite() {
        t.rem_euclid(1.0)
    } else {
        0.0
    }
}

/// Razón día/noche **suave** (rama `smooth` de `time_to_daynight_ratio`,
/// `src/daynightratio.h`) para un tiempo normalizado [0, 1], con precisión
/// f32 completa. Devuelve 175..=1000 (el suelo de la curva es 175, no 0:
/// documentado en el módulo y testeado).
fn ratio_at(time: f32) -> f32 {
    // Normaliza a [0, 1) (no finito → 0.0) y pasa a unidades upstream. El
    // wrap de upstream (t < 0 y t >= 24000) queda subsumido aquí.
    let t = normalize_time(time) * DAY_UNITS;
    // Espeja la tarde sobre la mañana (upstream: `if (t > 12000.0f)
    // t = 24000.0f - t;`): la curva es simétrica alrededor del mediodía.
    let t = if t > 12000.0 { DAY_UNITS - t } else { t };
    // Plateau nocturno: `if (t <= 4625.0f) return values[0][1];` (175).
    if t <= 4625.0 {
        return VALUES[0].1;
    }
    // Plateau diurno: `else if (t >= 6125.0f) return 1000;`.
    if t >= 6125.0 {
        return RATIO_MAX as f32;
    }
    // Interpolación lineal entre la tabla. Como t > 4625 = VALUES[1][0], el
    // primer punto por encima de t es >= VALUES[2][0], así que el par
    // (prev, next) es siempre válido — el bucle upstream empieza en i = 0,
    // pero los índices 0 y 1 siempre hacen `continue` con t > 4625.
    let mut prev = VALUES[1];
    for &next in &VALUES[2..] {
        if next.0 > t {
            let f = (t - prev.0) / (next.0 - prev.0);
            return f * next.1 + (1.0 - f) * prev.1;
        }
        prev = next;
    }
    // Inalcanzable (VALUES[8][0] = 6375 > t para todo t < 6125): espejo del
    // `return 1000;` final de upstream.
    RATIO_MAX as f32
}

/// Ciclo día/noche del mundo: tiempo normalizado a 0.0..1.0 y consultas de
/// razón sol/luna.
///
/// # Unidades
///
/// `time` es el flotante normalizado que upstream ya usa internamente
/// (`m_time_of_day_f` en `src/environment.cpp`:
/// `(float)m_time_of_day / 24000.0f`): `0.0` = medianoche (upstream
/// `time_of_day = 0`), `0.5` = mediodía (upstream 12000), wrap en
/// `0.0..1.0`. Ver la documentación del módulo para la tabla de
/// correspondencia y la duración por defecto de un día
/// ([`DEFAULT_DAY_LENGTH_SECONDS`]).
///
/// El campo es público (wave-2 puede escribirlo directamente, p. ej.
/// `DayNightCycle { time: 0.25 }`); los accesores normalizan internamente,
/// así que una escritura fuera de rango o no finita no contamina las
/// consultas (se wrappea o se normaliza a medianoche; documentado en el
/// módulo).
///
/// # Subset
///
/// * Sólo la rama `smooth` de la curva (todos los llamadores de upstream la
///   usan; documentado en el módulo).
/// * Sin override manual de la razón (upstream tiene
///   `setDayNightRatioOverride` en `Environment`; se puede añadir si wave-2
///   lo pide).
/// * Sin serialización (serde): el formato de cable no cambia en fase 6;
///   `lserver` puede persistir `time` como `f32` cuando lo desee.
///
/// # Ejemplo
///
/// ```
/// use llight::DayNightCycle;
///
/// // Mediodía (upstream t = 12000): pleno sol.
/// let noon = DayNightCycle { time: 0.5 };
/// assert_eq!(noon.daylight_factor(), 1000);
/// assert!((noon.sun_ratio() - 1.0).abs() < 1e-6);
/// assert!((noon.moon_ratio() - 0.0).abs() < 1e-6);
///
/// // Medianoche (t = 0): el suelo de la curva upstream es 175 (17.5%).
/// let midnight = DayNightCycle::new();
/// assert_eq!(midnight.daylight_factor(), 175);
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DayNightCycle {
    /// Tiempo de mundo normalizado a días, `0.0..1.0`: `0.0` = medianoche,
    /// `0.5` = mediodía (verificado contra `m_time_of_day_f` de
    /// `src/environment.cpp` upstream). Los accesores normalizan; el campo
    /// es público para construcción directa.
    pub time: f32,
}

impl Default for DayNightCycle {
    /// Ciclo en medianoche (`time = 0.0`), idéntico a [`DayNightCycle::new`].
    fn default() -> Self {
        Self::new()
    }
}

impl DayNightCycle {
    /// Ciclo nuevo en medianoche (`time = 0.0`).
    ///
    /// upstream arranca los mundos en `world_start_time = 6125` (pleno día,
    /// `src/defaultsettings.cpp`); wave-2 puede reproducirlo con
    /// [`DayNightCycle::set_time`] pasando `6125.0 / 24000.0`.
    pub const fn new() -> Self {
        Self { time: 0.0 }
    }

    /// Tiempo normalizado actual, siempre en `[0, 1)` (normalizado; el
    /// campo público puede contener transitoriamente un valor fuera de
    /// rango escrito directamente).
    pub fn time(&self) -> f32 {
        normalize_time(self.time)
    }

    /// Fija el tiempo con **wrap** a `[0, 1)` (no clamp: upstream wrappea
    /// `time_of_day` con 24000 y `1.0` ≡ `0.0`). Valores no finitos →
    /// `0.0` (medianoche; documentado en el módulo).
    ///
    /// # Ejemplo
    ///
    /// ```
    /// use llight::DayNightCycle;
    ///
    /// let mut cycle = DayNightCycle::new();
    /// cycle.set_time(1.25); // wrap → 0.25
    /// assert!((cycle.time() - 0.25).abs() < 1e-6);
    /// cycle.set_time(-0.25); // wrap → 0.75
    /// assert!((cycle.time() - 0.75).abs() < 1e-6);
    /// ```
    pub fn set_time(&mut self, t: f32) {
        self.time = normalize_time(t);
    }

    /// Avanza el tiempo con `delta_seconds` y wrap en `0.0..1.0`:
    /// `time += delta_seconds / DEFAULT_DAY_LENGTH_SECONDS` (1200 s = un
    /// día upstream con `time_speed = 72`; ver la constante y el módulo).
    ///
    /// * Deltas negativos retroceden (con wrap).
    /// * Deltas no finitos (NaN/±inf) se **ignoran**: el reloj no se
    ///   corrompe con un tick basura (documentado en el módulo).
    /// * Deltas enormes se reducen con precisión perdida (f32), pero nunca
    ///   paniquean ni producen NaN.
    ///
    /// # Ejemplo
    ///
    /// ```
    /// use llight::DayNightCycle;
    ///
    /// let mut cycle = DayNightCycle { time: 0.75 };
    /// cycle.advance(300.0); // 300 s = 1/4 de día de 1200 s
    /// assert!(cycle.time().abs() < 1e-6); // 0.75 + 0.25 = 1.0 → wrap a 0.0
    /// ```
    pub fn advance(&mut self, delta_seconds: f32) {
        let current = normalize_time(self.time);
        if delta_seconds.is_finite() {
            self.time = (current + delta_seconds / DEFAULT_DAY_LENGTH_SECONDS).rem_euclid(1.0);
        } else {
            self.time = current;
        }
    }

    /// Razón del sol: `0.0..1.0`, peso del banco diurno en la mezcla
    /// upstream.
    ///
    /// upstream no define una curva "sol" independiente (verificado: no hay
    /// `sun_ratio`/`moon_ratio` en `src/`); es el peso que `blend_light`
    /// (`src/light.h`) da al banco diurno: `daylight_factor / 1000`, con
    /// `daylight_factor` la curva suave de `src/daynightratio.h` a
    /// precisión f32 completa. Rango alcanzable: `[0.175, 1.0]` — el suelo
    /// de la curva es 175 (medianoche: sol 0.175, luna 0.825; documentado
    /// en el módulo).
    ///
    /// # Ejemplo
    ///
    /// ```
    /// use llight::DayNightCycle;
    ///
    /// let noon = DayNightCycle { time: 0.5 };
    /// assert!((noon.sun_ratio() - 1.0).abs() < 1e-6);
    ///
    /// let midnight = DayNightCycle::new();
    /// assert!((midnight.sun_ratio() - 0.175).abs() < 1e-6);
    /// assert!((midnight.moon_ratio() - 0.825).abs() < 1e-6);
    /// ```
    pub fn sun_ratio(&self) -> f32 {
        ratio_at(self.time) / RATIO_MAX as f32
    }

    /// Razón de la luna: `0.0..1.0`, peso del banco nocturno en la mezcla
    /// upstream — complemento exacto de [`DayNightCycle::sun_ratio`]:
    /// `(1000 - daylight_factor) / 1000`, el término `(c - daylight_factor)`
    /// de `blend_light` (`src/light.h`). En medianoche vale 0.825 (no 1.0:
    /// el suelo 175 de la curva upstream; documentado en el módulo).
    pub fn moon_ratio(&self) -> f32 {
        (RATIO_MAX as f32 - ratio_at(self.time)) / RATIO_MAX as f32
    }

    /// Factor de luz del día, `0..=1000`, como el `daylight_factor` de
    /// upstream: la curva suave de `time_to_daynight_ratio`
    /// (`src/daynightratio.h`) truncada a `u32` (upstream devuelve `u32`:
    /// p. ej. t=6000 → 937.5 → **937**).
    ///
    /// Rango alcanzable `175..=1000` (suelo de la curva; subconjunto del
    /// dominio documentado `0..=1000` de `blend_light`). Es la entrada que
    /// [`visible_light`] y [`blend_day_night`] esperan.
    ///
    /// # Ejemplo
    ///
    /// ```
    /// use llight::DayNightCycle;
    ///
    /// let mut cycle = DayNightCycle::new(); // medianoche
    /// assert_eq!(cycle.daylight_factor(), 175); // suelo upstream
    /// cycle.set_time(0.5); // mediodía
    /// assert_eq!(cycle.daylight_factor(), 1000);
    /// ```
    pub fn daylight_factor(&self) -> u32 {
        // `as u32` trunca hacia cero, igual que la conversión float→u32
        // del `return u32` de upstream.
        ratio_at(self.time) as u32
    }
}

/// Mezcla los bancos día/noche de un `param1` con un factor de luz del día,
/// espejando `blend_light` de `src/light.h` (upstream):
///
/// ```cpp
/// // 0 <= daylight_factor <= 1000
/// // 0 <= lightday, lightnight <= LIGHT_SUN
/// // 0 <= return value <= LIGHT_SUN
/// inline u8 blend_light(u32 daylight_factor, u8 lightday, u8 lightnight)
/// {
///     u32 c = 1000;
///     u32 l = ((daylight_factor * lightday + (c - daylight_factor) * lightnight)) / c;
///     if (l > LIGHT_SUN)
///         l = LIGHT_SUN;
///     return l;
/// }
/// ```
///
/// Aritmética `u32` e interpolación entera idénticas (truncamiento por
/// división entera, p. ej. `blend_day_night(14, 0, 175) = 2450 / 1000 = 2`).
///
/// # Clamps de entradas (documentados; las preconditiones de upstream se
/// hacen totales — ver el módulo)
///
/// * `day`/`night` ≤ 14 ([`crate::LIGHT_MAX`]): comportamiento normal.
/// * `day`/`night` == 15 (`LIGHT_SUN`): aceptado (techo de upstream; el
///   nibble de `param1` admite 0..=15).
/// * `day`/`night` > 15: clamp a 15.
/// * `daylight_factor` > 1000: clamp a 1000 (upstream desbordaría
///   `c - daylight_factor` en `u32`; su precondition es `0..=1000`).
/// * El resultado sale clampado a 15 (`LIGHT_SUN`), como upstream.
///
/// # Ejemplo
///
/// ```
/// use llight::blend_day_night;
///
/// assert_eq!(blend_day_night(14, 0, 0), 0);     // noche plena → banco noche
/// assert_eq!(blend_day_night(14, 0, 1000), 14); // día pleno → banco día
/// assert_eq!(blend_day_night(14, 0, 500), 7);   // interpolado
/// // Medianoche upstream (factor 175): (175 * 14) / 1000 = 2.45 → 2.
/// assert_eq!(blend_day_night(14, 0, 175), 2);
/// ```
pub fn blend_day_night(day: u8, night: u8, daylight_factor: u32) -> u8 {
    // Preconditiones de upstream hechas totales (documentado arriba):
    // el factor se clamp a su dominio 0..=1000 y los nibbles a su techo
    // LIGHT_SUN = 15. Con eso, el producto nunca desborda u32
    // (1000 * 15 + 1000 * 15 = 30000).
    let factor = daylight_factor.min(RATIO_MAX);
    let day = u32::from(day).min(u32::from(LIGHT_SUN));
    let night = u32::from(night).min(u32::from(LIGHT_SUN));
    let blended = (factor * day + (RATIO_MAX - factor) * night) / RATIO_MAX;
    // Clamp final de salida: igual que el `if (l > LIGHT_SUN)` de upstream.
    blended.min(u32::from(LIGHT_SUN)) as u8
}

/// Luz visible de un nodo: desvanece los nibbles día/noche de `param1` con
/// el [`DayNightCycle::daylight_factor`] del ciclo, espejando
/// `MapNode::getLightBlend` de `src/mapnode.h` (upstream):
///
/// ```cpp
/// u8 getLightBlend(u32 daylight_factor, ContentLightingFlags f) const
/// {
///     u8 lightday = getLight(LIGHTBANK_DAY, f);
///     u8 lightnight = getLight(LIGHTBANK_NIGHT, f);
///     return blend_light(daylight_factor, lightday, lightnight);
/// }
/// ```
///
/// Extrae los nibbles con [`crate::unpack_param1_day`] y
/// [`crate::unpack_param1_night`] y los pasa a [`blend_day_night`]. El
/// resultado está en `0..=15` (cabe en un nibble; para reconstruir un
/// `param1` completo con la luz visible puede usarse
/// [`crate::pack_param1`] con `(result, result)`).
///
/// Diferencia de subset (documentada en el módulo): upstream `getLight`
/// devuelve `max(light_source, raw)`; aquí los emisores ya están
/// incrustados en los nibbles por [`crate::propagate_light`], así que se
/// mezclan los nibbles crudos.
///
/// # Ejemplo
///
/// ```
/// use llight::{pack_param1, visible_light, DayNightCycle};
///
/// let noon = DayNightCycle { time: 0.5 };
/// let midnight = DayNightCycle::new();
///
/// // Sol directo de día (nibble día = 14), oscuro de noche.
/// let p = pack_param1(14, 0);
/// assert_eq!(visible_light(p, &noon), 14);
/// // Medianoche upstream: (175 * 14 + 825 * 0) / 1000 = 2.45 → 2.
/// assert_eq!(visible_light(p, &midnight), 2);
/// ```
pub fn visible_light(param1: u8, cycle: &DayNightCycle) -> u8 {
    blend_day_night(
        unpack_param1_day(param1),
        unpack_param1_night(param1),
        cycle.daylight_factor(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lighting::{pack_param1, unpack_param1_day, unpack_param1_night};

    /// Tolerancia para comparaciones f32 (nunca `==` sobre flotantes).
    const EPS: f32 = 1e-6;

    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() <= EPS
    }

    fn cycle_at(time: f32) -> DayNightCycle {
        DayNightCycle { time }
    }

    fn df_at(t: f32) -> u32 {
        cycle_at(t).daylight_factor()
    }

    #[test]
    fn noon_is_full_sun() {
        // time = 0.5 → upstream t = 12000 (eje del espejo): pleno día.
        let noon = cycle_at(0.5);
        assert_eq!(noon.daylight_factor(), 1000);
        assert!(approx(noon.sun_ratio(), 1.0));
        assert!(approx(noon.moon_ratio(), 0.0));
        // En el plateau diurno (t >= 6125) la razón es exactamente 1000.
        for t in [0.3f32, 0.4, 0.5, 0.6, 0.7] {
            assert_eq!(df_at(t), 1000, "t = {t}");
        }
    }

    #[test]
    fn midnight_is_upstream_floor() {
        // La curva upstream NUNCA baja de 175 (ni smooth ni no-smooth):
        // medianoche da 175/1000 = 17.5% de luz diurna (documentado en el
        // módulo). Por eso medianoche NO es sun=0/moon=1 sino 0.175/0.825.
        let midnight = DayNightCycle::new();
        assert_eq!(midnight.daylight_factor(), 175);
        assert!(approx(midnight.sun_ratio(), 0.175));
        assert!(approx(midnight.moon_ratio(), 0.825));
        assert!(approx(midnight.sun_ratio() + midnight.moon_ratio(), 1.0));
        // Suelo en toda la madrugada (t hasta 4625 upstream ≈ 0.1927).
        for t in [0.0f32, 0.05, 0.1, 0.15] {
            assert_eq!(df_at(t), 175, "t = {t}");
        }
    }

    #[test]
    fn daylight_factor_in_range_and_monotone_half_day() {
        const STEPS: usize = 480;
        // Medianoche → mediodía: no decreciente, todo dentro de [175, 1000]
        // (subconjunto del dominio documentado 0..=1000).
        let mut prev = df_at(0.0);
        for i in 1..=STEPS {
            let t = (i as f32) / (STEPS as f32) * 0.5;
            let df = df_at(t);
            assert!((175..=1000).contains(&df), "t = {t}: df = {df}");
            assert!(df >= prev, "t = {t}: {df} < {prev}");
            prev = df;
        }
        assert_eq!(prev, 1000, "el mediodía debe dar 1000");
        // Mediodía → medianoche: no creciente (simetría del espejo).
        prev = 1000;
        for i in 0..STEPS {
            let t = 0.5 + (i as f32) / (STEPS as f32) * 0.5;
            let df = df_at(t);
            assert!((175..=1000).contains(&df), "t = {t}: df = {df}");
            assert!(df <= prev, "t = {t}: {df} > {prev}");
            prev = df;
        }
        assert_eq!(prev, 175, "la medianoche debe volver al suelo 175");
    }

    #[test]
    fn curve_symmetry_around_noon() {
        // El espejo upstream (`t > 12000 → 24000 - t`) hace df(t) ==
        // df(1 - t). Puntos elegidos fuera de bordes de truncamiento
        // (ver tabla de anclas para los frágiles).
        for t in [0.05f32, 0.1, 0.25, 0.3, 0.5] {
            assert_eq!(df_at(t), df_at(1.0 - t), "t = {t}");
        }
    }

    #[test]
    fn curve_table_anchors() {
        // Anclas exactas calculadas a mano desde el C++ upstream (ver el
        // módulo). Los valores con fracción .5 son robustos al round-trip
        // f32 (la truncación `as u32` da el mismo resultado por ambos
        // lados); los enteros exactos se usan sólo en puntos de plateau o
        // potencias de 2.
        assert_eq!(df_at(0.0), 175); // medianoche: suelo upstream
        assert_eq!(df_at(4625.0 / 24000.0), 175); // fin del plateau nocturno
        assert_eq!(df_at(4750.0 / 24000.0), 212); // (4750: 175→250, f=0.5 → 212.5)
        assert_eq!(df_at(0.25), 937); // t=6000 exacto: 875→1000, f=0.5 → 937.5
        assert_eq!(df_at(5500.0 / 24000.0), 587); // 500→675, f=0.5 → 587.5
        assert_eq!(df_at(6050.0 / 24000.0), 962); // 875→1000, f=0.7 → 962.5
        assert_eq!(df_at(0.5), 1000); // mediodía
        assert_eq!(df_at(0.75), 937); // espejo de 0.25 (18000 → 6000)
        assert_eq!(df_at(23999.0 / 24000.0), 175); // un tick antes del wrap
                                                   // Frontera 6125 (pleno sol): el round-trip f32 puede caer 1 ulp por
                                                   // debajo → 999 o 1000. upstream tiene el mismo comportamiento f32
                                                   // (`m_time_of_day_f` ida y vuelta por *24000), así que se asiért el
                                                   // rango, no el valor exacto.
        let boundary = df_at(6125.0 / 24000.0);
        assert!(
            (999..=1000).contains(&boundary),
            "frontera 6125: df = {boundary}"
        );
    }

    #[test]
    fn blend_endpoints_and_interpolation() {
        // factor 0 → banco noche; factor 1000 → banco día.
        assert_eq!(blend_day_night(14, 0, 0), 0);
        assert_eq!(blend_day_night(0, 14, 0), 14);
        assert_eq!(blend_day_night(7, 3, 0), 3);
        assert_eq!(blend_day_night(7, 3, 1000), 7);
        // Interpolación con truncamiento entero (aritmética u32 de upstream).
        assert_eq!(blend_day_night(14, 0, 500), 7); // (500*14)/1000 = 7
        assert_eq!(blend_day_night(14, 0, 175), 2); // (175*14)/1000 = 2.45 → 2
        assert_eq!(blend_day_night(0, 14, 175), 11); // (825*14)/1000 = 11.55 → 11
        assert_eq!(blend_day_night(10, 4, 250), 5); // (2500 + 750*4)/1000 = 5.5 → 5
                                                    // Bancos iguales: la mezcla es constante (caso day == night de
                                                    // upstream, `isLightDayNightEq`).
        for df in [0u32, 175, 500, 937, 1000] {
            assert_eq!(blend_day_night(14, 14, df), 14, "df = {df}");
            assert_eq!(blend_day_night(0, 0, df), 0, "df = {df}");
        }
    }

    #[test]
    fn blend_clamps_inputs_and_factor() {
        // 15 (LIGHT_SUN) pasa: es el techo documentado de upstream.
        assert_eq!(blend_day_night(15, 0, 1000), 15);
        assert_eq!(blend_day_night(0, 15, 0), 15);
        // > 15 se clamp a 15 (upstream no comprueba: su getLight sólo
        // devuelve valores de 4 bits).
        assert_eq!(blend_day_night(200, 0, 1000), 15);
        assert_eq!(blend_day_night(0, 200, 0), 15);
        assert_eq!(blend_day_night(u8::MAX, u8::MAX, 500), 15);
        // daylight_factor fuera de dominio se clamp (evita el underflow
        // `c - daylight_factor` de upstream en u32).
        assert_eq!(blend_day_night(14, 0, 5000), 14);
        assert_eq!(blend_day_night(0, 14, 5000), 0);
        assert_eq!(blend_day_night(14, 0, u32::MAX), 14);
        // La salida nunca supera LIGHT_SUN = 15, ni con entradas basura.
        for df in (0..=2000u32).step_by(7) {
            assert!(blend_day_night(255, 255, df) <= 15, "df = {df}");
            assert!(blend_day_night(14, 0, df) <= 15, "df = {df}");
        }
    }

    #[test]
    fn blend_monotone_in_daylight_factor() {
        // Más factor de día → más peso del banco día (monotonía de la
        // combinación convexa de blend_light).
        let mut prev_day = blend_day_night(14, 0, 0);
        let mut prev_night = blend_day_night(0, 14, 0);
        for df in (0..=1000u32).step_by(5) {
            let day = blend_day_night(14, 0, df);
            let night = blend_day_night(0, 14, df);
            assert!(day >= prev_day, "df = {df}: {day} < {prev_day}");
            assert!(night <= prev_night, "df = {df}: {night} > {prev_night}");
            prev_day = day;
            prev_night = night;
        }
        assert_eq!(prev_day, 14);
        assert_eq!(prev_night, 0);
    }

    #[test]
    fn advance_wraps_forward_and_backward() {
        // 0.75 + 300 s (= 1/4 de día de 1200 s) = 1.0 → wrap a 0.0.
        let mut c = cycle_at(0.75);
        c.advance(300.0);
        assert!(approx(c.time(), 0.0));
        // 0.999 + 240 s (= 0.2 días) → 0.199 (wrap).
        let mut c = cycle_at(0.999);
        c.advance(240.0);
        assert!(approx(c.time(), 0.199));
        // Delta negativo: retrocede con wrap.
        let mut c = cycle_at(0.0);
        c.advance(-300.0);
        assert!(approx(c.time(), 0.75));
        // Un día completo (1200 s) devuelve al mismo tiempo.
        let mut c = cycle_at(0.25);
        c.advance(DEFAULT_DAY_LENGTH_SECONDS);
        assert!(approx(c.time(), 0.25));
        // Medio día (600 s) invierte medianoche/mediodía.
        let mut c = cycle_at(0.0);
        c.advance(600.0);
        assert!(approx(c.time(), 0.5));
        assert_eq!(c.daylight_factor(), 1000);
    }

    #[test]
    fn advance_ignores_non_finite_delta() {
        // Un tick basura no corrompe el reloj.
        let mut c = cycle_at(0.5);
        c.advance(f32::NAN);
        assert!(approx(c.time(), 0.5));
        c.advance(f32::INFINITY);
        assert!(approx(c.time(), 0.5));
        c.advance(f32::NEG_INFINITY);
        assert!(approx(c.time(), 0.5));
        c.advance(0.0);
        assert!(approx(c.time(), 0.5));
        // Deltas enormes: se reducen sin pánico ni NaN.
        c.advance(1e30);
        assert!(c.time() >= 0.0 && c.time() < 1.0);
        assert!(c.time().is_finite());
    }

    #[test]
    fn set_time_wraps_and_sanitizes() {
        // Wrap (no clamp): fuera de rango → rem_euclid.
        let mut c = DayNightCycle::new();
        c.set_time(1.25);
        assert!(approx(c.time(), 0.25));
        c.set_time(-0.25);
        assert!(approx(c.time(), 0.75));
        c.set_time(2.0);
        assert!(approx(c.time(), 0.0));
        c.set_time(-1.0);
        assert!(approx(c.time(), 0.0));
        // No finitos → medianoche (documentado en el módulo).
        c.set_time(f32::NAN);
        assert!(approx(c.time(), 0.0));
        c.set_time(f32::INFINITY);
        assert!(approx(c.time(), 0.0));
        c.set_time(f32::NEG_INFINITY);
        assert!(approx(c.time(), 0.0));
    }

    #[test]
    fn time_normalizes_direct_field_writes() {
        // El campo es público: una escritura directa fuera de rango o no
        // finita no contamina las consultas (accesores normalizan).
        let mut c = DayNightCycle { time: 1.5 };
        assert!(approx(c.time(), 0.5));
        assert_eq!(c.daylight_factor(), 1000); // 1.5 → 0.5 = mediodía
        c.time = -0.25;
        assert!(approx(c.time(), 0.75));
        c.time = f32::NAN;
        assert!(approx(c.time(), 0.0));
        assert_eq!(c.daylight_factor(), 175); // NaN → medianoche (suelo)
        assert!(approx(c.sun_ratio(), 0.175));
    }

    #[test]
    fn default_day_length_matches_upstream() {
        assert!(approx(DEFAULT_DAY_LENGTH_SECONDS, 1200.0));
        // Derivación upstream (src/environment.cpp stepTimeOfDay +
        // src/defaultsettings.cpp): speed = time_speed * 24000 / (24*3600)
        // unidades/s; con time_speed = 72 → 20 unidades/s → un día de
        // 24000 unidades dura 1200 s.
        let units_per_second = 72.0f32 * 24000.0 / (24.0 * 3600.0);
        assert!(approx(units_per_second, 20.0));
        assert!(approx(
            units_per_second * DEFAULT_DAY_LENGTH_SECONDS,
            24000.0
        ));
    }

    #[test]
    fn visible_light_matches_blend_of_nibbles() {
        // Coherencia nibble a nibble: visible_light(param1) ==
        // blend(unpack_day, unpack_night, daylight_factor), exhaustivo
        // sobre los nibbles válidos del subset (0..=14) y varios ciclos.
        for d in 0..=14u8 {
            for n in 0..=14u8 {
                let p = pack_param1(d, n);
                assert_eq!(unpack_param1_day(p), d);
                assert_eq!(unpack_param1_night(p), n);
            }
        }
        let cycles = [
            cycle_at(0.0),  // medianoche (df 175)
            cycle_at(0.25), // amanecer (df 937)
            cycle_at(0.5),  // mediodía (df 1000)
            cycle_at(0.75), // espejo de 0.25 (df 937)
        ];
        for c in &cycles {
            for d in 0..=14u8 {
                for n in 0..=14u8 {
                    let p = pack_param1(d, n);
                    assert_eq!(
                        visible_light(p, c),
                        blend_day_night(
                            unpack_param1_day(p),
                            unpack_param1_night(p),
                            c.daylight_factor()
                        ),
                        "param1 = {p:#04x}, ciclo t = {}",
                        c.time()
                    );
                }
            }
        }
    }

    #[test]
    fn visible_light_endpoints() {
        let noon = cycle_at(0.5);
        let midnight = DayNightCycle::new();
        // Mediodía: gana el banco día.
        assert_eq!(visible_light(pack_param1(14, 0), &noon), 14);
        assert_eq!(visible_light(pack_param1(0, 14), &noon), 0);
        assert_eq!(visible_light(pack_param1(14, 14), &noon), 14);
        // Medianoche upstream (df = 175): mezcla con suelo.
        assert_eq!(visible_light(pack_param1(14, 0), &midnight), 2); // 2.45 → 2
        assert_eq!(visible_light(pack_param1(0, 14), &midnight), 11); // 11.55 → 11
        assert_eq!(visible_light(pack_param1(14, 14), &midnight), 14);
        // Nodos opacos (param1 = 0) siguen oscuros a cualquier hora.
        assert_eq!(visible_light(0x00, &noon), 0);
        assert_eq!(visible_light(0x00, &midnight), 0);
    }

    #[test]
    fn deterministic_outputs() {
        // Funciones puras: mismo tiempo → misma salida, siempre.
        let a = cycle_at(0.3);
        let b = cycle_at(0.3);
        assert_eq!(a.daylight_factor(), b.daylight_factor());
        assert!(approx(a.sun_ratio(), b.sun_ratio()));
        assert!(approx(a.moon_ratio(), b.moon_ratio()));
        assert_eq!(a.daylight_factor(), a.daylight_factor());
        assert_eq!(visible_light(0x5e, &a), visible_light(0x5e, &a));
        // Avances idénticos desde el mismo estado → estado idéntico.
        let mut c1 = cycle_at(0.4);
        let mut c2 = cycle_at(0.4);
        for _ in 0..10 {
            c1.advance(37.0);
            c2.advance(37.0);
        }
        assert!(approx(c1.time(), c2.time()));
        assert_eq!(c1.daylight_factor(), c2.daylight_factor());
        assert_eq!(visible_light(0x5e, &c1), visible_light(0x5e, &c2));
    }
}
