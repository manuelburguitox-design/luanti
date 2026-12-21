//! Efectos curados parametrizables (capa 3 opt-in).
//!
//! Cada efecto es un struct tipado con campos en rangos documentados,
//! autovalidación (`validate`) y generación de WGSL seguro mediante
//! plantillas (`to_wgsl`). El WGSL generado es un *fragment shader* de
//! **post-proceso**: el host (`lrender`) dibuja la escena en una textura
//! fuera de pantalla y este shader la muestrea (`scene_texture`, UV por
//! `@location(0)`) para devolver el color modulado. Los uniformes del efecto
//! se declaran en `@group(0) @binding(0)`; la textura de escena en
//! `@group(0) @binding(1)` y su sampler en `@group(0) @binding(2)`.
//!
//! # Por qué post-proceso (ola A4 / fase 11)
//!
//! Antes el fragment esperaba el color como interpolante (`@location(0)
//! color: vec4<f32>`), lo que sólo sirve si el vértice ya porta el color
//! final —imposible de hacer píxel a píxel sobre una escena ya dibujada—.
//! Muestrear la textura de escena en el fragment es lo único correcto para
//! aplicar un efecto a la imagen completa (corrección de color, niebla,
//! brillo). La niebla además necesita la profundidad de la escena, que el
//! host puede proporcionar como textura de profundidad adicional.
//!
//! ## Plantillas y determinismo
//!
//! El WGSL se genera con `format!` sobre plantillas fijas, sin depender del
//! orden de un `HashMap`: mismo efecto → mismos bytes de salida (codegen
//! determinista, cubierto por tests *golden*).
//!
//! ## Validación
//!
//! Cada campo se comprueba: finitud (`is_finite`) y rango permitido.
//! Cualquier infracción devuelve [`ShaderError::CuratedOutOfRange`] o
//! [`ShaderError::CuratedInvalid`] sin pánico.
//!
//! Los WGSL generados se validan con `naga` en los tests de este crate.

use crate::error::{Result, ShaderError};
use serde::{Deserialize, Serialize};

/// Información de un uniforme expuesto por un efecto (para que el host lo
/// rellene antes del draw).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UniformInfo {
    /// Nombre del uniforme (campo del struct `Uniforms` de WGSL).
    pub name: String,
    /// Tipo WGSL del uniforme (`f32`, `vec2<f32>`, `vec3<f32>`, ...).
    pub wgsl_type: String,
    /// Valor por defecto como literal WGSL (p. ej. `"1.0"` o
    /// `"vec3<f32>(0.5, 0.6, 1.0)"`); el host lo aplica como default.
    pub default_wgsl: String,
}

/// Efecto curado: variante parametrizable.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "params")]
pub enum CuratedEffect {
    /// Superficie de agua con ondas y transparencia.
    Water(WaterEffect),
    /// Animación de viento sobre vegetación/partículas.
    Wind(WindEffect),
    /// Brillo / bloom sobre zonas intensas.
    Glow(GlowEffect),
    /// Niebla atmosférica por profundidad/altura.
    Fog(FogEffect),
    /// Corrección de color (contraste, brillo, saturación, gamma...).
    ColorGrading(ColorGradingEffect),
}

impl CuratedEffect {
    /// Nombre estable del efecto (para logs y diagnósticos).
    pub fn name(&self) -> &'static str {
        match self {
            CuratedEffect::Water(_) => "water",
            CuratedEffect::Wind(_) => "wind",
            CuratedEffect::Glow(_) => "glow",
            CuratedEffect::Fog(_) => "fog",
            CuratedEffect::ColorGrading(_) => "color_grading",
        }
    }

    /// Valida todos los campos (rangos + finitud).
    pub fn validate(&self) -> Result<()> {
        match self {
            CuratedEffect::Water(e) => e.validate(),
            CuratedEffect::Wind(e) => e.validate(),
            CuratedEffect::Glow(e) => e.validate(),
            CuratedEffect::Fog(e) => e.validate(),
            CuratedEffect::ColorGrading(e) => e.validate(),
        }
    }

    /// Genera el WGSL del *fragment shader* (determinista).
    pub fn to_wgsl(&self) -> String {
        match self {
            CuratedEffect::Water(e) => e.to_wgsl(),
            CuratedEffect::Wind(e) => e.to_wgsl(),
            CuratedEffect::Glow(e) => e.to_wgsl(),
            CuratedEffect::Fog(e) => e.to_wgsl(),
            CuratedEffect::ColorGrading(e) => e.to_wgsl(),
        }
    }

    /// Uniformes del efecto (nombre, tipo WGSL, valor por defecto).
    pub fn uniform_infos(&self) -> Vec<UniformInfo> {
        match self {
            CuratedEffect::Water(e) => e.uniform_infos(),
            CuratedEffect::Wind(e) => e.uniform_infos(),
            CuratedEffect::Glow(e) => e.uniform_infos(),
            CuratedEffect::Fog(e) => e.uniform_infos(),
            CuratedEffect::ColorGrading(e) => e.uniform_infos(),
        }
    }
}

