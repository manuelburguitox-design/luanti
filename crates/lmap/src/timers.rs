//! Node timers por posición de nodo: [`NodeTimers`].
//!
//! Subset de la fase 3 del `NodeTimerList` de Luanti (fuente upstream
//! `src/nodetimer.h` y `src/nodetimer.cpp`, rama master de
//! `luanti-org/luanti`). En el motor original, los node timers dan
//! "funcionalidad de callback temporizado por nodo" (hornos que mantienen
//! el fuego, botones de mesecon que vuelven a su estado original tras un
//! tiempo fijo, etc.): cada [`NodeTimer` upstream] guarda `f32 timeout`,
//! `f32 elapsed` y una posición `v3s16`, y la lista los ordena en un
//! `std::multimap<double, NodeTimer>` (`m_timers`) clave tiempo de
//! disparo, junto al tiempo de mundo `m_time`.
//!
//! Semántica replicada de upstream (citada en los doc comments de cada
//! método):
//!
//! * `insert` calcula `trigger_time = m_time + (timeout - elapsed)`; aquí
//!   el papel de `timeout - elapsed` lo juega el `delay` de
//!   [`NodeTimers::add`] (los timers nuevos arrancan con `elapsed = 0`),
//!   así que un timer expira en `time + delay`.
//! * Un timer se dispara cuando el tiempo de mundo alcanza su fecha de
//!   expiración: upstream `NodeTimerList::step(float dtime)` avanza
//!   `m_time += dtime` y recoge todos los timers con `i->first <= m_time`
//!   (`<=`, no `<`, en `nodetimer.cpp`). [`NodeTimers::step`] dispara los
//!   que cumplen `expiracion <= time`.
//! * `remove(p)` borra el timer de la posición `p` e indica si había uno.
//! * El campo `m_next_trigger_time` de upstream cachea la fecha de
//!   disparo más próxima para que `step` pueda salir antes si nada está
//!   por expirar; aquí ese papel lo hace la primera clave del mapa
//!   ordenado (ver [`NodeTimers::step`]).
//!
//! Diferencias con upstream (subset fase 3, documentado también en
//! `NOTES.md`):
//!
//! * El reloj de mundo es `f32` (contrato de la fase 3); upstream usa
//!   `double` para `m_time` y las fechas del multimap, pero `timeout` y
//!   `elapsed` de `NodeTimer` ya son `f32` upstream.
//! * upstream admite como mucho UN timer por posición (`insert` tiene
//!   comportamiento indefinido si ya hay uno y `set` reemplaza el viejo);
//!   aquí pueden coexistir varios timers en la misma posición y
//!   [`NodeTimers::remove`] borra todos los de esa posición.
//! * Sin contabilidad `timeout`/`elapsed`: [`NodeTimers::step`] devuelve
//!   posiciones ([`V3S`]) en vez de timers completos, y la serialización
//!   de timers (upstream `NodeTimerList::serialize`/`deSerialize`, formato
//!   de mapa) queda para fases posteriores.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use lcore::V3S;

use crate::error::{Error, Result};

/// Clave de fecha de expiración: un [`f32`] con orden total.
///
/// [`f32`] implementa [`PartialOrd`] pero NO [`Ord`] (el `NaN` no se puede
/// ordenar), y [`BTreeMap`] exige `Ord` en la clave; por eso el contrato de
/// la fase 3 sugería un `BTreeMap<f32, Vec<V3S>>` que no compila tal cual.
/// [`Expiry`] envuelve el `f32` e implementa [`Ord`] con
/// [`f32::total_cmp`], el orden total canónico de Rust para flotantes:
/// para valores finitos coincide con el orden matemático, `NaN` se sitúa
/// por debajo de `-inf` y `-0.0` por debajo de `+0.0` (casos que este
/// módulo no produce: las fechas se validan en [`NodeTimers::add`]).
///
/// [`Ord`]: std::cmp::Ord
/// [`PartialOrd`]: std::cmp::PartialOrd
#[derive(Clone, Copy, Debug)]
struct Expiry(f32);

impl PartialEq for Expiry {
    fn eq(&self, other: &Self) -> bool {
        // Consistente con Ord: -0.0 y +0.0 no son iguales bajo total_cmp.
        self.0.total_cmp(&other.0) == Ordering::Equal
    }
}

impl Eq for Expiry {}

impl PartialOrd for Expiry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Expiry {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.total_cmp(&other.0)
    }
}

