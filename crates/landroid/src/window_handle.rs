//! `OwnedWindowHandle`: el handle de ventana con referencia propia al
//! `ANativeWindow` (RAII) que exige wgpu en Android. **Exclusivo de Android**
//! (el módulo solo se compila con `cfg(target_os = "android")`).
//!
//! # Por qué existe (workaround obligatorio del ejemplo known-good
//! `rust-mobile/rust-android-examples`, verificado 2026-12-18)
//!
//! En Android el `Window` de winit NO implementa `HasWindowHandle` de forma
//! segura para este uso: no (y no puede) poseer el `ANativeWindow` subjacente.
//! Si alguien no hizo `_acquire()`, al suspender la app el sistema puede
//! liberar el `ANativeWindow` de la surface y el puntero crudo que obtiene
//! `winit::Window::window_handle()` queda colgante — la app rompe al
//! suspender/reanudar.
//!
//! Este wrapper:
//!
//! 1. Extrae el `ANativeWindow*` del handle crudo de winit
//!    ([`raw_window_handle::RawWindowHandle::AndroidNdk`]).
//! 2. Llama [`ANativeWindow_acquire`] (refcount del side: el surface wgpu
//!    puede vivir mientras el handle exista).
//! 3. Implementa [`HasWindowHandle`]/[`HasDisplayHandle`] devolviendo handles
//!    crudos sobre ese puntero (vía [`raw_window_handle::AndroidNdkWindowHandle`]
//!    / [`AndroidDisplayHandle`]).
//! 4. En `Drop` llama [`ANativeWindow_release`].
//!
//! wgpu 31 retiene el provider del handle durante la vida de la `Surface`
//! (`surface._handle_source`, verificado en el fuente de wgpu-31.0.1): al
//! pasar este valor por valor a `Instance::create_surface`, la referencia
//! adquirida vive hasta que la surface (y con ella el renderer) se descarta —
//! exactamente lo que pide el ciclo de vida de Suspended/Resumed.
//!
//! # Seguridad de los `unsafe impl Send/Sync`
//!
//! El puntero `NonNull<c_void>` solo se toca a través de `ANativeWindow_acquire`/
//! `ANativeWindow_release`, que son operaciones atómicas de refcount del NDK
//! (thread-safe por contrato). El puntero en sí nunca se desreferencia aquí: se
//! empaqueta en handles crudos que wgpu/winit consumen en su propio hilo.
//! Mismo criterio que el ejemplo known-good.

use std::ffi::c_void;
use std::ptr::NonNull;

use raw_window_handle::{HandleError, HasDisplayHandle, HasWindowHandle};
use winit::window::Window;

// FFI del NDK: refcount del `ANativeWindow` (libandroid, enlazada por el
// target aarch64-linux-android; mismo `extern "C"` que el ejemplo known-
// good). Los doc comments `///` no van en bloques extern (avisan).
extern "C" {
    // Adquiere una referencia al `ANativeWindow` (incrementa su refcount).
    fn ANativeWindow_acquire(window: *mut c_void);
    // Libera una referencia al `ANativeWindow` (decrementa su refcount).
    fn ANativeWindow_release(window: *mut c_void);
}

/// Handle de ventana con referencia propia (adquirida) al `ANativeWindow`.
///
/// Créalo con [`OwnedWindowHandle::new`] a partir del `Window` de winit y
/// muévalo por valor a `wgpu::Instance::create_surface` (wgpu retiene el
/// provider hasta que la surface muere). Nunca paniquea: un handle que no sea
/// `AndroidNdk` es [`HandleError::ApiUnavailable`].
pub struct OwnedWindowHandle {
    /// Puntero al `ANativeWindow` con una referencia propia adquirida
    /// ([`ANativeWindow_acquire`] en `new`, [`ANativeWindow_release`] en
    /// `drop`).
    native_window: NonNull<c_void>,
}

// SAFETY (ver el módulo): el puntero solo se toca con las primitivas atómicas de
// refcount del NDK; nunca se desreferencia en este tipo.
unsafe impl Send for OwnedWindowHandle {}
// SAFETY (ver el módulo): ídem — el tipo no expone mutación del puntero.
unsafe impl Sync for OwnedWindowHandle {}

impl OwnedWindowHandle {
    /// Adquiere la referencia al `ANativeWindow` del `window` de winit.
    ///
    /// # Errors
    ///
    /// [`HandleError::Unavailable`] si el handle crudo de winit no es
    /// `AndroidNdk` (imposible en Android real; se defiende igual: el
    /// llamador loguea y aborta la creación del surface, nunca hay pánico).
    pub fn new(window: &Window) -> Result<Self, HandleError> {
        let raw = window.window_handle()?.as_raw();
        let raw_window_handle::RawWindowHandle::AndroidNdk(handle) = raw else {
            return Err(HandleError::Unavailable);
        };
        let native_window = handle.a_native_window;
        // SAFETY: el llamador (winit en Android) garantiza que `native_window`
        // apunta a un `ANativeWindow` vivo mientras la ventana exista;
        // `ANativeWindow_acquire` toma una referencia propia (refcount) que
        // este tipo liberará en Drop.
        unsafe {
            ANativeWindow_acquire(native_window.as_ptr());
        }
        Ok(Self { native_window })
    }
}

impl Drop for OwnedWindowHandle {
    fn drop(&mut self) {
        // SAFETY: `native_window` es un puntero válido con una referencia propia
        // adquirida en `new`; `ANativeWindow_release` la devuelve. El puntero
        // puede seguir apuntando a un objeto vivo (otros holders: wgpu) — el
        // refcount lo garantiza.
        unsafe {
            ANativeWindow_release(self.native_window.as_ptr());
        }
    }
}

impl HasWindowHandle for OwnedWindowHandle {
    fn window_handle(&self) -> Result<raw_window_handle::WindowHandle<'_>, HandleError> {
        // SAFETY: el puntero es el `ANativeWindow` con referencia propia
        // adquirida (ver `new`/`Drop` y el módulo); el handle crudo que se
        // devuelve apunta a memoria gestionada por este tipo, que vive al
        // menos tanto como el `&self` prestado.
        unsafe {
            Ok(raw_window_handle::WindowHandle::borrow_raw(
                raw_window_handle::AndroidNdkWindowHandle::new(self.native_window).into(),
            ))
        }
    }
}

impl HasDisplayHandle for OwnedWindowHandle {
    fn display_handle(&self) -> Result<raw_window_handle::DisplayHandle<'_>, HandleError> {
        // El display handle de Android es unitario (`AndroidDisplayHandle::new`
        // sin campos): mismo criterio que el ejemplo known-good.
        unsafe {
            Ok(raw_window_handle::DisplayHandle::borrow_raw(
                raw_window_handle::AndroidDisplayHandle::new().into(),
            ))
        }
    }
}