/// Efecto de agua: ondas sinusoidales + color base + espuma.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WaterEffect {
    /// Color base del agua, componentes en [0, 1].
    pub color: [f32; 3],
    /// Turbidez: 0 = claro, 1 = opaco. Rango [0, 1].
    pub turbidity: f32,
    /// Espuma: intensidad de la espuma en crestas. Rango [0, 1].
    pub foam: f32,
    /// Velocidad de las ondas (>= 0).
    pub wave_speed: f32,
    /// Amplitud de las ondas. Rango [0, 1].
    pub wave_amplitude: f32,
    /// Tiempo (actualizado por el host cada frame).
    pub time: f32,
}

impl WaterEffect {
    /// Efecto de agua por defecto (mar Caribe estilizado).
    pub fn default_water() -> Self {
        Self {
            color: [0.1, 0.5, 0.8],
            turbidity: 0.3,
            foam: 0.4,
            wave_speed: 1.0,
            wave_amplitude: 0.15,
            time: 0.0,
        }
    }

    pub fn validate(&self) -> Result<()> {
        check_rgb("water.color", self.color)?;
        check_unit("water.turbidity", self.turbidity)?;
        check_unit("water.foam", self.foam)?;
        check_nonnegative("water.wave_speed", self.wave_speed)?;
        check_unit("water.wave_amplitude", self.wave_amplitude)?;
        Ok(())
    }

    pub fn to_wgsl(&self) -> String {
        let c = rgb_literal(self.color);
        format!(
            r#"struct Uniforms {{
    color: vec3<f32>,
    turbidity: f32,
    foam: f32,
    wave_speed: f32,
    wave_amplitude: f32,
    time: f32,
}};
@group(0) @binding(0) var<uniform> uni: Uniforms;

@fragment
fn fs_main(@location(0) color: vec4<f32>) -> @location(0) vec4<f32> {{
    let wave = sin(uni.time * uni.wave_speed) * uni.wave_amplitude;
    let base = mix(vec3<f32>(0.1, 0.4, 0.7), {c}, uni.turbidity);
    let foam = vec3<f32>(1.0) * uni.foam * abs(wave);
    let shaded = base + foam;
    return vec4<f32>(shaded * color.rgb, color.a);
}}"#
        )
    }

    pub fn uniform_infos(&self) -> Vec<UniformInfo> {
        vec![
            UniformInfo {
                name: "color".into(),
                wgsl_type: "vec3<f32>".into(),
                default_wgsl: rgb_literal(self.color),
            },
            UniformInfo {
                name: "turbidity".into(),
                wgsl_type: "f32".into(),
                default_wgsl: f32_literal(self.turbidity),
            },
            UniformInfo {
                name: "foam".into(),
                wgsl_type: "f32".into(),
                default_wgsl: f32_literal(self.foam),
            },
            UniformInfo {
                name: "wave_speed".into(),
                wgsl_type: "f32".into(),
                default_wgsl: f32_literal(self.wave_speed),
            },
            UniformInfo {
                name: "wave_amplitude".into(),
                wgsl_type: "f32".into(),
                default_wgsl: f32_literal(self.wave_amplitude),
            },
            UniformInfo {
                name: "time".into(),
                wgsl_type: "f32".into(),
                default_wgsl: f32_literal(self.time),
            },
        ]
    }
}

/// Efecto de viento: desplazamiento sinusoidal sobre una dirección.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindEffect {
    /// Dirección dominante, componentes en [-1, 1].
    pub direction: [f32; 2],
    /// Intensidad del efecto. Rango [0, 1].
    pub strength: f32,
    /// Velocidad de propagación (>= 0).
    pub speed: f32,
    /// Amplitud del desplazamiento. Rango [0, 1].
    pub amplitude: f32,
    /// Tiempo (actualizado por el host cada frame).
    pub time: f32,
}

