//! Node timers del mundo y loop de tick (fase 3).
//!
//! El servidor posee un registro [`lmap::NodeTimers`] (reloj de mundo en
//! segundos, `f32`) detrás de un `Mutex` (veneno recuperado, nunca propagado)
//! y un loop de tick tokio que lo avanza y dispara los timers expirados. Las
//! posiciones expiradas se loguean con `tracing` y (fase 4) se despachan
//! como [`ModTask::Timer`] al hilo dedicado de mods, donde los scripts las
//! manejan con `on_timer(x, y, z)` y sus comandos encolados se ejecutan.
//!
//! Fase 6: el mismo reloj de mundo avanza el ciclo día/noche
//! ([`lock_daynight`], gate `daynight.enabled`, con
//! `dtime * time_speed / 72` — mapeo documentado en [`llight::daynight`]) y
//! el loop difunde la hora del mundo (`TOCLIENT_TIME_OF_DAY`) cada
//! [`TIME_OF_DAY_BROADCAST_INTERVAL`] a los clientes conectados.
//!
//! # API testeable (reloj inyectable)
//!
//! * [`crate::Server::schedule_node_timer`] programa un timer
//!   ([`schedule`]: expira en `time + delay`).
//! * [`crate::Server::tick_node_timers`] avanza el reloj `dtime` segundos y
//!   devuelve las posiciones expiradas — el `dtime` es el reloj inyectable
//!   para tests: no depende del loop de tick ni del tiempo real.
//! * [`world_tick_loop`] (lanzado por [`crate::Server::run`] con el periodo
//!   [`crate::config::DEFAULT_WORLD_TICK_INTERVAL`], 10 Hz) usa el mismo
//!   camino ([`tick`]) con el delta real medido entre ticks de
//!   `tokio::time::interval`.
//!
//! # Parada con el shutdown
//!
//! El loop se detiene con el mismo [`tokio::sync::Notify`] de shutdown que
//! [`crate::Server::run`]: `run()` marca [`Inner::shutting_down`] y llama
//! `notify_waiters`. La marca atómica es la red de seguridad: si el loop aún
//! no estaba esperando el `Notify` (aún no se lo poll-ee), su próximo tick de
//! `interval` (≤ un periodo) la observa y termina. Nunca queda colgado ni
//! paniquea.

use std::sync::atomic::Ordering;
use std::sync::mpsc::Sender;
use std::sync::Arc;

use lcore::V3S;
use tokio::time::{interval, Instant};
use tracing::{debug, info, warn};

use crate::config::DEFAULT_WORLD_TICK_INTERVAL;
use crate::mods::ModTask;
use crate::server::{
    broadcast_time_of_day, lock_daynight, lock_timers, Inner, TIME_OF_DAY_BROADCAST_INTERVAL,
};

/// Factor de referencia del `time_speed` upstream: con `time_speed = 72`
/// (default de `src/defaultsettings.cpp`) un día de mundo dura
/// [`llight::DEFAULT_DAY_LENGTH_SECONDS`] = 1200 s reales.
const REFERENCE_TIME_SPEED: f32 = 72.0;

/// Programa un node timer en `pos` que expira en `time + delay`.
///
/// Delgado sobre [`lmap::NodeTimers::add`]; el lock del registro se recupera
/// de veneno (ver [`lock_timers`]). La API pública es
/// [`crate::Server::schedule_node_timer`], con los mismos errores.
pub(crate) fn schedule(inner: &Inner, pos: V3S, delay: f32) -> lmap::Result<()> {
    lock_timers(&inner.timers).add(pos, delay)
}

