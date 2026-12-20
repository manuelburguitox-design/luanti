/// Política de shaders (capa 3 opt-in).
///
/// La política encapsula la decisión de consentimiento para WGSL crudo y los
/// límites de seguridad. Viene **apagada por defecto** (`raw_consent =
/// false`): sin consentimiento explícito del usuario, el WGSL crudo se
/// rechaza con [`ShaderError::RawConsentRequired`].
use crate::limits::ShaderLimits;

/// Política de shaders.
///
/// `raw_consent` equivale a la capacidad `raw_shaders` *más* el consentimiento
/// explícito del usuario/servidor. Solo cuando es `true` se admite WGSL
/// crudo (y aun así dentro de los límites de [`ShaderLimits`]).
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct ShaderPolicy {
    /// Consentimiento explícito para WGSL crudo.
    ///
    /// Default: `false` (opt-in). Cuando `false`, cualquier origen
    /// `ShaderSource::Raw` se rechaza antes de tocar el WGSL.
    pub raw_consent: bool,
    /// Límites de seguridad aplicados a efectos, DSL y WGSL crudo.
    #[serde(default)]
    pub limits: ShaderLimits,
}

impl ShaderPolicy {
    /// Política denegatoria: ningún WGSL crudo, límites seguros por defecto.
    pub fn deny_raw() -> Self {
        Self {
            raw_consent: false,
            limits: ShaderLimits::safe_defaults(),
        }
    }

    /// Política con consentimiento: WGSL crudo permitido dentro de límites.
    pub fn allow_raw(limits: ShaderLimits) -> Self {
        Self {
            raw_consent: true,
            limits,
        }
    }

    /// Devuelve `true` si el WGSL crudo está habilitado.
    pub fn raw_allowed(&self) -> bool {
        self.raw_consent
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_denies_raw() {
        let p = ShaderPolicy::default();
        assert!(!p.raw_allowed());
    }

    #[test]
    fn deny_raw_is_denying() {
        assert!(!ShaderPolicy::deny_raw().raw_allowed());
    }

    #[test]
    fn allow_raw_permits() {
        let p = ShaderPolicy::allow_raw(ShaderLimits::default());
        assert!(p.raw_allowed());
    }
}