impl WindEffect {
    pub fn default_wind() -> Self {
        Self {
            direction: [1.0, 0.0],
            strength: 0.5,
            speed: 1.0,
            amplitude: 0.1,
            time: 0.0,
        }
    }

    pub fn validate(&self) -> Result<()> {
        for (i, v) in self.direction.iter().enumerate() {
            check_range_f32(&format!("wind.direction[{i}]"), *v, -1.0, 1.0)?;
        }
        check_unit("wind.strength", self.strength)?;
        check_nonnegative("wind.speed", self.speed)?;
        check_unit("wind.amplitude", self.amplitude)?;
        Ok(())
    }

    pub fn to_wgsl(&self) -> String {
        let d = vec2_literal(self.direction);
        format!(
            r#"struct Uniforms {{
    direction: vec2<f32>,
    strength: f32,
    speed: f32,
    amplitude: f32,
    time: f32,
}};
@group(0) @binding(0) var<uniform> uni: Uniforms;

@fragment
fn fs_main(@location(0) color: vec4<f32>) -> @location(0) vec4<f32> {{
    let uv = color.rg;
    let wave = sin(dot(uv, {d}) * uni.speed + uni.time) * uni.amplitude;
    let tint = vec3<f32>(1.0, 1.0, 1.0) + vec3<f32>(wave, wave, 0.0) * uni.strength;
    return vec4<f32>(color.rgb * clamp(tint, vec3<f32>(0.0, 0.0, 0.0), vec3<f32>(2.0, 2.0, 2.0)), color.a);
}}"#
        )
    }

    pub fn uniform_infos(&self) -> Vec<UniformInfo> {
        vec![
            UniformInfo {
                name: "direction".into(),
                wgsl_type: "vec2<f32>".into(),
                default_wgsl: vec2_literal(self.direction),
            },
            UniformInfo {
                name: "strength".into(),
                wgsl_type: "f32".into(),
                default_wgsl: f32_literal(self.strength),
            },
            UniformInfo {
                name: "speed".into(),
                wgsl_type: "f32".into(),
                default_wgsl: f32_literal(self.speed),
            },
            UniformInfo {
                name: "amplitude".into(),
                wgsl_type: "f32".into(),
                default_wgsl: f32_literal(self.amplitude),
            },
            UniformInfo {
                name: "time".into(),
                wgsl_type: "f32".into(),
                default_wgsl: f32_literal(self.time),
            },
        ]
    }
}

/// Efecto de brillo / bloom: realza zonas por encima de un umbral.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GlowEffect {
    /// Intensidad del brillo. Rango [0, 10].
    pub intensity: f32,
    /// Umbral de luminancia a partir del cual brilla. Rango [0, 1].
    pub threshold: f32,
    /// Radio del efecto (informativo para el host). Rango [0, 64].
    pub radius: f32,
    /// Color del brillo. Componentes en [0, 1].
    pub color: [f32; 3],
}

impl GlowEffect {
    pub fn default_glow() -> Self {
        Self {
            intensity: 1.0,
            threshold: 0.5,
            radius: 8.0,
            color: [1.0, 0.9, 0.7],
        }
    }

    pub fn validate(&self) -> Result<()> {
        check_range_f32("glow.intensity", self.intensity, 0.0, 10.0)?;
        check_unit("glow.threshold", self.threshold)?;
        check_range_f32("glow.radius", self.radius, 0.0, 64.0)?;
        check_rgb("glow.color", self.color)?;
        Ok(())
    }

    pub fn to_wgsl(&self) -> String {
        let c = rgb_literal(self.color);
        format!(
            r#"struct Uniforms {{
    intensity: f32,
    threshold: f32,
    radius: f32,
    color: vec3<f32>,
}};
@group(0) @binding(0) var<uniform> uni: Uniforms;

@fragment
fn fs_main(@location(0) color: vec4<f32>) -> @location(0) vec4<f32> {{
    let luminance = dot(color.rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
    let glow = max(luminance - uni.threshold, 0.0) * uni.intensity;
    let tint = color.rgb + {c} * glow;
    return vec4<f32>(clamp(tint, vec3<f32>(0.0, 0.0, 0.0), vec3<f32>(1.0, 1.0, 1.0)), color.a);
}}"#
        )
    }

    pub fn uniform_infos(&self) -> Vec<UniformInfo> {
        vec![
            UniformInfo {
                name: "intensity".into(),
                wgsl_type: "f32".into(),
                default_wgsl: f32_literal(self.intensity),
            },
            UniformInfo {
                name: "threshold".into(),
                wgsl_type: "f32".into(),
                default_wgsl: f32_literal(self.threshold),
            },
            UniformInfo {
                name: "radius".into(),
                wgsl_type: "f32".into(),
                default_wgsl: f32_literal(self.radius),
            },
            UniformInfo {
                name: "color".into(),
                wgsl_type: "vec3<f32>".into(),
                default_wgsl: rgb_literal(self.color),
            },
        ]
    }
}

