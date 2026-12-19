//! Perfil del dispositivo para diagnóstico (Gate 0): propiedades del sistema
//! Android leídas vía FFI del NDK (`__system_property_get`), SIN JNI.
//!
//! # Por qué existe
//!
//! El diagnóstico a distancia del dispositivo del propietario (LAVA LZX407,
//! Android 12, GPU PowerVR/MTK mt6765) necesita saber ANTES de cualquier
//! intento GPU en qué hardware corre la app: modelo, fabricante, SoC
//! (`ro.hardware`, `ro.board.platform`), versión de Android y ABI. Esos datos
//! van en las primeras líneas del archivo de diagnóstico ([`crate::diag`]) y
//! permiten correlacionar un crash con el driver concreto del dispositivo.
//!
//! # Diseño testeable
//!
//! El formateo ([`format_profile`]) es puro y recibe la búsqueda de
//! propiedades como closure: se testea en host con propiedades falsas. La
//! lectura real ([`profile`], FFI de bionic) solo compila en Android.
//!
//! # Seguridad del FFI
//!
//! `__system_property_get` (bionic, estable desde API 1) copia como máximo
//! `PROP_VALUE_MAX - 1` (91) caracteres + NUL en el buffer del llamador; el
//! buffer de `android_property` es exactamente de 92 bytes
//! (`PROP_VALUE_MAX` de `system/core/properties.h`, constante ABI-estable).
//! No hay punteros ni memoria gestionada: solo un buffer de pila.

/// Tamaño del buffer de una propiedad del sistema (`PROP_VALUE_MAX` de
/// bionic: 92 bytes incluyendo el NUL; la función nunca escribe más).
#[cfg(target_os = "android")]
const PROP_BUFFER: usize = 92;

// Tipo del FFI de bionic (solo Android; el formateo puro de arriba no lo
// necesita y compila/testea en host sin él).
#[cfg(target_os = "android")]
use std::os::raw::c_char;

/// Propiedades leídas, en el orden en que aparecen en el log (las más
/// informativas primero: modelo → fabricante → SoC/plataforma → Android →
/// ABI).
const PROFILE_PROPERTIES: [&str; 9] = [
    "ro.product.model",
    "ro.product.manufacturer",
    "ro.product.device",
    "ro.product.board",
    "ro.board.platform",
    "ro.hardware",
    "ro.build.version.release",
    "ro.build.version.sdk",
    "ro.product.cpu.abi",
];

/// Formatea el perfil del dispositivo a una línea `clave=valor` unida por
/// espacios, a partir de una búsqueda de propiedades inyectable (pura:
/// testeable en host). Las propiedades ausentes o vacías se omiten.
#[must_use]
pub fn format_profile(get: impl Fn(&str) -> Option<String>) -> String {
    PROFILE_PROPERTIES
        .iter()
        .filter_map(|name| {
            get(name)
                .filter(|value| !value.is_empty())
                .map(|value| format!("{name}={value}"))
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Lee una propiedad del sistema Android vía `__system_property_get` (NDK /
/// bionic). Devuelve `None` si la propiedad no existe (la función devuelve 0)
/// o si el valor viene vacío.
#[cfg(target_os = "android")]
fn android_property(name: &str) -> Option<String> {
    use std::ffi::{CStr, CString};
    let cname = CString::new(name).ok()?;
    let mut buffer = [0 as c_char; PROP_BUFFER];
    // SAFETY: `cname.as_ptr()` es un CStr válido y `buffer` tiene el tamaño
    // contractado de PROP_VALUE_MAX (bionic nunca escribe más).
    let len = unsafe { __system_property_get(cname.as_ptr(), buffer.as_mut_ptr()) };
    if len == 0 {
        return None;
    }
    // SAFETY: bionic garantiza terminación NUL dentro de los PROP_VALUE_MAX
    // bytes del buffer cuando devuelve > 0.
    let value = unsafe { CStr::from_ptr(buffer.as_ptr()) }.to_string_lossy();
    Some(value.into_owned())
}

#[cfg(target_os = "android")]
extern "C" {
    #[link_name = "__system_property_get"]
    fn __system_property_get(name: *const c_char, value: *mut c_char) -> u32;
}

/// Perfil del dispositivo real (solo Android): las propiedades de
/// [`PROFILE_PROPERTIES`] con sus valores, o `None` si ninguna existe
/// (imposible en un dispositivo real; se defiende igual).
#[cfg(target_os = "android")]
#[must_use]
pub fn profile() -> Option<String> {
    let line = format_profile(android_property);
    if line.is_empty() {
        None
    } else {
        Some(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// Búsqueda falsa con un mapa de propiedades (las ausentes → `None`).
    fn fake(props: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        // Claves OWNED: el closure devuelto no captura el lifetime de `props`
        // (E0700 con claves prestizadas en un `impl Fn` de orden superior).
        let map: HashMap<String, String> = props
            .iter()
            .map(|&(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |name: &str| map.get(name).cloned()
    }

    #[test]
    fn profile_lists_the_documented_properties_in_order() {
        let line = format_profile(fake(&[
            ("ro.product.model", "LAVA LZX407"),
            ("ro.product.manufacturer", "LAVA"),
            ("ro.product.device", "LZX407"),
            ("ro.product.board", "mt6765"),
            ("ro.board.platform", "mt6765"),
            ("ro.hardware", "mt6765"),
            ("ro.build.version.release", "12"),
            ("ro.build.version.sdk", "31"),
            ("ro.product.cpu.abi", "arm64-v8a"),
        ]));
        // Orden documentado: modelo primero, ABI al final.
        assert!(line.starts_with("ro.product.model=LAVA LZX407"), "{line}");
        assert!(line.ends_with("ro.product.cpu.abi=arm64-v8a"), "{line}");
        // Las propiedades presentes aparecen.
        for key in [
            "ro.product.manufacturer=LAVA",
            "ro.build.version.release=12",
            "ro.build.version.sdk=31",
        ] {
            assert!(line.contains(key), "faltaba {key} en: {line}");
        }
    }

    #[test]
    fn profile_omits_missing_and_empty_properties() {
        // Dispositivo raro: sin board/platform/manufacturer.
        let line = format_profile(fake(&[
            ("ro.product.model", "TestDroid"),
            ("ro.product.board", ""),
            ("ro.hardware", "generic"),
        ]));
        assert_eq!(line, "ro.product.model=TestDroid ro.hardware=generic");
        assert!(!line.contains("board"), "{line}");
        assert!(!line.contains("manufacturer"), "{line}");
    }

    #[test]
    fn profile_with_nothing_is_empty() {
        let line = format_profile(fake(&[]));
        assert!(line.is_empty(), "{line}");
    }

    #[test]
    fn the_property_list_covers_the_gpu_diagnosis_needs() {
        // Gate 0: el perfil debe incluir lo que identifica el driver GPU
        // sospechoso (SoC/plataforma) y la versión de Android (el
        // comportamiento de permisos/empaquetado cambia entre versiones).
        for required in [
            "ro.hardware",
            "ro.board.platform",
            "ro.build.version.release",
            "ro.build.version.sdk",
            "ro.product.model",
        ] {
            assert!(
                PROFILE_PROPERTIES.contains(&required),
                "falta {required} en el perfil"
            );
        }
    }
}