/// Avanza el reloj de mundo `dtime` segundos y devuelve las posiciones con
/// node timer expirado, en el orden determinista de
/// [`lmap::NodeTimers::step`].
///
/// Es el mismo camino que usa [`world_tick_loop`]; el `dtime` lo mide el loop
/// (delta real entre ticks) o lo inyecta el test vía
/// [`crate::Server::tick_node_timers`].
///
/// Fase 6: el reloj de mundo avanza LOS DOS relojes del servidor — los node
/// timers y el ciclo día/noche ([`lock_daynight`], gate
/// [`crate::ServerConfig::daynight_enabled`]). El avance del ciclo es
/// `dtime * (time_speed / 72.0)`: el mapeo está documentado en
/// [`llight::daynight`] (sección "Duración de un día por defecto"), verificada
/// contra `src/environment.cpp` y `src/defaultsettings.cpp` upstream — con
/// `time_speed = 72` (default) un día dura 1200 s reales y `DayNightCycle::advance`
/// ya convierte segundos a días con [`llight::DEFAULT_DAY_LENGTH_SECONDS`];
/// para emular otra velocidad S se escala el delta por `S / 72.0`. `time_speed
/// = 0` congela el tiempo (mismo comportamiento que upstream). Con el flag
/// apagado (default) el ciclo no se toca (comportamiento de las fases 1-5).
pub(crate) fn tick(inner: &Inner, dtime: f32) -> lmap::Result<Vec<V3S>> {
    let mut timers = lock_timers(&inner.timers);
    timers.advance(dtime)?;
    // Fase 6 (gate daynight_enabled): el mismo delta del world tick avanza el
    // ciclo día/noche escalado por time_speed (mapeo documentado en
    // llight::daynight; ver la doc de esta función).
    if inner.config.daynight_enabled {
        let scale = inner.config.daynight_time_speed as f32 / REFERENCE_TIME_SPEED;
        lock_daynight(&inner.daynight).advance(dtime * scale);
    }
    Ok(timers.step())
}

