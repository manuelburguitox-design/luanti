//! Tipos de la API de mods: comandos, consultas, resultados y eventos.
//!
//! Contrato central de `lmods`: **Luau solo da órdenes y Rust las ejecuta**.
//! Los scripts encolan [`ModCommand`]s (órdenes de escritura) que el servidor
//! drena y ejecuta FUERA del VM en el tick; las lecturas son [`ModQuery`]s
//! síncronas con comprobación de capacidades. El contenido de los nodos viaja
//! por NOMBRE (`String`); el host lo resuelve a `NodeId` con su registro.

use lcore::V3S;
use serde::{Deserialize, Serialize};

use crate::manifest::Capability;

/// Orden de escritura que un script encola para que Rust la ejecute.
///
/// Los comandos NUNCA se ejecutan dentro del VM: el runtime los encola
/// ([`ModInstance::drain_commands`](crate::runtime::ModInstance::drain_commands))
/// y el servidor los valida y aplica en el tick llamando a
/// [`ModHostAccess::execute_command`](crate::runtime::ModHostAccess::execute_command).
/// Cada comando exige una [`Capability`]; sin ella se deniega y se loguea.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ModCommand {
    /// Coloca/reemplaza el contenido en una posición.
    ///
    /// `content` es el NOMBRE del contenido (p. ej. `"stone"`); el host lo
    /// resuelve contra su registro de contenidos.
    SetNode {
        /// Posición del nodo a modificar.
        pos: V3S,
        /// Nombre del contenido a colocar.
        content: String,
    },
    /// Difunde un mensaje de chat a los jugadores.
    Chat {
        /// Texto del mensaje.
        message: String,
    },
    /// Escribe en el log del servidor.
    Log {
        /// Texto a loguear.
        message: String,
    },
    /// Programa un node timer en una posición (ver `lmap::NodeTimers`).
    ScheduleTimer {
        /// Posición asociada al timer.
        pos: V3S,
        /// Retardo en segundos; debe ser finito y positivo.
        delay: f32,
    },
}

impl ModCommand {
    /// Capacidad que el mod necesita para ejecutar este comando.
    ///
    /// El runtime la empareja con el comando al encolarlo
    /// (`drain_commands` devuelve `(ModCommand, Capability)`) para que el
    /// servidor pueda revalidarla antes de aplicar la orden.
    pub fn capability(&self) -> Capability {
        match self {
            Self::SetNode { .. } => Capability::NodeEdit,
            Self::Chat { .. } => Capability::Chat,
            Self::Log { .. } => Capability::ServerLog,
            Self::ScheduleTimer { .. } => Capability::Timers,
        }
    }
}

/// Consulta síncrona de solo lectura sobre el mundo.
///
/// A diferencia de los comandos, las consultas se responden al momento
/// (vía [`ModHostAccess::query`](crate::runtime::ModHostAccess::query)) con
/// comprobación de capacidad: un mod sin la capacidad requerida obtiene
/// [`ModQueryResult::Denied`] y el intento se loguea.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ModQuery {
    /// Lee el nombre del contenido en una posición.
    GetNode {
        /// Posición consultada.
        pos: V3S,
    },
    /// Lee el tiempo de mundo en segundos (el reloj de `lmap::NodeTimers`).
    GetTime,
}

impl ModQuery {
    /// Capacidad requerida por la consulta, si alguna.
    ///
    /// `GetNode` requiere [`Capability::NodeRead`]; `GetTime` es información
    /// pública del reloj y no requiere capacidad.
    pub fn capability(&self) -> Option<Capability> {
        match self {
            Self::GetNode { .. } => Some(Capability::NodeRead),
            Self::GetTime => None,
        }
    }
}

/// Resultado de una [`ModQuery`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ModQueryResult {
    /// Nombre del contenido en la posición consultada.
    Node(String),
    /// No existe nada en la posición consultada.
    NotFound,
    /// Tiempo de mundo en segundos.
    Time(f32),
    /// El mod no tiene la capacidad requerida por la consulta.
    ///
    /// Se loguea; el script que consultó vía `host.query` recibe `nil`.
    Denied(Capability),
}

/// Evento de ciclo de vida que Rust despacha a los scripts.
///
/// Convención Luau: el chunk de un script puede devolver una tabla con
/// handlers opcionales `on_init`, `on_shutdown`, `on_reload` y `on_timer`;
/// [`ModInstance::dispatch_event`](crate::runtime::ModInstance::dispatch_event)
/// los invoca si existen. `on_timer` recibe la posición como tres enteros
/// `(x, y, z)`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ModEvent {
    /// El mod se ha cargado (o recargado): inicializar.
    Init,
    /// El mod va a descargarse: limpiar (best effort).
    Shutdown,
    /// Los scripts del mod fueron reemplazados (hot reload).
    Reload,
    /// Un node timer disparó en la posición dada.
    Timer {
        /// Posición del nodo cuyo timer expiró.
        pos: V3S,
    },
}

impl ModEvent {
    /// Nombre estable del evento (para logs y mensajes de error).
    pub fn name(&self) -> &'static str {
        match self {
            Self::Init => "Init",
            Self::Shutdown => "Shutdown",
            Self::Reload => "Reload",
            Self::Timer { .. } => "Timer",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_capabilities() {
        assert_eq!(
            ModCommand::SetNode {
                pos: V3S::ZERO,
                content: "stone".into(),
            }
            .capability(),
            Capability::NodeEdit
        );
        assert_eq!(
            ModCommand::Chat {
                message: "hi".into()
            }
            .capability(),
            Capability::Chat
        );
        assert_eq!(
            ModCommand::Log {
                message: "hi".into()
            }
            .capability(),
            Capability::ServerLog
        );
        assert_eq!(
            ModCommand::ScheduleTimer {
                pos: V3S::ZERO,
                delay: 1.0,
            }
            .capability(),
            Capability::Timers
        );
    }

    #[test]
    fn query_capabilities() {
        assert_eq!(
            ModQuery::GetNode { pos: V3S::ZERO }.capability(),
            Some(Capability::NodeRead)
        );
        assert_eq!(ModQuery::GetTime.capability(), None);
    }

    #[test]
    fn event_names() {
        assert_eq!(ModEvent::Init.name(), "Init");
        assert_eq!(ModEvent::Shutdown.name(), "Shutdown");
        assert_eq!(ModEvent::Reload.name(), "Reload");
        assert_eq!(ModEvent::Timer { pos: V3S::ZERO }.name(), "Timer");
    }
}