/// Timers temporizados por posición de nodo, con reloj de mundo en segundos.
///
/// Subset de `NodeTimerList` de Luanti (upstream `src/nodetimer.h`): un
/// registro de pares (fecha de expiración, posición) sobre un reloj de
/// mundo `f32` que avanza con [`NodeTimers::advance`].
///
/// # Diseño interno
///
/// Un `BTreeMap<Expiry, Vec<V3S>>` (fecha de expiración → posiciones) más
/// el tiempo de mundo actual y un contador de timers. La clave `Expiry`
/// (privada del módulo) envuelve el `f32` con un orden total (los `f32` no
/// implementan `Ord` por el `NaN`). El mapa ordenado da el orden determinista por expiración
/// de par en par; dentro de una misma fecha, [`NodeTimers::step`] ordena
/// las posiciones lexigráficamente por `(x, y, z)` (el `Ord` derivado de
/// [`V3S`]). La primera clave del mapa hace el papel de
/// `m_next_trigger_time` upstream: permite a `step` salir sin recorrido
/// cuando ningún timer está aún por expirar.
///
/// [`NodeTimers::add`] admite varios timers en la misma posición
/// (a diferencia del `NodeTimerList` upstream, que admite como mucho uno
/// por posición; ver la documentación del módulo).
///
/// # Ejemplo
///
/// ```
/// use lcore::V3S;
/// use lmap::NodeTimers;
///
/// let mut timers = NodeTimers::new();
/// timers.add(V3S::new(1, 2, 3), 4.0).unwrap();
/// assert_eq!(timers.len(), 1);
///
/// // Antes de alcanzar la fecha de expiración no se dispara nada.
/// timers.advance(3.0).unwrap();
/// assert!(timers.step().is_empty());
///
/// // Al alcanzarla (expiración <= tiempo), el timer se dispara y se elimina.
/// timers.advance(1.0).unwrap();
/// assert_eq!(timers.step(), vec![V3S::new(1, 2, 3)]);
/// assert!(timers.is_empty());
/// ```
#[derive(Clone, Debug)]
pub struct NodeTimers {
    /// Tiempo de mundo actual en segundos (papel de `m_time` upstream).
    time: f32,
    /// Fecha de expiración → posiciones con timer en esa fecha.
    timers: BTreeMap<Expiry, Vec<V3S>>,
    /// Total de timers pendientes (suma de los tamaños de `timers`).
    count: usize,
}

impl Default for NodeTimers {
    /// Timers vacíos, con el reloj de mundo a 0 (como `m_time = 0.0`
    /// inicial de `NodeTimerList` upstream).
    fn default() -> Self {
        Self::new()
    }
}

impl NodeTimers {
    /// Crea un registro vacío con el tiempo de mundo a `0.0`.
    pub fn new() -> Self {
        Self {
            time: 0.0,
            timers: BTreeMap::new(),
            count: 0,
        }
    }

    /// Tiempo de mundo actual, en segundos (papel de `m_time` de
    /// `NodeTimerList` upstream; en este subset es `f32`).
    pub fn time(&self) -> f32 {
        self.time
    }

    /// Avanza el reloj de mundo `dtime` segundos.
    ///
    /// Equivale al `m_time += dtime` que hace `NodeTimerList::step(float
    /// dtime)` upstream (`src/nodetimer.cpp`) antes de recoger los timers
    /// expirados. El contrato de la fase 3 separa el avance del reloj
    /// ([`NodeTimers::advance`]) del disparo de timers
    /// ([`NodeTimers::step`], sin argumentos), de modo que el reloj puede
    /// avanzar aunque no se vayan a disparar timers.
    ///
    /// # Errores
    ///
    /// Devuelve [`Error::OutOfRange`] si `dtime` es negativo o `NaN`
    /// (subset documentado: el tiempo del motor nunca retrocede ni es
    /// `NaN`; upstream aceptaría cualquier `float`, pero retroceder el
    /// reloj no tiene semántica para timers ya disparados).
    pub fn advance(&mut self, dtime: f32) -> Result<()> {
        if dtime < 0.0 || dtime.is_nan() {
            return Err(Error::OutOfRange(format!(
                "timer time advance must be >= 0 and not NaN, got {dtime}"
            )));
        }
        self.time += dtime;
        Ok(())
    }

