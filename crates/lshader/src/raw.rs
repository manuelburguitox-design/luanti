//! WGSL crudo con consentimiento explícito (capa 3 opt-in).
//!
//! El WGSL crudo solo se admite cuando [`crate::policy::ShaderPolicy`] tiene
//! `raw_consent == true` (capacidad `raw_shaders` *más* consentimiento
//! explícito del usuario/servidor). Se rechazan claramente:
//! origen vacío, bytes NUL, bytes de control no permitidos y tamaño
//! excesivo. Cuando falta el consentimiento, se devuelve
//! [`crate::error::ShaderError::RawConsentRequired`] antes de tocar el WGSL.

use crate::error::{Result, ShaderError};
use crate::policy::ShaderPolicy;

/// Origen de WGSL crudo proporcionado por el usuario/mod.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawWgsl {
    /// Código WGSL tal cual lo proporcionó el usuario.
    pub source: String,
}

impl RawWgsl {
    pub fn new(source: impl Into<String>) -> Self {
        Self {
            source: source.into(),
        }
    }

    /// Longitud en bytes (UTF-8).
    pub fn len_bytes(&self) -> usize {
        self.source.len()
    }

    pub fn is_empty(&self) -> bool {
        self.source.is_empty()
    }
}

/// Bytes de control permitidos en WGSL crudo (además de imprimibles UTF-8):
/// tabulación, salto de línea y retorno de carro.
const CONTROL_WHITELIST: &[u8] = &[0x09, 0x0A, 0x0D];

/// Valida un WGSL crudo según la política. Devuelve el `RawWgsl` si pasa
/// todas las comprobaciones, o un [`crate::error::ShaderError`] si falla.
///
/// Nunca hace pánico.
pub fn validate_raw(policy: &ShaderPolicy, raw: &RawWgsl) -> Result<RawWgsl> {
    if !policy.raw_allowed() {
        return Err(ShaderError::RawConsentRequired);
    }

    if raw.is_empty() {
        return Err(ShaderError::RawEmpty);
    }

    let bytes = raw.source.as_bytes();
    if bytes.len() > policy.limits.max_raw_bytes {
        return Err(ShaderError::RawTooLarge(
            bytes.len(),
            policy.limits.max_raw_bytes,
        ));
    }

    for (i, &b) in bytes.iter().enumerate() {
        if b == 0x00 {
            return Err(ShaderError::RawContainsNul);
        }
        if b < 0x20 && !CONTROL_WHITELIST.contains(&b) {
            return Err(ShaderError::RawInvalidByte(i));
        }
        // Byte no-ASCII (>= 0x80) se permite solo como parte de UTF-8
        // válido (as_bytes ya garantiza que el string es UTF-8 válido).
    }

    Ok(raw.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::ShaderPolicy;

    #[test]
    fn raw_rejected_without_consent() {
        let policy = ShaderPolicy::deny_raw();
        let raw = RawWgsl::new(
            "@fragment fn main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }",
        );
        let err = validate_raw(&policy, &raw).unwrap_err();
        assert!(matches!(err, ShaderError::RawConsentRequired));
    }

    #[test]
    fn raw_accepted_with_consent_and_valid() {
        let policy = ShaderPolicy::allow_raw(crate::limits::ShaderLimits::default());
        let raw = RawWgsl::new(
            "@fragment\nfn fs_main(@location(0) color: vec4<f32>) -> @location(0) vec4<f32> {\n    return color;\n}\n",
        );
        let out = validate_raw(&policy, &raw).expect("valid raw WGSL with consent");
        assert_eq!(out.source, raw.source);
    }

    #[test]
    fn raw_empty_rejected() {
        let policy = ShaderPolicy::allow_raw(crate::limits::ShaderLimits::default());
        let err = validate_raw(&policy, &RawWgsl::new("")).unwrap_err();
        assert!(matches!(err, ShaderError::RawEmpty));
    }

    #[test]
    fn raw_nul_rejected() {
        let policy = ShaderPolicy::allow_raw(crate::limits::ShaderLimits::default());
        let raw = RawWgsl::new("valid;\u{0}more");
        let err = validate_raw(&policy, &raw).unwrap_err();
        assert!(matches!(err, ShaderError::RawContainsNul));
    }

    #[test]
    fn raw_control_byte_rejected() {
        let policy = ShaderPolicy::allow_raw(crate::limits::ShaderLimits::default());
        let raw = RawWgsl::new("valid;\u{0b}more"); // tabulador vertical
        let err = validate_raw(&policy, &raw).unwrap_err();
        assert!(matches!(err, ShaderError::RawInvalidByte(_)));
    }

    #[test]
    fn raw_tabs_and_newlines_allowed() {
        let policy = ShaderPolicy::allow_raw(crate::limits::ShaderLimits::default());
        let raw = RawWgsl::new("@fragment\n\tfn x() {\n}\n");
        validate_raw(&policy, &raw).expect("tabs/newlines allowed");
    }

    #[test]
    fn raw_oversize_rejected() {
        let limits = crate::limits::ShaderLimits {
            max_raw_bytes: 10,
            ..Default::default()
        };
        let policy = ShaderPolicy::allow_raw(limits);
        let raw = RawWgsl::new("this is way more than 10 bytes");
        let err = validate_raw(&policy, &raw).unwrap_err();
        assert!(matches!(err, ShaderError::RawTooLarge(_, _)));
    }

    #[test]
    fn raw_len_and_empty() {
        let raw = RawWgsl::new("abc");
        assert_eq!(raw.len_bytes(), 3);
        assert!(!raw.is_empty());
        assert!(RawWgsl::new("").is_empty());
    }
}
