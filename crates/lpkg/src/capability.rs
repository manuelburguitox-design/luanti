//! Politica de capacidades.
//!
//! Un paquete declara capacidades en su manifiesto. [`summarize_capabilities`]
//! las clasifica en normales y peligrosas para que la UI pida consentimiento
//! explícito antes de activar el paquete. `lpkg` nunca activa capacidades
//! peligrosas por si solo.

use lmods::manifest::Capability;

/// Resumen de capacidades para la UI de consentimiento.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct CapabilitySummary {
    /// Capacidades normales (se pueden activar sin consentimiento especial).
    pub normal: Vec<String>,
    /// Capacidades peligrosas (requieren consentimiento explícito del
    /// usuario/servidor antes de activar).
    pub dangerous: Vec<String>,
}

/// Clasifica una lista de capacidades (nombres en cable, ej. `"node_read"`).
///
/// Las peligrosas son las que
/// [`Capability::is_dangerous`](lmods::manifest::Capability::is_dangerous)
/// marca: `engine_hooks` y `raw_shaders`. Las capacidades desconocidas se
/// tratan como normales (no se asume peligro sin evidencias).
pub fn summarize_capabilities(capabilities: &[String]) -> CapabilitySummary {
    let mut normal = Vec::new();
    let mut dangerous = Vec::new();
    for cap in capabilities {
        match Capability::parse(cap) {
            Ok(c) if c.is_dangerous() => dangerous.push(cap.clone()),
            _ => normal.push(cap.clone()),
        }
    }
    normal.sort();
    dangerous.sort();
    normal.dedup();
    dangerous.dedup();
    CapabilitySummary { normal, dangerous }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarize_classifies_dangerous() {
        let caps = vec![
            "node_read".to_string(),
            "engine_hooks".to_string(),
            "raw_shaders".to_string(),
            "chat".to_string(),
            "capacidad_desconocida".to_string(),
            "node_read".to_string(), // duplicado
        ];
        let summary = summarize_capabilities(&caps);
        assert_eq!(
            summary.normal,
            vec![
                "capacidad_desconocida".to_string(),
                "chat".to_string(),
                "node_read".to_string()
            ]
        );
        assert_eq!(
            summary.dangerous,
            vec!["engine_hooks".to_string(), "raw_shaders".to_string()]
        );
    }

    #[test]
    fn summarize_empty() {
        let summary = summarize_capabilities(&Vec::<String>::new());
        assert!(summary.normal.is_empty());
        assert!(summary.dangerous.is_empty());
    }

    #[test]
    fn all_capabilities_round_trip_classification() {
        for c in lmods::manifest::Capability::ALL {
            let summary = summarize_capabilities(&[c.as_str().to_string()]);
            if c.is_dangerous() {
                assert!(summary.dangerous.contains(&c.as_str().to_string()));
                assert!(summary.normal.is_empty());
            } else {
                assert!(summary.normal.contains(&c.as_str().to_string()));
                assert!(summary.dangerous.is_empty());
            }
        }
    }
}
