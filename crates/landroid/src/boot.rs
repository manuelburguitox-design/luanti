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
//!
//! # Backoff REAL de reintentos (fix del spin de GPU, 2026-12-18)
//!
//! Cuando TODOS los backends fallan, la app reintenta el bootstrap en
//! segundo plano. El throttle viejo contaba FRAMES (60) y en el dispositivo
//! real (log del propietario, LAVA LZX407) el bucle de redraw sin surface
//! configurada NO lo pacea el vsync: los reintentos salían cada ~150 ms —
//! un spin de GPU fallando que quema CPU/batería. El backoff nuevo
//! ([`boot_retry_delay`] + [`boot_retry_exhausted`]) es por TIEMPO (2 s,
//! 3 s, 4 s, 5 s) y se rinde tras [`BOOT_RETRY_MAX_ATTEMPTS`] fallos
//! consecutivos hasta el próximo `Resumed` (log claro). Puro y testeable
//! en host; el state machine que lo aplica vive en el módulo `app`
//! (cfg android).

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

/// Máximo de intentos consecutivos de bootstrap (el `Resumed` inicial +
/// reintentos) antes de rendirse hasta el próximo `Resumed`: log claro de
/// cierre + cero spin en segundo plano (CPU/batería). Con
/// [`boot_retry_delay`], el ciclo completo dura ~14 s (2+3+4+5) y deja el
/// diagnóstico exacto en el archivo.
pub const BOOT_RETRY_MAX_ATTEMPTS: u32 = 5;

/// Tope del backoff de reintentos, en segundos (schedule documentado:
/// 2 s, 3 s, 4 s, 5 s — lineal hasta el tope).
pub const BOOT_RETRY_DELAY_CAP_SECS: u32 = 5;

/// Backoff REAL (por TIEMPO, no por frames) antes del intento de retry
/// `attempt` (1-based; el intento 1 es el `Resumed` inicial, sin espera):
/// 2 s, 3 s, 4 s, 5 s (tope; cualquier `attempt` mayor satura).
///
/// ¿Por qué por tiempo? El throttle viejo de la app contaba frames y en el
/// dispositivo real (log del propietario, 2026-12-18) el bucle de redraw
/// sin surface configurada NO lo pacea el vsync: los reintentos salían cada
/// ~150 ms — spin de GPU fallando. Un `Instant` no depende del rate del
/// loop (ver el módulo).
#[must_use]
pub fn boot_retry_delay(attempt: u32) -> std::time::Duration {
    let secs = attempt.clamp(2, BOOT_RETRY_DELAY_CAP_SECS);
    std::time::Duration::from_secs(u64::from(secs))
}

/// ¿Se agotaron los reintentos? Tras [`BOOT_RETRY_MAX_ATTEMPTS`] fallos
/// consecutivos la app deja de reintentar hasta el próximo `Resumed` (que
/// resetea el contador: cada resume tiene presupuesto fresco).
#[must_use]
pub fn boot_retry_exhausted(failed_attempts: u32) -> bool {
    failed_attempts >= BOOT_RETRY_MAX_ATTEMPTS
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

    // --- Backoff REAL de reintentos (fix del spin de GPU) ---

    #[test]
    fn retry_delay_schedule_is_two_to_five_seconds() {
        // Schedule documentado: 2 s, 3 s, 4 s, 5 s (tope).
        assert_eq!(boot_retry_delay(2).as_secs(), 2);
        assert_eq!(boot_retry_delay(3).as_secs(), 3);
        assert_eq!(boot_retry_delay(4).as_secs(), 4);
        assert_eq!(boot_retry_delay(5).as_secs(), 5);
        // Saturación: cualquier intento mayor se queda en el tope (el
        // state machine no llega a pedirlos, pero la fn es total).
        assert_eq!(boot_retry_delay(6).as_secs(), 5);
        assert_eq!(boot_retry_delay(u32::MAX).as_secs(), 5);
        // Attempts degenerados (0/1: el inicial no se programmea) → el
        // mínimo del schedule (nunca 0 s: ni un spin instantáneo).
        assert_eq!(boot_retry_delay(0).as_secs(), 2);
        assert_eq!(boot_retry_delay(1).as_secs(), 2);
    }

    #[test]
    fn retry_gives_up_after_the_max_attempts() {
        // Presupuesto: 4 fallos consecutivos NO rinden; el 5.º sí.
        assert!(!boot_retry_exhausted(0));
        assert!(!boot_retry_exhausted(1));
        assert!(!boot_retry_exhausted(4));
        assert!(boot_retry_exhausted(5));
        assert!(boot_retry_exhausted(BOOT_RETRY_MAX_ATTEMPTS));
        assert!(boot_retry_exhausted(100));
    }

    #[test]
    fn retry_cycle_is_bounded_and_logs_a_final_gap() {
        // Simulación PURA del state machine de la app: cada fallo
        // programmea el siguiente reintento (attempt+1) salvo que se haya
        // agotado el presupuesto. Debe terminar (no spin eterno) con
        // exactamente BOOT_RETRY_MAX_ATTEMPTS fallos y esperas acotadas.
        let mut attempts = 0u32;
        let mut gaps_secs = Vec::new();
        while !boot_retry_exhausted(attempts) {
            attempts += 1;
            if !boot_retry_exhausted(attempts) {
                gaps_secs.push(boot_retry_delay(attempts + 1).as_secs());
            }
        }
        assert_eq!(attempts, BOOT_RETRY_MAX_ATTEMPTS);
        // El intento inicial (Resumed) no espera; los 4 reintentos
        // esperan 2+3+4+5 = 14 s en total (tope por intento: 5 s).
        assert_eq!(gaps_secs, [2, 3, 4, 5]);
        assert!(gaps_secs
            .iter()
            .all(|&s| s <= u64::from(BOOT_RETRY_DELAY_CAP_SECS)));
    }
}
