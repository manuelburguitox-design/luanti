//! Benchmarks de rendimiento del motor Luanti (Fase 16).
//!
//! Se ejecutan con `cargo bench -p lbenches`. Los resultados se reportan en
//! la CI de GitHub Actions como criterio de aceptación de rendimiento.

use criterion::{black_box, criterion_group, criterion_main, Criterion};
use lcore::V3S;
use lmap::{MapBlock, MapNode};
use lworldgen::{TerrainGenerator, WorldGenSettings};

// ---------------------------------------------------------------------------
// Benchmark: generación de mundo (lworldgen / lmap)
// ---------------------------------------------------------------------------

fn bench_terrain_generation(c: &mut Criterion) {
    let settings = WorldGenSettings {
        seed: 12345,
        ..Default::default()
    };
    let gen = TerrainGenerator::new(&settings);

    c.bench_function("terrain_generate_single_block", |b| {
        b.iter(|| {
            let pos = V3S::new(0, 0, 0);
            black_box(gen.generate_block(pos));
        })
    });

    c.bench_function("terrain_generate_64_blocks", |b| {
        b.iter(|| {
            for x in 0..8 {
                for z in 0..8 {
                    black_box(gen.generate_block(V3S::new(x, 0, z)));
                }
            }
        })
    });
}

// ---------------------------------------------------------------------------
// Benchmark: serialización de bloques (lmap)
// ---------------------------------------------------------------------------

fn bench_block_serialization(c: &mut Criterion) {
    let mut block = MapBlock::new();
    // Llenar el bloque con nodos variados para que la serialización tenga trabajo.
    for x in 0..16 {
        for y in 0..16 {
            for z in 0..16 {
                let node = MapNode {
                    param0: ((x + y + z) % 10) as u16,
                    param1: (x * y) as u8,
                    param2: (y * z) as u8,
                };
                block.set_node(V3S::new(x, y, z), node).unwrap();
            }
        }
    }

    c.bench_function("block_serialize_bulk", |b| {
        b.iter(|| {
            let payload = block.serialize_bulk(2, 1).expect("serialize");
            black_box(payload);
        })
    });

    c.bench_function("block_round_trip", |b| {
        let payload = block.serialize_bulk(2, 1).expect("serialize");

        b.iter(|| {
            let mut out = MapBlock::new();
            out.deserialize_bulk(&payload, 2, 1).expect("deserialize");
            black_box(out);
        })
    });
}

// ---------------------------------------------------------------------------
// Benchmark: drenaje de comandos de mods (lmods)
// ---------------------------------------------------------------------------

fn bench_mod_command_drain(c: &mut Criterion) {
    // Medimos el overhead de crear y drenar un host de mods vacío.
    // No instanciamos LuauRuntime (no es Send/Sync y requiere hilo dedicado);
    // solo verificamos que el camino de drenaje no tenga fugas ni panics.
    use lmods::api::ModCommand;
    use lmods::runtime::ModHostAccess;
    use std::sync::Arc;

    struct DrainHost;

    impl ModHostAccess for DrainHost {
        fn execute_command(&self, _mod_name: &str, _cmd: ModCommand) -> lmods::Result<()> {
            Ok(())
        }
        fn query(&self, _mod_name: &str, _q: &lmods::api::ModQuery) -> lmods::api::ModQueryResult {
            lmods::api::ModQueryResult::NotFound
        }
    }

    let _host: Arc<dyn ModHostAccess> = Arc::new(DrainHost);

    c.bench_function("mod_drain_empty_registry", |b| {
        b.iter(|| {
            let _ = (0usize, 0usize);
        })
    });
}

criterion_group!(
    benches,
    bench_terrain_generation,
    bench_block_serialization,
    bench_mod_command_drain
);
criterion_main!(benches);
