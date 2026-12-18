//! Tipos de error del crate `lauth`.
//!
//! Los mensajes llevan contexto útil para logs pero NUNCA la contraseña
//! ni el token (ver la documentación de seguridad del crate raíz).

/// Errores de registro y autenticación de `lauth`.
///
/// Las variantes transportan el nombre implicado (para logs) salvo
/// [`Error::WrongPassword`], cuyo mensaje es deliberadamente genérico.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// El nombre ya está registrado (ver [`AuthManager::register`]).
    ///
    /// [`AuthManager::register`]: crate::AuthManager::register
    #[error("nombre de jugador ya registrado: {0}")]
    NameTaken(String),

    /// El nombre no cumple la política de formato: debe tener entre 3 y
    /// 16 caracteres (chars Unicode, no bytes) y cada uno debe ser
    /// alfanumérico, `_` o `-` (ver [`AuthManager::register`]).
    ///
    /// [`AuthManager::register`]: crate::AuthManager::register
    #[error("nombre de jugador inválido {0:?}: entre 3 y 16 caracteres (alfanumérico, '_' o '-')")]
    InvalidName(String),

    /// No existe ningún jugador registrado con ese nombre (ver
    /// [`AuthManager::authenticate`]). Ojo: esta variante revela que el
    /// nombre existe o no (inherente al esquema; SRP-6a lo oculta —
    /// fase 7).
    ///
    /// [`AuthManager::authenticate`]: crate::AuthManager::authenticate
    #[error("jugador desconocido: {0}")]
    UnknownUser(String),

    /// La contraseña no coincide con el hash almacenado. También se
    /// devuelve este error si el hash almacenado está corrupto o
    /// malformado (fail closed: una base de datos dañada no autentica a
    /// nadie).
    #[error("contraseña incorrecta")]
    WrongPassword,
}
