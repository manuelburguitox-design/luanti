//! Persistencia del mundo del servidor (fase 5, gate `world.save_enabled`).
//!
//! Los dos puntos de anclaje viven en [`crate::Server::run`]:
//!
//! * **Arranque** ([`load_world`], antes de lanzar el hilo de mods para que
//!   los `on_init` vean el mundo guardado): con
//!   [`ServerConfig::save_enabled`](crate::ServerConfig::save_enabled)
//!   activo y [`ServerConfig::world_dir`](crate::ServerConfig::world_dir)
//!   existente, carga los bloques con [`lpersist::WorldStorage::load_all`] y
//!   los FUSIONA en el `Map` del servidor (ver [`merge_loaded_map`]). Un
//!   `world_dir` ausente NO es un error: el servidor arranca con un mundo
//!   nuevo (logueado). Un fallo de E/S al cargar también se loguea y el
//!   servidor sigue (el arranque nunca falla por persistencia, misma
//!   política que los mods).
//! * **Apagado** ([`save_world`], después de detener el loop de tick y
//!   ANTES del shutdown de mods — decisión de orden documentada en
//!   [`crate::Server::run`]): con el flag activo, guarda todos los bloques
//!   del mapa con [`lpersist::WorldStorage::save_all`] (escritura atómica
//!   por archivo) y loguea cuántos guardó.
//!
//! Con el flag APAGADO (default, política opt-in del propietario) ambas
//! funciones son un no-op con un log `debug`: cero accesos al filesystem,
//! comportamiento idéntico al de las fases 3-4.
//!
//! # Fusión de la carga (decisión documentada)
//!
//! [`lpersist::WorldStorage::load_all`] devuelve un [`lmap::Map`] propio con
//! los bloques decodificados; [`merge_loaded_map`] lo vuelca en el mapa del
//! servidor posición a posición (orden determinista de
//! [`lmap::Map::sorted_positions`]): por cada posición guardada se hace
//! `get_or_create_block` en el mapa del servidor y se COPIA el contenido del
//! bloque cargado bajo su lock de escritura. La carga ocurre en `run()` ANTES
//! de aceptar conexiones, así que el mapa del servidor está vacío y copiar
//! (en vez de reutilizar los `Arc` del mapa cargado) no pierde nada: el mapa
//! del servidor queda con sus propios bloques, mutables por el resto del
//! ciclo de vida. Los bloques generados después (streaming del spawn)
//! reutilizan los fusionados: `generate_spawn_blocks` los encuentra
//! existentes.
//!
//! Subset documentado: los `param1` de los bloques cargados son los que se
//! guardaron (si el mundo se guardó con `lighting.enabled` apagado, llegan
//! oscuros hasta que una edición o la fase 6 los recalcule).

use tracing::{debug, error, info};

use crate::server::{lock_map, read_block, write_block, Inner};

/// Carga el mundo persistido en el mapa del servidor (gate fase 5).
///
/// No-op con [`ServerConfig::save_enabled`](crate::ServerConfig::save_enabled)
/// apagado. Con el flag activo: `world_dir` ausente → mundo nuevo (logueado,
/// sin error); `world_dir` presente → [`lpersist::WorldStorage::load_all`] y
/// fusión posición a posición ([`merge_loaded_map`]). Un fallo de carga se
/// loguea y el servidor sigue con un mundo nuevo (el arranque nunca falla
/// por persistencia).
pub(crate) fn load_world(inner: &Inner) {
    if !inner.config.save_enabled {
        debug!(
            "persistencia desactivada (world.save_enabled = false); el mundo vive solo en memoria"
        );
        return;
    }
    let dir = inner.config.world_dir.clone();
    if !dir.is_dir() {
        info!(
            dir = %dir.display(),
            "world_dir ausente; el servidor arranca con un mundo nuevo"
        );
        return;
    }
    let storage = lpersist::WorldStorage::new(dir.clone());
    let loaded = match storage.load_all() {
        Ok(loaded) => loaded,
        Err(err) => {
            error!(
                %err,
                dir = %dir.display(),
                "no se pudo cargar el mundo persistido; el servidor sigue con un mundo nuevo"
            );
            return;
        }
    };
    if loaded.block_count() == 0 {
        info!(
            dir = %dir.display(),
            "el directorio del mundo no tiene bloques guardados; mundo nuevo"
        );
        return;
    }
    let merged = merge_loaded_map(inner, &loaded);
    info!(
        blocks = merged,
        dir = %dir.display(),
        "mundo persistido fusionado en el mapa del servidor"
    );
}