    /// Programa un timer en `pos` que expira en `time + delay`.
    ///
    /// Equivale a `NodeTimerList::insert` upstream (`src/nodetimer.h`),
    /// que calcula `trigger_time = m_time + (timeout - elapsed)`; aquí el
    /// `delay` cumple el papel de `timeout - elapsed` (los timers nuevos
    /// tienen `elapsed = 0`), y la fecha se inserta en el mapa ordenado.
    ///
    /// A diferencia de upstream —donde `insert` tiene comportamiento
    /// indefinido si ya existe un timer en esa posición y `set` reemplaza
    /// el viejo— este subset permite varios timers en la misma posición:
    /// cada llamada `add` añade uno más (todos cuentan en [`NodeTimers::len`]
    /// y todos se disparan de forma independiente en [`NodeTimers::step`]).
    ///
    /// # Errores
    ///
    /// Devuelve [`Error::OutOfRange`] si `delay` es negativo o `NaN`
    /// (subset documentado: un delay negativo no tiene sentido y con `NaN`
    /// el timer nunca se dispararía; upstream ignora datos con `timeout
    /// <= 0` al deserializear, ver `NodeTimerList::deSerialize` en
    /// `src/nodetimer.cpp`). Un `delay` de `+inf` se acepta y produce un
    /// timer que nunca se dispara (salvo que el reloj llegue a `+inf`).
    pub fn add(&mut self, pos: V3S, delay: f32) -> Result<()> {
        if delay < 0.0 || delay.is_nan() {
            return Err(Error::OutOfRange(format!(
                "timer delay must be >= 0 and not NaN, got {delay}"
            )));
        }
        let expires = Expiry(self.time + delay);
        self.timers.entry(expires).or_default().push(pos);
        self.count += 1;
        Ok(())
    }

    /// Elimina TODOS los timers pendientes de `pos`.
    ///
    /// Equivale a `NodeTimerList::remove(p)` upstream (`src/nodetimer.h`),
    /// que borra el timer de la posición `p` y recalcula
    /// `m_next_trigger_time` si el borrado afectaba a la próxima fecha de
    /// disparo. La diferencia con upstream es que aquí puede haber varios
    /// timers en la misma posición y se borran todos de una vez.
    ///
    /// Devuelve `true` si quitaba al menos un timer, `false` si la
    /// posición no tenía ninguno (en cuyo caso no se modifica nada).
    pub fn remove(&mut self, pos: V3S) -> bool {
        let mut removed = 0usize;
        // retain conserva solo las fechas con timers restantes: limpia de
        // paso las entradas vacías del mapa ordenado.
        self.timers.retain(|_, positions| {
            let before = positions.len();
            positions.retain(|p| *p != pos);
            removed += before - positions.len();
            !positions.is_empty()
        });
        self.count -= removed;
        removed > 0
    }

    /// Dispara (elimina y devuelve) todos los timers con
    /// `expiracion <= time`, en orden determinista.
    ///
    /// Replica `NodeTimerList::step(float dtime)` upstream
    /// (`src/nodetimer.cpp`): tras avanzar `m_time`, recorre el multimap
    /// desde el principio mientras `i->first <= m_time` (inclusive) y
    /// borra los timers recogidos. Aquí el reloj avanza por separado
    /// ([`NodeTimers::advance`]) y el resultado son posiciones
    /// ([`V3S`]) en vez de timers completos (subset: sin `timeout`/
    /// `elapsed`).
    ///
    /// El orden devuelto es determinista: primero por fecha de expiración
    /// ascendente y, dentro de una misma fecha, por posición
    /// lexigráficamente por `(x, y, z)` (el `Ord` derivado de [`V3S`],
    /// como el `operator<` de `v3s16` upstream). Si hay dos timers en la
    /// misma posición con la misma fecha, la posición aparece dos veces
    /// (un elemento por timer disparado, fiel a "todos los timers").
    ///
    /// Como optimización, igual que el `m_next_trigger_time` upstream
    /// (`if (m_next_trigger_time == -1. || m_time < m_next_trigger_time)
    /// return elapsed_timers;`), si la fecha más próxima aún es posterior
    /// a `time` se devuelve la lista vacía sin recorrido.
    pub fn step(&mut self) -> Vec<V3S> {
        // Salida temprana por la fecha de expiración más próxima
        // (primera clave del BTreeMap), como m_next_trigger_time upstream.
        if let Some(&Expiry(earliest)) = self.timers.keys().next() {
            if self.time < earliest {
                return Vec::new();
            }
        }
        let mut fired: Vec<(Expiry, V3S)> = Vec::new();
        let now = self.time;
        // Retire elimina las fechas expiradas y va recogiendo sus
        // posiciones como pares (expiración, posición).
        self.timers.retain(|&expiry, positions| {
            if expiry.0 <= now {
                fired.extend(positions.iter().copied().map(|p| (expiry, p)));
                false
            } else {
                true
            }
        });
        self.count -= fired.len();
        // Orden determinista: expiración y luego posición (Ord de tuplas).
        fired.sort_unstable();
        fired.into_iter().map(|(_, pos)| pos).collect()
    }

