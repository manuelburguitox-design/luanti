//! Política de fallback de backends GPU para el bootstrap (pura, testeable
//! SIN GPU).
//!
//! Sospechoso #1 de la pantalla negra en algunos dispositivos (p. ej. el
//! driver Vulkan de MTK mt6765): el bootstrap con el `wgpu::Instance`
//! original (Vulkan + GLES) devuelve `Err`. La política de arranque de la
//! app (landroid) es:
//!
//! 1. Intentar el bootstrap con el instance original.
//! 2. Si falla (CUALQUIER variante): loguear el error exacto e intentar
//!    UNA vez con un instance nuevo de SOLO GLES (`wgpu::Backends::GL`).
//! 3. Si el segundo también falla: loguear y degradar (pantalla negra +
//!    logs; cero pánico — política loguear-y-degradar de la app).
//!
//! [`bootstrap_with_fallback`] implementa esa política de forma genérica
//! (los "intentos de bootstrap" son callables inyectables), de modo que el
//! flujo completo se testea en host sin GPU. [`FallbackError`] conserva
//! AMBOS errores para loguearlos.

/// Ambos intentos de bootstrap fallaron: conserva el error exacto de cada
/// uno (para loguear variante + mensaje en el archivo de diagnóstico).
#[derive(Debug, thiserror::Error)]
#[error("bootstrap failed on every backend (primary: {primary}; fallback: {fallback})")]
pub struct FallbackError<E> {
    /// Error del primer intento (backends originales).
    pub primary: E,
    /// Error del segundo intento (backends de fallback, p. ej. solo GLES).
    pub fallback: E,
}

/// Ejecuta el bootstrap con fallback de backends:
///
/// 1. Llama `primary` (intento con el instance original).
/// 2. Si devuelve `Err(err)`: invoca `on_error(&err)` (hook de logueo del
///    error exacto) y llama `fallback` **una sola vez** (intento con los
///    backends de respaldo).
/// 3. Si el fallback también falla: [`FallbackError`] con ambos errores.
///
/// Genérico sobre el valor de éxito `T` (en la app real es el
/// `lrender::Renderer`; en los tests, cualquier tipo) y sobre el error
/// `E`: los intentos son callables inyectables, así que la política se
/// testea sin GPU. No paniquea: solo propaga los `Err` de los callables.
pub fn bootstrap_with_fallback<T, E>(
    primary: impl FnOnce() -> Result<T, E>,
    on_error: impl FnOnce(&E),
    fallback: impl FnOnce() -> Result<T, E>,
) -> Result<T, FallbackError<E>> {
    match primary() {
        Ok(value) => Ok(value),
        Err(primary_error) => {
            on_error(&primary_error);
            fallback().map_err(|fallback_error| FallbackError {
                primary: primary_error,
                fallback: fallback_error,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    /// Error de prueba (Display + Debug + Error, como los reales).
    #[derive(Debug, thiserror::Error)]
    #[error("test error {0}")]
    struct TestError(String);

    /// Estado compartido de los callables inyectados (conteos de llamadas).
    #[derive(Default)]
    struct Calls {
        primary: u32,
        fallback: u32,
        logged: Vec<String>,
    }

    type Shared = Rc<RefCell<Calls>>;

    #[test]
    fn primary_success_skips_fallback() {
        let calls: Shared = Rc::default();
        let result = bootstrap_with_fallback(
            {
                let calls = Rc::clone(&calls);
                move || {
                    calls.borrow_mut().primary += 1;
                    Ok::<_, TestError>("renderer-vulkan")
                }
            },
            {
                let calls = Rc::clone(&calls);
                move |err: &TestError| calls.borrow_mut().logged.push(err.to_string())
            },
            {
                let calls = Rc::clone(&calls);
                move || {
                    calls.borrow_mut().fallback += 1;
                    Ok::<_, TestError>("renderer-gl")
                }
            },
        );
        assert_eq!(result.unwrap(), "renderer-vulkan");
        assert_eq!(calls.borrow().primary, 1);
        assert_eq!(calls.borrow().fallback, 0);
        assert!(calls.borrow().logged.is_empty());
    }

    #[test]
    fn primary_failure_retries_fallback_exactly_once() {
        let calls: Shared = Rc::default();
        let result = bootstrap_with_fallback(
            {
                let calls = Rc::clone(&calls);
                move || {
                    calls.borrow_mut().primary += 1;
                    Err(TestError("no GPU adapter available".into()))
                }
            },
            {
                let calls = Rc::clone(&calls);
                move |err: &TestError| calls.borrow_mut().logged.push(err.to_string())
            },
            {
                let calls = Rc::clone(&calls);
                move || {
                    calls.borrow_mut().fallback += 1;
                    Ok::<_, TestError>("renderer-gl")
                }
            },
        );
        assert_eq!(result.unwrap(), "renderer-gl");
        assert_eq!(calls.borrow().primary, 1);
        // El fallback se intenta UNA vez (no en bucle).
        assert_eq!(calls.borrow().fallback, 1);
        // El error exacto del intento primario pasó por el hook de logueo.
        assert_eq!(
            calls.borrow().logged,
            ["test error no GPU adapter available".to_string()]
        );
    }

    #[test]
    fn both_failures_report_both_errors() {
        let result = bootstrap_with_fallback(
            || Err::<(), _>(TestError("vulkan roto".into())),
            |_| {},
            || Err(TestError("gles también roto".into())),
        );
        let err = result.unwrap_err();
        assert_eq!(err.primary.0, "vulkan roto");
        assert_eq!(err.fallback.0, "gles también roto");
        // El Display de ambos errores llega al log (loguear-y-degradar).
        let text = err.to_string();
        assert!(text.contains("vulkan roto"), "{text}");
        assert!(text.contains("gles también roto"), "{text}");
    }
}
