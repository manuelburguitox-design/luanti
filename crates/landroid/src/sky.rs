//! Cielo y sol día/noche — LÓGICA PURA (testeable en host).
//!
//! El servidor difunde la hora del mundo normalizada (`TOCLIENT_TIME_OF_DAY`,
//! `0.0` = medianoche, `0.5` = mediodía; gate `daynight.enabled`, que el
//! propietario prende en `luanti.toml`). Este módulo la convierte en:
//!
//! * [`sun_ratio`]: la intensidad del sol direccional que consume
//!   [`lrender::RenderSettings::with_sun_ratio`]. Es la **misma curva suave**
//!   que `llight::DayNightCycle::sun_ratio` (portada aquí para no añadir una
//!   dependencia crate→crate): la tabla de `time_to_daynight_ratio` de
//!   `src/daynightratio.h` upstream (rama `smooth`, la que usan todos los
//!   llamadores de Luanti), normalizada a `0..=1`. Rango alcanzable
//!   `[0.175, 1.0]`: el suelo de la curva upstream es 175 (la noche nunca es
//!   negro puro).
//! * [`sky_color`]: interpolación lineal noche→día del color de niebla/cielo
//!   (`RenderSettings::with_fog_color`, que lrender usa además como color de
//!   limpieza del swapchain). Decisión documentada: interpolación simple por
//!   `sun_ratio` (sin gradiente de atardecer; diferido).

/// Suelo de la curva upstream: la medianoche vale 175/1000.
pub const MIN_SUN_RATIO: f32 = 0.175;

/// Cielo de pleno día (rgb + alpha): coincide con el `fog_color` por defecto
/// de [`lrender::RenderSettings`], para que el arranque (antes del primer
/// `TimeOfDay`) no tenga salto de color.
pub const DAY_SKY: [f32; 4] = [0.47, 0.65, 0.85, 1.0];

/// Cielo de medianoche (azul muy oscuro, no negro: la luna upstream mantiene
/// un 17.5% de luz ambiental).
pub const NIGHT_SKY: [f32; 4] = [0.03, 0.03, 0.08, 1.0];

/// Un día upstream en "millihours": 24000 unidades
/// (`src/daynightratio.h`; `minetest.conf.example`: "millihours (0-23999)").
const DAY_UNITS: f32 = 24000.0;

/// Máximo de la razón día/noche upstream: la `c = 1000` de `blend_light`
/// (`src/light.h`) y el techo de `time_to_daynight_ratio`.
const RATIO_MAX: f32 = 1000.0;

/// Tabla de la curva suave de `src/daynightratio.h` (master y tag 5.7.0,
/// idénticas; port de `llight::daynight::VALUES`). Cada entrada es
/// `(tiempo upstream, razón 0..1000)`; simétrica alrededor del mediodía
/// (t = 12000) por el espejo `if (t > 12000.0f) t = 24000.0f - t;`.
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

/// Razón del sol (`0.175..=1.0`) para una hora del mundo normalizada
/// `0.0..=1.0` (`0.0` = medianoche, `0.5` = mediodía).
///
/// Valores fuera de rango se wrappean (`1.0` ≡ `0.0`); los no finitos caen en
/// medianoche (total, sin NaN: el shader recibe siempre un número bueno).
#[must_use]
pub fn sun_ratio(time: f32) -> f32 {
    ratio_at(time) / RATIO_MAX
}

/// Color de cielo/niebla para una razón solar `sun` (típicamente la salida de
/// [`sun_ratio`]): interpolación lineal [`NIGHT_SKY`]→[`DAY_SKY`]. `sun` se
/// clampa a `[0, 1]`; los no finitos caen en [`DAY_SKY`].
#[must_use]
pub fn sky_color(sun: f32) -> [f32; 4] {
    let t = if sun.is_finite() {
        sun.clamp(0.0, 1.0)
    } else {
        1.0
    };
    [
        NIGHT_SKY[0] + (DAY_SKY[0] - NIGHT_SKY[0]) * t,
        NIGHT_SKY[1] + (DAY_SKY[1] - NIGHT_SKY[1]) * t,
        NIGHT_SKY[2] + (DAY_SKY[2] - NIGHT_SKY[2]) * t,
        1.0,
    ]
}