    /// Número de timers pendientes (posiciones con timers programados,
    /// contando cada timer por separado si hay varios en la misma
    /// posición).
    pub fn len(&self) -> usize {
        self.count
    }

    /// ¿No hay ningún timer pendiente?
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_timers_starts_empty_at_zero_time() {
        let mut timers = NodeTimers::new();
        assert_eq!(timers.time(), 0.0);
        assert_eq!(timers.len(), 0);
        assert!(timers.is_empty());
        assert!(timers.step().is_empty());
        // Default coincide con new().
        let defaulted = NodeTimers::default();
        assert_eq!(defaulted.time(), 0.0);
        assert!(defaulted.is_empty());
    }

    #[test]
    fn schedule_and_fire_with_time_advance() {
        let mut timers = NodeTimers::new();
        let pos = V3S::new(3, -1, 7);
        timers.add(pos, 5.0).unwrap();
        assert_eq!(timers.len(), 1);
        assert!(!timers.is_empty());
        // Antes de alcanzar la fecha de expiración no se dispara nada.
        timers.advance(4.0).unwrap();
        assert!(timers.step().is_empty());
        assert_eq!(timers.len(), 1);
        // Frontera exacta: expiración == time dispara (upstream usa <=,
        // no <, en el bucle de step de nodetimer.cpp).
        timers.advance(1.0).unwrap();
        assert_eq!(timers.time(), 5.0);
        assert_eq!(timers.step(), vec![pos]);
        assert_eq!(timers.len(), 0);
        assert!(timers.is_empty());
        // Y no vuelve a dispararse.
        assert!(timers.step().is_empty());
    }

    #[test]
    fn multiple_timers_same_expiry_fire_together_deterministically() {
        let mut timers = NodeTimers::new();
        let a = V3S::new(0, 0, 1);
        let b = V3S::new(0, 1, 0);
        let c = V3S::new(-2, 5, 5);
        // Insertados en un orden distinto del esperado; misma expiración.
        timers.add(c, 2.0).unwrap();
        timers.add(a, 2.0).unwrap();
        timers.add(b, 2.0).unwrap();
        assert_eq!(timers.len(), 3);
        timers.advance(2.0).unwrap();
        // Todos disparan a la vez, ordenados por posición lexigráfica.
        assert_eq!(timers.step(), vec![c, a, b]);
        assert!(timers.is_empty());
    }

    #[test]
    fn step_order_is_by_expiry_then_position() {
        let mut timers = NodeTimers::new();
        let p_late = V3S::new(0, 0, 0);
        let p_early1 = V3S::new(5, 5, 5);
        let p_early2 = V3S::new(-1, -1, -1);
        timers.add(p_late, 10.0).unwrap();
        timers.add(p_early1, 1.0).unwrap();
        timers.add(p_early2, 1.0).unwrap();
        timers.advance(10.0).unwrap();
        // Todos expiran, pero antes las fechas más tempranas (y dentro de
        // una misma fecha, por posición: (-1,-1,-1) < (5,5,5)).
        assert_eq!(timers.step(), vec![p_early2, p_early1, p_late]);
    }

    #[test]
    fn remove_before_expiry() {
        let mut timers = NodeTimers::new();
        let pos = V3S::new(1, 1, 1);
        let other = V3S::new(2, 2, 2);
        timers.add(pos, 3.0).unwrap();
        timers.add(other, 3.0).unwrap();
        // Quitar una posición con timer pendiente devuelve true.
        assert!(timers.remove(pos));
        assert_eq!(timers.len(), 1);
        // Quitar de nuevo, o una posición sin timers: false.
        assert!(!timers.remove(pos));
        assert!(!timers.remove(V3S::new(9, 9, 9)));
        // Tras pasar la expiración original, solo dispara `other`.
        timers.advance(3.0).unwrap();
        assert_eq!(timers.step(), vec![other]);
        assert!(timers.is_empty());
    }