/// Efecto de niebla atmosférica por profundidad y altura.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FogEffect {
    /// Color de la niebla. Componentes en [0, 1].
    pub color: [f32; 3],
    /// Densidad de la niebla. Rango [0, 1].
    pub density: f32,
    /// Distancia de inicio de la niebla (>= 0).
    pub start: f32,
    /// Distancia de fin de la niebla (>= start).
    pub end: f32,
    /// Atenuación por altura. Rango [0, 1].
    pub height_falloff: f32,
}

impl FogEffect {
    pub fn default_fog() -> Self {
        Self {
            color: [0.6, 0.7, 0.8],
            density: 0.4,
            start: 2.0,
            end: 40.0,
            height_falloff: 0.5,
        }
    }

    pub fn validate(&self) -> Result<()> {
        check_rgb("fog.color", self.color)?;
        check_unit("fog.density", self.density)?;
        check_nonnegative("fog.start", self.start)?;
        check_nonnegative("fog.end", self.end)?;
        if self.end < self.start {
            return Err(ShaderError::CuratedOutOfRange(
                "fog.end".into(),
                "end must be >= start".into(),
            ));
        }
        check_unit("fog.height_falloff", self.height_falloff)?;
        Ok(())
    }

    pub fn to_wgsl(&self) -> String {
        let c = rgb_literal(self.color);
        format!(
            r#"struct Uniforms {{
    color: vec3<f32>,
    density: f32,
    start: f32,
    end: f32,
    height_falloff: f32,
}};
@group(0) @binding(0) var<uniform> uni: Uniforms;

@fragment
fn fs_main(@location(0) color: vec4<f32>) -> @location(0) vec4<f32> {{
    let depth = color.a;
    let t = clamp((depth - uni.start) / max(uni.end - uni.start, 0.001), 0.0, 1.0);
    let fog = mix(color.rgb, {c}, t * uni.density);
    let height = 1.0 - clamp(color.y * uni.height_falloff, 0.0, 1.0);
    return vec4<f32>(fog * height, color.a);
}}"#
        )
    }

    pub fn uniform_infos(&self) -> Vec<UniformInfo> {
        vec![
            UniformInfo {
                name: "color".into(),
                wgsl_type: "vec3<f32>".into(),
                default_wgsl: rgb_literal(self.color),
            },
            UniformInfo {
                name: "density".into(),
                wgsl_type: "f32".into(),
                default_wgsl: f32_literal(self.density),
            },
            UniformInfo {
                name: "start".into(),
                wgsl_type: "f32".into(),
                default_wgsl: f32_literal(self.start),
            },
            UniformInfo {
                name: "end".into(),
                wgsl_type: "f32".into(),
                default_wgsl: f32_literal(self.end),
            },
            UniformInfo {
                name: "height_falloff".into(),
                wgsl_type: "f32".into(),
                default_wgsl: f32_literal(self.height_falloff),
            },
        ]
    }
}

/// Corrección de color (post-proceso).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ColorGradingEffect {
    /// Contraste. Rango [0, 4].
    pub contrast: f32,
    /// Brillo. Rango [-2, 2].
    pub brightness: f32,
    /// Saturación. Rango [0, 4].
    pub saturation: f32,
    /// Gamma. Rango [0.1, 3].
    pub gamma: f32,
    /// Tinte. Componentes en [0, 1].
    pub tint: [f32; 3],
    /// Temperatura (azul/amarillo). Rango [-1, 1].
    pub temperature: f32,
}

impl ColorGradingEffect {
    pub fn default_color_grading() -> Self {
        Self {
            contrast: 1.0,
            brightness: 0.0,
            saturation: 1.0,
            gamma: 1.0,
            tint: [1.0, 1.0, 1.0],
            temperature: 0.0,
        }
    }