/// Guarda el mapa del servidor en disco (gate fase 5).
///
/// No-op con el flag apagado (cero escrituras). Con el flag activo:
/// [`lpersist::WorldStorage::save_all`] (atómico por archivo: temp + rename)
/// y loguea cuántos bloques se guardaron. Un fallo de E/S se loguea y no
/// tumba el apagado (el proceso sigue su shutdown gracioso).
pub(crate) fn save_world(inner: &Inner) {
    if !inner.config.save_enabled {
        debug!("persistencia desactivada (world.save_enabled = false); cero escrituras en disco");
        return;
    }
    let storage = lpersist::WorldStorage::new(inner.config.world_dir.clone());
    let map = lock_map(&inner.map);
    match storage.save_all(&map) {
        Ok(saved) => info!(
            saved,
            dir = %storage.dir().display(),
            "mundo guardado en disco"
        ),
        Err(err) => error!(
            %err,
            dir = %storage.dir().display(),
            "no se pudo guardar el mundo en disco"
        ),
    }
}

/// Vuelca `loaded` (mapa devuelto por [`lpersist::WorldStorage::load_all`])
/// en el mapa del servidor y devuelve cuántos bloques fusionó.
///
/// Recorre las posiciones en el orden determinista de
/// [`lmap::Map::sorted_positions`]; por cada una, `get_or_create_block` en
/// el mapa del servidor y copia del contenido del bloque cargado bajo el lock
/// de escritura (ver la cabecera del módulo: la carga ocurre antes de
/// aceptar conexiones, el mapa del servidor está vacío y copiar es seguro).
fn merge_loaded_map(inner: &Inner, loaded: &lmap::Map) -> usize {
    let mut map = lock_map(&inner.map);
    let mut merged = 0usize;
    for pos in loaded.sorted_positions() {
        // El mapa cargado acaba de constrarse en load_all: toda posición de
        // sorted_positions tiene bloque. Si por un bug interno faltara, se
        // salta en vez de paniquear.
        let Some(src) = loaded.get_block(pos).ok() else {
            continue;
        };
        let dst = map.get_or_create_block(pos);
        *write_block(&dst) = (*read_block(&src)).clone();
        merged += 1;
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ServerConfig;
    use lcore::V3S;
    use lmap::{Map, MapNode};
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Directorio temporal único por test: `std::env::temp_dir()` + id de
    /// proceso + contador + etiqueta (sin crate `tempfile`). Se limpia al
    /// soltar (Drop).
    struct TempWorld(std::path::PathBuf);

    impl TempWorld {
        fn new(tag: &str) -> Self {
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir()
                .join(format!("lserver-persist-{tag}-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("crear dir temporal");
            Self(dir)
        }
    }

    impl Drop for TempWorld {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// `Inner` de prueba con la config dada.
    fn test_inner(config: ServerConfig) -> Inner {
        Inner::new(config)
    }

    /// Con el flag APAGADO (default), `load_world` no toca el filesystem ni
    /// el mapa, aunque el directorio exista con bloques guardados.
    #[test]
    fn load_world_disabled_flag_is_a_noop() {
        let world = TempWorld::new("load-off");
        // Mundo guardado de antemano (con lpersist directo).
        let storage = lpersist::WorldStorage::new(world.0.clone());
        let mut map = Map::new();
        let block = map.get_or_create_block(V3S::new(1, 2, 3));
        write_block(&block)
            .set_node(V3S::ZERO, MapNode::new(lworldgen::ID_STONE))
            .expect("coordenada");
        storage.save_all(&map).expect("guardar");

        // Servidor con save_enabled apagado: nada se carga.
        let inner = test_inner(ServerConfig::with_port(0).with_world_dir(world.0.clone()));
        load_world(&inner);
        assert_eq!(lock_map(&inner.map).block_count(), 0);
    }

    /// Con el flag ACTIVO y un directorio con bloques guardados, el mapa del
    /// servidor recibe los bloques (fusión) con su contenido intacto.
    #[test]
    fn load_world_merges_saved_blocks() {
        let world = TempWorld::new("load-on");
        let storage = lpersist::WorldStorage::new(world.0.clone());
        let mut map = Map::new();
        let pos = V3S::new(-2, 5, 7);
        let block = map.get_or_create_block(pos);
        write_block(&block)
            .set_node(V3S::new(3, 4, 5), MapNode::new(lworldgen::ID_DIRT))
            .expect("coordenada");
        storage.save_all(&map).expect("guardar");

        let inner = test_inner(
            ServerConfig::with_port(0)
                .with_save_enabled(true)
                .with_world_dir(world.0.clone()),
        );
        load_world(&inner);

        let server_map = lock_map(&inner.map);
        assert_eq!(server_map.block_count(), 1);
        let loaded = server_map.get_block(pos).expect("bloque fusionado");
        let node = read_block(&loaded)
            .get_node(V3S::new(3, 4, 5))
            .expect("coordenada");
        assert_eq!(node.content(), lworldgen::ID_DIRT);
    }

    /// Con el flag ACTIVO y un directorio AUSENTE: mundo nuevo, sin error ni
    /// pánico (el arranque nunca falla por persistencia).
    #[test]
    fn load_world_missing_dir_starts_fresh() {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir()
            .join(format!(
                "lserver-persist-missing-{}-{n}",
                std::process::id()
            ))
            .join("mundo-inexistente");
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!dir.exists());

        let inner = test_inner(
            ServerConfig::with_port(0)
                .with_save_enabled(true)
                .with_world_dir(dir.clone()),
        );
        load_world(&inner);
        assert_eq!(lock_map(&inner.map).block_count(), 0);
        assert!(!dir.exists(), "load_world no debe crear el directorio");
    }

    /// Con el flag ACTIVO, `save_world` escribe los archivos de bloques y
    /// loguea cuántos guardó (asiértalo vía lpersist: round-trip).
    #[test]
    fn save_world_writes_block_files() {
        let world = TempWorld::new("save-on");
        let inner = test_inner(
            ServerConfig::with_port(0)
                .with_save_enabled(true)
                .with_world_dir(world.0.clone()),
        );
        // Poblar el mapa del servidor con dos bloques.
        let pos_a = V3S::new(0, 0, 0);
        let pos_b = V3S::new(i16::MIN, 3, i16::MAX);
        for pos in [pos_a, pos_b] {
            let block = {
                let mut map = lock_map(&inner.map);
                map.get_or_create_block(pos)
            };
            write_block(&block)
                .set_node(V3S::ZERO, MapNode::new(lworldgen::ID_GRASS))
                .expect("coordenada");
        }

        save_world(&inner);

        // Los archivos existen y el round-trip conserva el contenido.
        let storage = lpersist::WorldStorage::new(world.0.clone());
        assert!(storage.has_block(pos_a));
        assert!(storage.has_block(pos_b));
        let reloaded = storage.load_all().expect("load_all");
        assert_eq!(reloaded.block_count(), 2);
        let block = reloaded.get_block(pos_b).expect("bloque");
        assert_eq!(
            read_block(&block)
                .get_node(V3S::ZERO)
                .expect("coordenada")
                .content(),
            lworldgen::ID_GRASS
        );
    }

    /// Con el flag APAGADO, `save_world` no escribe NADA (aunque el mapa
    /// tenga bloques): cero escrituras en disco.
    #[test]
    fn save_world_disabled_flag_writes_nothing() {
        let world = TempWorld::new("save-off");
        let inner = test_inner(ServerConfig::with_port(0).with_world_dir(world.0.clone()));
        {
            let mut map = lock_map(&inner.map);
            map.get_or_create_block(V3S::ZERO);
        }
        save_world(&inner);
        // El directorio temporal existe (lo creó TempWorld) pero no hay
        // bloques/ ni archivos .bin.
        let blocks_dir = world.0.join("blocks");
        assert!(
            !blocks_dir.exists(),
            "flag inactivo: no debe crearse el directorio blocks/"
        );
    }

    /// Round-trip completo a través de los dos helpers: guardar y volver a
    /// cargar reconstruye el mapa del servidor.
    #[test]
    fn save_then_load_round_trip() {
        let world = TempWorld::new("roundtrip");
        let config = || {
            ServerConfig::with_port(0)
                .with_save_enabled(true)
                .with_world_dir(world.0.clone())
        };
        let first = test_inner(config());
        let pos = V3S::new(4, -5, 6);
        let block = {
            let mut map = lock_map(&first.map);
            map.get_or_create_block(pos)
        };
        write_block(&block)
            .set_node(V3S::new(1, 1, 1), MapNode::new(lworldgen::ID_STONE))
            .expect("coordenada");
        save_world(&first);

        let second = test_inner(config());
        load_world(&second);
        let map = lock_map(&second.map);
        assert_eq!(map.block_count(), 1);
        let loaded = map.get_block(pos).expect("bloque");
        assert_eq!(
            read_block(&loaded)
                .get_node(V3S::new(1, 1, 1))
                .expect("coordenada")
                .content(),
            lworldgen::ID_STONE
        );
    }

    /// `merge_loaded_map` copia nodo a nodo (param1/param2 incluidos) de un
    /// mapa fuente al mapa del servidor, y el mapa fuente queda intacto
    /// (copiado, no movido).
    #[test]
    fn merge_copies_every_node() {
        let inner = test_inner(ServerConfig::with_port(0));
        let mut source = Map::new();
        let pos = V3S::new(9, 9, 9);
        let src = source.get_or_create_block(pos);
        const MARKS: [(i16, i16, i16); 3] = [(0, 0, 0), (15, 15, 15), (3, 7, 11)];
        {
            let mut guard = write_block(&src);
            for &(x, y, z) in &MARKS {
                guard
                    .set_node(
                        V3S::new(x, y, z),
                        MapNode {
                            param0: lworldgen::ID_WATER.0,
                            param1: 0x3c,
                            param2: 200,
                        },
                    )
                    .expect("coordenada");
            }
        }
        let merged = merge_loaded_map(&inner, &source);
        assert_eq!(merged, 1);

        // El destino tiene los nodos marcados con sus params.
        {
            let map = lock_map(&inner.map);
            let dst = map.get_block(pos).expect("bloque fusionado");
            let guard = read_block(&dst);
            for &(x, y, z) in &MARKS {
                let node = guard.get_node(V3S::new(x, y, z)).expect("coordenada");
                assert_eq!(node.param0, lworldgen::ID_WATER.0);
                assert_eq!(node.param1, 0x3c);
                assert_eq!(node.param2, 200);
            }
        }

        // El mapa fuente sigue intacto (los mismos nodos marcados).
        let src_again = source.get_block(pos).expect("fuente intacta");
        let guard = read_block(&src_again);
        for &(x, y, z) in &MARKS {
            let node = guard.get_node(V3S::new(x, y, z)).expect("coordenada");
            assert_eq!(node.param0, lworldgen::ID_WATER.0);
            assert_eq!(node.param1, 0x3c);
        }
    }
}