    #[test]
    fn step_with_empty_list_returns_empty() {
        let mut timers = NodeTimers::new();
        // Registro nuevo: vacío.
        assert!(timers.step().is_empty());
        // Tras quitar el único timer: vacío también.
        timers.add(V3S::ZERO, 1.0).unwrap();
        assert!(timers.remove(V3S::ZERO));
        assert!(timers.step().is_empty());
        assert!(timers.is_empty());
        // Y con timers futuros no expirados, step también lo está.
        timers.add(V3S::ZERO, 100.0).unwrap();
        assert!(timers.step().is_empty());
        assert_eq!(timers.len(), 1);
    }

    #[test]
    fn negative_delay_is_rejected() {
        let mut timers = NodeTimers::new();
        let err = timers.add(V3S::ZERO, -0.1).unwrap_err();
        assert!(matches!(err, Error::OutOfRange(_)));
        // NaN también se rechaza (un timer con expiración NaN jamás
        // dispararía, porque ninguna comparación con <= es cierta).
        assert!(matches!(
            timers.add(V3S::ZERO, f32::NAN),
            Err(Error::OutOfRange(_))
        ));
        // El estado queda intacto tras los rechazos.
        assert_eq!(timers.len(), 0);
        assert!(timers.is_empty());
        assert_eq!(timers.time(), 0.0);
        // delay 0 sí se permite: expira de inmediato y dispara en el
        // siguiente step.
        assert!(timers.add(V3S::ZERO, 0.0).is_ok());
        assert_eq!(timers.step(), vec![V3S::ZERO]);
    }

    #[test]
    fn infinite_delay_never_fires() {
        let mut timers = NodeTimers::new();
        // Subset documentado: +inf se acepta y nunca se dispara.
        timers.add(V3S::ZERO, f32::INFINITY).unwrap();
        timers.advance(1_000_000.0).unwrap();
        assert!(timers.step().is_empty());
        assert_eq!(timers.len(), 1);
        // Pero se puede quitar.
        assert!(timers.remove(V3S::ZERO));
        assert!(timers.is_empty());
    }

    #[test]
    fn negative_time_advance_is_rejected() {
        let mut timers = NodeTimers::new();
        timers.advance(5.0).unwrap();
        assert!(matches!(timers.advance(-1.0), Err(Error::OutOfRange(_))));
        assert_eq!(timers.time(), 5.0);
        assert!(matches!(
            timers.advance(f32::NAN),
            Err(Error::OutOfRange(_))
        ));
        assert_eq!(timers.time(), 5.0);
        // advance 0 es un no-op válido.
        assert!(timers.advance(0.0).is_ok());
        assert_eq!(timers.time(), 5.0);
    }

    #[test]
    fn two_timers_same_position() {
        let mut timers = NodeTimers::new();
        let pos = V3S::new(4, 4, 4);
        // Dos timers en la misma posición coexisten (subset: el
        // NodeTimerList upstream admite como mucho uno por posición).
        timers.add(pos, 1.0).unwrap();
        timers.add(pos, 2.0).unwrap();
        assert_eq!(timers.len(), 2);
        timers.advance(1.0).unwrap();
        // Solo ha expirado el primero.
        assert_eq!(timers.step(), vec![pos]);
        assert_eq!(timers.len(), 1);
        timers.advance(1.0).unwrap();
        assert_eq!(timers.step(), vec![pos]);
        assert!(timers.is_empty());
        // remove ya no encuentra nada una vez disparados todos.
        assert!(!timers.remove(pos));
    }

    #[test]
    fn remove_clears_all_timers_at_a_position() {
        let mut timers = NodeTimers::new();
        let pos = V3S::new(0, 0, 0);
        timers.add(pos, 1.0).unwrap();
        timers.add(pos, 1.0).unwrap();
        timers.add(pos, 5.0).unwrap();
        assert_eq!(timers.len(), 3);
        // Un solo remove borra todos los timers de esa posición.
        assert!(timers.remove(pos));
        assert_eq!(timers.len(), 0);
        assert!(timers.is_empty());
        // Tras pasar las fechas originales, no dispara nada.
        timers.advance(10.0).unwrap();
        assert!(timers.step().is_empty());
    }

    #[test]
    fn two_timers_same_position_same_expiry_both_fire() {
        let mut timers = NodeTimers::new();
        let pos = V3S::new(2, 0, 2);
        timers.add(pos, 1.0).unwrap();
        timers.add(pos, 1.0).unwrap();
        timers.advance(1.0).unwrap();
        // Un elemento por timer disparado: la posición aparece dos veces.
        assert_eq!(timers.step(), vec![pos, pos]);
        assert!(timers.is_empty());
    }
}