/// Loop de tick de mundo: avanza el reloj de node timers a
/// [`DEFAULT_WORLD_TICK_INTERVAL`] (10 Hz), loguea las posiciones expiradas
/// y (fase 4) las despacha como [`ModTask::Timer`] al hilo dedicado de mods.
///
/// Se lanza con [`tokio::spawn`] desde [`crate::Server::run`] y se detiene
/// con el shutdown (ver la cabecera del módulo para la mecánica
/// `Notify` + marca atómica). Cada iteración:
///
/// 1. Espera el tick de `tokio::time::interval` o la señal de shutdown.
/// 2. Mide el delta real desde el tick anterior (el primer tick es
///    inmediato; su delta es ≈ 0) y avanza el reloj con [`tick`] (node
///    timers + ciclo día/noche si `daynight_enabled`, ver la doc de
///    [`tick`]).
/// 3. Loguea con `info!` las posiciones expiradas y, por cada una, envía
///    [`ModTask::Timer { pos }`] por el canal del hilo de mods (fase 4: el
///    handler `on_timer(x, y, z)` de los scripts reacciona ahí; el hilo lo
///    despacha y drena los comandos encolados). `mod_tx = None` desactiva
///    el despacho (tests sin mods).
/// 4. Fase 6 (gate [`crate::ServerConfig::daynight_enabled`]): difunde la
///    hora del mundo (`TOCLIENT_TIME_OF_DAY` vía
///    [`broadcast_time_of_day`]) a los clientes conectados cada
///    [`TIME_OF_DAY_BROADCAST_INTERVAL`] (30 s, constante documentada). La
///    primera difusión periódica llega ≈ 30 s después de arrancar el loop;
///    cada conexión nueva recibe además la hora al terminar el streaming de
///    su spawn (ver [`crate::server::serve_client`]).
///
/// Nunca paniquea: un fallo de `advance` (imposible con deltas medidos, que
/// son ≥ 0) se loguea y el loop continúa; un canal de mods caído también se
/// loguea (el tick sigue).
pub(crate) async fn world_tick_loop(inner: Arc<Inner>, mod_tx: Option<Sender<ModTask>>) {
    debug!(
        period_ms = DEFAULT_WORLD_TICK_INTERVAL.as_millis(),
        mods = mod_tx.is_some(),
        "world tick loop iniciado"
    );
    let mut interval = interval(DEFAULT_WORLD_TICK_INTERVAL);
    // `Notified` pineado una sola vez: sobrevive entre iteraciones del
    // select y sigue registrado como waiter del `Notify` compartido.
    let mut notified = std::pin::pin!(inner.shutdown.notified());
    let mut last = Instant::now();
    // Fase 6: ritmo de la difusión periódica de la hora del día (solo se
    // usa con daynight_enabled; el primer envío periódico sale ≈ 30 s
    // después de arrancar el loop).
    let mut last_time_of_day = Instant::now();
    loop {
        tokio::select! {
            _ = interval.tick() => {
                // Red de seguridad del shutdown (ver cabecera): si la marca
                // ya está, terminar aunque el `Notify` no haya despertado.
                if inner.shutting_down.load(Ordering::Relaxed) {
                    debug!("world tick loop detenido (shutdown señalizado)");
                    break;
                }
                let now = Instant::now();
                let dtime = now.saturating_duration_since(last).as_secs_f32();
                last = now;
                match tick(&inner, dtime) {
                    Ok(fired) if !fired.is_empty() => {
                        info!(count = fired.len(), ?fired, "node timers expirados");
                        // Fase 4: despachar ModEvent::Timer al hilo de mods.
                        if let Some(tx) = &mod_tx {
                            for pos in &fired {
                                if let Err(err) = tx.send(ModTask::Timer { pos: *pos }) {
                                    warn!(%pos, %err, "el hilo de mods ya no acepta eventos Timer");
                                }
                            }
                        }
                    }
                    Ok(_) => {}
                    Err(err) => warn!(%err, "fallo avanzando el reloj de node timers"),
                }
                // Fase 6 (gate daynight_enabled): difusión periódica de la
                // hora del día (constante documentada
                // TIME_OF_DAY_BROADCAST_INTERVAL).
                if inner.config.daynight_enabled
                    && last_time_of_day.elapsed() >= TIME_OF_DAY_BROADCAST_INTERVAL
                {
                    broadcast_time_of_day(&inner);
                    last_time_of_day = Instant::now();
                }
            }
            _ = &mut notified => {
                debug!("world tick loop detenido (señal de shutdown)");
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ServerConfig;
    use tokio::time::{timeout, Duration};

    /// `Inner` mínimo de prueba (sin listener).
    fn test_inner() -> Arc<Inner> {
        Arc::new(Inner::new(ServerConfig::with_port(0)))
    }

    /// Programa con delay pequeño, avanza el reloj inyectable y asiértla las
    /// posiciones disparadas (API pública vía helpers del módulo).
    #[test]
    fn schedule_and_injected_tick_fire_expired_positions() {
        let inner = test_inner();
        let early = V3S::new(1, 2, 3);
        let late = V3S::new(-4, 0, 5);
        schedule(&inner, early, 0.5).expect("delay válido");
        schedule(&inner, late, 1.0).expect("delay válido");

        // Antes de ambas expiraciones no hay nada.
        assert!(tick(&inner, 0.4).expect("dtime válido").is_empty());
        // `early` expira en 0.5 (la frontera `<=` de NodeTimers::step).
        assert_eq!(tick(&inner, 0.1).expect("dtime válido"), vec![early]);
        // `late` expira en 1.0 = 0.4 + 0.6.
        assert_eq!(tick(&inner, 0.6).expect("dtime válido"), vec![late]);
        // Nada vuelve a dispararse.
        assert!(tick(&inner, 10.0).expect("dtime válido").is_empty());
    }

    /// Delays inválidos y deltas inválidos se rechazan sin tocar el estado.
    #[test]
    fn invalid_inputs_are_rejected() {
        let inner = test_inner();
        assert!(matches!(
            schedule(&inner, V3S::ZERO, -0.1),
            Err(lmap::Error::OutOfRange(_))
        ));
        assert!(matches!(
            schedule(&inner, V3S::ZERO, f32::NAN),
            Err(lmap::Error::OutOfRange(_))
        ));
        assert!(matches!(
            tick(&inner, -1.0),
            Err(lmap::Error::OutOfRange(_))
        ));
        assert!(matches!(
            tick(&inner, f32::NAN),
            Err(lmap::Error::OutOfRange(_))
        ));
        // El reloj no avanzó tras los rechazos.
        assert_eq!(lock_timers(&inner.timers).time(), 0.0);
        assert!(lock_timers(&inner.timers).is_empty());
    }

    /// Varios timers con la misma expiración disparan juntos en orden
    /// determinista (heredado de [`lmap::NodeTimers::step`]).
    #[test]
    fn same_expiry_fires_in_deterministic_order() {
        let inner = test_inner();
        let a = V3S::new(0, 0, 1);
        let b = V3S::new(-2, 5, 5);
        schedule(&inner, a, 2.0).expect("delay válido");
        schedule(&inner, b, 2.0).expect("delay válido");
        assert_eq!(tick(&inner, 2.0).expect("dtime válido"), vec![b, a]);
    }

    /// El loop de tick termina con el shutdown (marca atómica +
    /// `notify_waiters`, el mismo camino que [`crate::Server::run`]).
    #[tokio::test]
    async fn world_tick_loop_stops_on_shutdown() {
        let inner = test_inner();
        let task = tokio::spawn(world_tick_loop(Arc::clone(&inner), None));
        // Dejar que el loop arranque (su primer tick es inmediato).
        tokio::time::sleep(Duration::from_millis(150)).await;
        // Misma secuencia de parada que usa Server::run.
        inner.shutting_down.store(true, Ordering::Relaxed);
        inner.shutdown.notify_waiters();
        timeout(Duration::from_secs(2), task)
            .await
            .expect("el loop debe terminar tras el shutdown")
            .expect("el loop no debe paniquear");
    }

    /// El loop avanza el reloj de mundo con los deltas reales de `interval`.
    #[tokio::test]
    async fn world_tick_loop_advances_world_clock() {
        let inner = test_inner();
        let task = tokio::spawn(world_tick_loop(Arc::clone(&inner), None));
        // ≥ 3 periodos de 100 ms: el reloj debe haber avanzado.
        tokio::time::sleep(Duration::from_millis(350)).await;
        inner.shutting_down.store(true, Ordering::Relaxed);
        inner.shutdown.notify_waiters();
        let _ = timeout(Duration::from_secs(2), task).await;
        let time = lock_timers(&inner.timers).time();
        assert!(
            time > 0.0,
            "el loop debe haber avanzado el reloj (obtuvo {time})"
        );
    }

    /// Fase 6: con `daynight.enabled` activo, el loop de tick también avanza
    /// el ciclo día/noche (mismo delta, escalado por `time_speed`; ver
    /// [`tick`]).
    #[tokio::test]
    async fn world_tick_loop_advances_daynight_when_enabled() {
        let inner = Arc::new(Inner::new(
            ServerConfig::with_port(0).with_daynight_enabled(true),
        ));
        let task = tokio::spawn(world_tick_loop(Arc::clone(&inner), None));
        // ≥ 3 periodos de 100 ms: el ciclo debe haber avanzado.
        tokio::time::sleep(Duration::from_millis(350)).await;
        inner.shutting_down.store(true, Ordering::Relaxed);
        inner.shutdown.notify_waiters();
        let _ = timeout(Duration::from_secs(2), task).await;
        let time = lock_daynight(&inner.daynight).time();
        assert!(
            time > 0.0,
            "el loop debe haber avanzado el ciclo día/noche (obtuvo {time})"
        );
    }

    /// Fase 6: con `daynight.enabled` apagado (default), el loop de tick NO
    /// toca el ciclo día/noche (regresión: comportamiento de las fases 1-5).
    #[tokio::test]
    async fn world_tick_loop_keeps_daynight_frozen_when_disabled() {
        let inner = test_inner(); // daynight off por defecto
        let task = tokio::spawn(world_tick_loop(Arc::clone(&inner), None));
        tokio::time::sleep(Duration::from_millis(250)).await;
        inner.shutting_down.store(true, Ordering::Relaxed);
        inner.shutdown.notify_waiters();
        let _ = timeout(Duration::from_secs(2), task).await;
        assert_eq!(
            lock_daynight(&inner.daynight).time(),
            0.0,
            "flag inactivo: el ciclo no avanza"
        );
    }

    /// Fase 4: las posiciones expiradas se despachan como `ModTask::Timer`
    /// por el canal del hilo de mods (una tarea por posición disparada).
    #[tokio::test]
    async fn world_tick_loop_dispatches_timer_events_to_mods() {
        let inner = test_inner();
        let (tx, rx) = std::sync::mpsc::channel();
        let task = tokio::spawn(world_tick_loop(Arc::clone(&inner), Some(tx)));

        // Timer con delay pequeño: expira en los primeros ticks del loop.
        let pos = V3S::new(7, 8, 9);
        schedule(&inner, pos, 0.05).expect("delay válido");

        // Sondeo NO bloqueante: un recv bloqueante de std en el cuerpo del
        // test (runtime current-thread) mataría al loop despachado.
        let deadline = Instant::now() + Duration::from_secs(5);
        let fired = loop {
            match rx.try_recv() {
                Ok(task) => break task,
                Err(_) => {
                    assert!(Instant::now() < deadline, "debe llegar el ModTask::Timer");
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }
        };
        match fired {
            ModTask::Timer { pos: fired_pos } => assert_eq!(fired_pos, pos),
            other => panic!("tarea inesperada: {other:?}"),
        }

        inner.shutting_down.store(true, Ordering::Relaxed);
        inner.shutdown.notify_waiters();
        let _ = timeout(Duration::from_secs(2), task).await;
    }

    /// El registro de timers arranca vacío y la marca de apagado a `false`.
    #[test]
    fn inner_starts_with_empty_timers_and_no_shutdown() {
        let inner = test_inner();
        assert_eq!(lock_timers(&inner.timers).len(), 0);
        assert!(lock_timers(&inner.timers).is_empty());
        assert!(!inner.shutting_down.load(Ordering::Relaxed));
    }
}