/// Razón día/noche **suave** (rama `smooth` de `time_to_daynight_ratio`,
/// `src/daynightratio.h`) para un tiempo normalizado, con precisión f32
/// completa. Devuelve 175..=1000 (port literal de
/// `llight::daynight::ratio_at`; ver la tabla [`VALUES`]).
fn ratio_at(time: f32) -> f32 {
    // Normaliza a [0, 1) (no finito → 0.0) y pasa a unidades upstream.
    let t = if time.is_finite() {
        time.rem_euclid(1.0)
    } else {
        0.0
    } * DAY_UNITS;
    // Espeja la tarde sobre la mañana: la curva es simétrica alrededor del
    // mediodía (upstream: `if (t > 12000.0f) t = 24000.0f - t;`).
    let t = if t > 12000.0 { DAY_UNITS - t } else { t };
    // Plateau nocturno: `if (t <= 4625.0f) return values[0][1];` (175).
    if t <= 4625.0 {
        return VALUES[0].1;
    }
    // Plateau diurno: `else if (t >= 6125.0f) return 1000;`.
    if t >= 6125.0 {
        return RATIO_MAX;
    }
    // Interpolación lineal entre la tabla. Como t > 4625 = VALUES[1][0], el
    // primer punto por encima de t es >= VALUES[2][0], así que el par
    // (prev, next) es siempre válido.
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
    RATIO_MAX
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn noon_is_full_sun() {
        assert!(approx(sun_ratio(0.5), 1.0));
    }

    #[test]
    fn midnight_is_the_upstream_floor() {
        // El suelo de la curva upstream es 175 (17.5%), no 0.
        assert!(approx(sun_ratio(0.0), MIN_SUN_RATIO));
        assert!(approx(sun_ratio(1.0), MIN_SUN_RATIO)); // 1.0 ≡ 0.0
    }

    #[test]
    fn dawn_matches_the_table() {
        // t normalizado 0.25 = 6000 upstream: entre (5875, 875) y (6125,
        // 1000), mitad de camino → 937.5 → 0.9375.
        assert!(approx(sun_ratio(0.25), 0.9375));
        // 0.75 espeja 0.25 (simetría alrededor del mediodía).
        assert!(approx(sun_ratio(0.75), sun_ratio(0.25)));
    }

    #[test]
    fn night_plateau_and_wrap() {
        // Madrugada profunda: plateau nocturno (175).
        assert!(approx(sun_ratio(0.1), MIN_SUN_RATIO));
        // Wrap: 1.25 ≡ 0.25; -0.25 ≡ 0.75.
        assert!(approx(sun_ratio(1.25), sun_ratio(0.25)));
        assert!(approx(sun_ratio(-0.25), sun_ratio(0.75)));
        // No finito → medianoche.
        assert!(approx(sun_ratio(f32::NAN), MIN_SUN_RATIO));
        assert!(approx(sun_ratio(f32::INFINITY), MIN_SUN_RATIO));
    }

    #[test]
    fn monotone_from_midnight_to_noon() {
        // De 0.0 a 0.5 la razón nunca decrece (curva suave upstream).
        let mut prev = sun_ratio(0.0);
        let mut t = 1.0 / 24.0;
        while t <= 0.5 + 1e-6 {
            let cur = sun_ratio(t);
            assert!(cur >= prev - 1e-6, "t={t}: {cur} < {prev}");
            prev = cur;
            t += 1.0 / 24.0;
        }
        assert!(approx(prev, 1.0));
    }

    #[test]
    fn sky_color_endpoints_and_clamp() {
        // zip consume el array: los items son f32 (sin referencias).
        assert!(sky_color(1.0)
            .into_iter()
            .zip(DAY_SKY)
            .all(|(a, b)| approx(a, b)));
        assert!(sky_color(MIN_SUN_RATIO.min(0.0)) != sky_color(1.0));
        // Clamp: valores fuera de rango no producen NaN ni desbordan.
        let clamped = sky_color(5.0);
        assert!(clamped.iter().all(|c| c.is_finite()));
        assert!(approx(sky_color(f32::NAN)[0], DAY_SKY[0]));
    }
}