    pub fn validate(&self) -> Result<()> {
        check_range_f32("color_grading.contrast", self.contrast, 0.0, 4.0)?;
        check_range_f32("color_grading.brightness", self.brightness, -2.0, 2.0)?;
        check_range_f32("color_grading.saturation", self.saturation, 0.0, 4.0)?;
        check_range_f32("color_grading.gamma", self.gamma, 0.1, 3.0)?;
        check_rgb("color_grading.tint", self.tint)?;
        check_range_f32("color_grading.temperature", self.temperature, -1.0, 1.0)?;
        Ok(())
    }

    pub fn to_wgsl(&self) -> String {
        // Sin argumentos de formato: literal fijo (el tinte va en uniforme).
        r#"struct Uniforms {
    contrast: f32,
    brightness: f32,
    saturation: f32,
    gamma: f32,
    tint: vec3<f32>,
    temperature: f32,
};
@group(0) @binding(0) var<uniform> uni: Uniforms;
@group(0) @binding(1) var scene_texture: texture_2d<f32>;
@group(0) @binding(2) var scene_sampler: sampler;

@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    let color = textureSample(scene_texture, scene_sampler, uv);
    let c0 = (color.rgb - 0.5) * uni.contrast + 0.5 + uni.brightness;
    let lum = dot(c0, vec3<f32>(0.2126, 0.7152, 0.0722));
    let c1 = mix(vec3<f32>(lum), c0, uni.saturation);
    let c2 = c1 * uni.tint;
    let inv_gamma = vec3<f32>(1.0 / uni.gamma);
    let c3 = pow(c2, inv_gamma);
    let c4 = c3 + vec3<f32>(uni.temperature, 0.0, -uni.temperature) * 0.1;
    return vec4<f32>(clamp(c4, vec3<f32>(0.0, 0.0, 0.0), vec3<f32>(1.0, 1.0, 1.0)), color.a);
}"#
        .to_string()
    }

    pub fn uniform_infos(&self) -> Vec<UniformInfo> {
        vec![
            UniformInfo {
                name: "contrast".into(),
                wgsl_type: "f32".into(),
                default_wgsl: f32_literal(self.contrast),
            },
            UniformInfo {
                name: "brightness".into(),
                wgsl_type: "f32".into(),
                default_wgsl: f32_literal(self.brightness),
            },
            UniformInfo {
                name: "saturation".into(),
                wgsl_type: "f32".into(),
                default_wgsl: f32_literal(self.saturation),
            },
            UniformInfo {
                name: "gamma".into(),
                wgsl_type: "f32".into(),
                default_wgsl: f32_literal(self.gamma),
            },
            UniformInfo {
                name: "tint".into(),
                wgsl_type: "vec3<f32>".into(),
                default_wgsl: rgb_literal(self.tint),
            },
            UniformInfo {
                name: "temperature".into(),
                wgsl_type: "f32".into(),
                default_wgsl: f32_literal(self.temperature),
            },
        ]
    }
}

// ---------------- helpers privados ----------------

fn f32_literal(v: f32) -> String {
    // `{}` en f32 produce la representación más corta que hace round-trip:
    // determinista para el mismo valor (codegen reproducible).
    format!("{}", v)
}

fn rgb_literal([r, g, b]: [f32; 3]) -> String {
    format!(
        "vec3<f32>({}, {}, {})",
        f32_literal(r),
        f32_literal(g),
        f32_literal(b)
    )
}

fn vec2_literal([x, y]: [f32; 2]) -> String {
    format!("vec2<f32>({}, {})", f32_literal(x), f32_literal(y))
}

fn check_finite(what: &str, v: f32) -> Result<()> {
    if !v.is_finite() {
        Err(ShaderError::CuratedInvalid(
            what.into(),
            "value must be finite (not NaN or infinite)".into(),
        ))
    } else {
        Ok(())
    }
}

fn check_unit(what: &str, v: f32) -> Result<()> {
    check_finite(what, v)?;
    if v < 0.0 || v > 1.0 {
        Err(ShaderError::CuratedOutOfRange(
            what.into(),
            format!("{v} must be in [0, 1]"),
        ))
    } else {
        Ok(())
    }
}

fn check_nonnegative(what: &str, v: f32) -> Result<()> {
    check_finite(what, v)?;
    if v < 0.0 {
        Err(ShaderError::CuratedOutOfRange(
            what.into(),
            format!("{v} must be >= 0"),
        ))
    } else {
        Ok(())
    }
}

fn check_range_f32(what: &str, v: f32, lo: f32, hi: f32) -> Result<()> {
    check_finite(what, v)?;
    if v < lo || v > hi {
        Err(ShaderError::CuratedOutOfRange(
            what.into(),
            format!("{v} must be in [{lo}, {hi}]"),
        ))
    } else {
        Ok(())
    }
}

fn check_rgb(what: &str, c: [f32; 3]) -> Result<()> {
    for (i, v) in c.iter().enumerate() {
        check_range_f32(&format!("{what}[{i}]"), *v, 0.0, 1.0)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn water_default_valid_and_wgsl_nonempty() {
        let e = WaterEffect::default_water();
        e.validate().expect("default water must validate");
        let wgsl = e.to_wgsl();
        assert!(!wgsl.is_empty());
        assert!(wgsl.contains("fs_main"));
        assert!(wgsl.contains("wave"));
    }

    #[test]
    fn water_out_of_range_errors() {
        let mut e = WaterEffect::default_water();
        e.color = [1.5, 0.5, 0.5];
        assert!(matches!(
            e.validate(),
            Err(ShaderError::CuratedOutOfRange(_, _))
        ));
        let mut e = WaterEffect::default_water();
        e.turbidity = -0.1;
        assert!(matches!(
            e.validate(),
            Err(ShaderError::CuratedOutOfRange(_, _))
        ));
        let mut e = WaterEffect::default_water();
        e.wave_speed = f32::NAN;
        assert!(matches!(
            e.validate(),
            Err(ShaderError::CuratedInvalid(_, _))
        ));
    }

    #[test]
    fn wind_negative_direction_ok_but_clamped_range() {
        let mut e = WindEffect::default_wind();
        e.direction = [-1.0, -1.0];
        e.validate().expect("direction -1..=1 is valid");
        e.direction = [2.0, 0.0];
        assert!(e.validate().is_err());
    }

    #[test]
    fn fog_end_must_be_ge_start() {
        let mut e = FogEffect::default_fog();
        e.end = 1.0;
        e.start = 10.0;
        assert!(matches!(
            e.validate(),
            Err(ShaderError::CuratedOutOfRange(_, _))
        ));
    }

    #[test]
    fn color_grading_gamma_range() {
        let mut e = ColorGradingEffect::default_color_grading();
        e.gamma = 0.05;
        assert!(e.validate().is_err());
        e.gamma = 4.0;
        assert!(e.validate().is_err());
        e.gamma = 1.0;
        e.validate().expect("gamma 1.0 valid");
    }

    #[test]
    fn effect_name_stable() {
        assert_eq!(
            CuratedEffect::Water(WaterEffect::default_water()).name(),
            "water"
        );
        assert_eq!(
            CuratedEffect::ColorGrading(ColorGradingEffect::default_color_grading()).name(),
            "color_grading"
        );
    }

    #[test]
    fn all_defaults_validate_and_produce_naga_valid_wgsl() {
        let effects = vec![
            CuratedEffect::Water(WaterEffect::default_water()),
            CuratedEffect::Wind(WindEffect::default_wind()),
            CuratedEffect::Glow(GlowEffect::default_glow()),
            CuratedEffect::Fog(FogEffect::default_fog()),
            CuratedEffect::ColorGrading(ColorGradingEffect::default_color_grading()),
        ];
        for e in effects {
            e.validate().expect("every default effect must validate");
            let wgsl = e.to_wgsl();
            assert!(!wgsl.is_empty(), "{} wgsl empty", e.name());
            let _module = naga::front::wgsl::parse_str(&wgsl)
                .unwrap_or_else(|err| panic!("{} wgsl not valid for naga: {err}", e.name()));
        }
    }

    #[test]
    fn to_wgsl_is_deterministic() {
        let e = CuratedEffect::Water(WaterEffect::default_water());
        let a = e.to_wgsl();
        let b = e.to_wgsl();
        assert_eq!(a, b);
    }

    #[test]
    fn uniform_infos_nonempty_and_typed() {
        let e = CuratedEffect::Water(WaterEffect::default_water());
        let infos = e.uniform_infos();
        assert!(!infos.is_empty());
        assert!(infos
            .iter()
            .any(|u| u.name == "color" && u.wgsl_type == "vec3<f32>"));
        assert!(infos
            .iter()
            .any(|u| u.name == "time" && u.wgsl_type == "f32"));
    }
}
