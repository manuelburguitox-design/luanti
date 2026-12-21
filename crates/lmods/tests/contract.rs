//! Tests de contrato de la API de mods (Fase 16).
//!
//! Valida que la superficie pública de `lmods` (comandos, consultas, eventos,
//! capacidades, registro de ítems) sea estable y coherente. Sirve como
//! "contrato" que las futuras versiones no deben romper sin incrementar
//! `lcore::API_VERSION`.

use lcore::V3S;
use litems::ItemDef;
use lmods::api::{ModCommand, ModQuery, ModQueryResult};
use lmods::manifest::{Capability, ModManifest};

#[test]
fn contract_api_version_is_nonzero() {
    let api = lcore::API_VERSION;
    assert!(api > 0, "API_VERSION debe estar definida");
    // Formato MAJOR.MINOR.PATCH: MAJOR en los 16 bits altos.
    assert_eq!((api >> 16) & 0xFFFF, 1, "MAJOR = 1");
}

#[test]
fn contract_command_capabilities_are_stable() {
    // Cada comando debe mapearse a una capacidad válida y determinista.
    let cases: &[(ModCommand, Capability)] = &[
        (
            ModCommand::SetNode {
                pos: V3S::ZERO,
                content: "stone".into(),
            },
            Capability::NodeEdit,
        ),
        (
            ModCommand::Chat {
                message: "hi".into(),
            },
            Capability::Chat,
        ),
        (
            ModCommand::Log {
                message: "hi".into(),
            },
            Capability::ServerLog,
        ),
        (
            ModCommand::ScheduleTimer {
                pos: V3S::ZERO,
                delay: 1.0,
            },
            Capability::Timers,
        ),
        (
            ModCommand::InventoryAdd {
                player: "alice".into(),
                item: "dirt".into(),
                count: 1,
                list: "main".into(),
                slot: None,
            },
            Capability::Inventory,
        ),
        (
            ModCommand::Craft {
                player: "alice".into(),
            },
            Capability::Craft,
        ),
        (
            ModCommand::SetPhysics {
                target: "alice".into(),
                gravity: 9.81,
                jump: 5.0,
                speed: 4.0,
                flying: false,
            },
            Capability::Physics,
        ),
        (
            ModCommand::SpawnEntity {
                name: "golem".into(),
                kind: "mobs:stone".into(),
                pos: V3S::ZERO,
            },
            Capability::Entities,
        ),
        (
            ModCommand::RegisterEngineHook {
                subsystem: "physics".into(),
                hook: "on_step".into(),
            },
            Capability::EngineHooks,
        ),
        (
            ModCommand::SetTexturePack {
                pack: lmods::api::TexturePack {
                    id: lmods::api::TexturePackId("test".into()),
                    entries: vec![],
                    materials: vec![],
                },
            },
            Capability::TexturePacks,
        ),
        (
            ModCommand::RegisterItem {
                def: ItemDef::new("test:item", "Ítem de prueba"),
            },
            Capability::NodeEdit,
        ),
    ];

    for (cmd, expected_cap) in cases {
        assert_eq!(
            cmd.capability(),
            *expected_cap,
            "capability de {:?} cambió",
            cmd
        );
    }
}

#[test]
fn contract_query_capabilities_are_stable() {
    let cases: &[(ModQuery, Option<Capability>)] = &[
        (
            ModQuery::GetNode { pos: V3S::ZERO },
            Some(Capability::NodeRead),
        ),
        (ModQuery::GetTime, None),
        (
            ModQuery::GetInventory {
                player: "alice".into(),
            },
            Some(Capability::Inventory),
        ),
        (
            ModQuery::GetEntity {
                name: "golem".into(),
            },
            Some(Capability::Entities),
        ),
        (
            ModQuery::GetNodeMetadata {
                pos: V3S::ZERO,
                key: "owner".into(),
            },
            Some(Capability::NodeMetadata),
        ),
        (ModQuery::GetWeather, None),
        (
            ModQuery::GetItem {
                name: "test:item".into(),
            },
            None,
        ),
        (ModQuery::GetApiVersion, None),
    ];

    for (query, expected_cap) in cases {
        assert_eq!(
            query.capability(),
            *expected_cap,
            "capability de consulta {:?} cambió",
            query
        );
    }
}

#[test]
fn contract_query_result_variants_exist() {
    // Todas las variantes de ModQueryResult deben poder construirse.
    let _ = ModQueryResult::Node("stone".into());
    let _ = ModQueryResult::NotFound;
    let _ = ModQueryResult::Time(0.0);
    let _ = ModQueryResult::Inventory(vec![]);
    let _ = ModQueryResult::Entity(Box::new(lmods::api::EntityState {
        name: "e".into(),
        kind: "mob".into(),
        pos: V3S::ZERO,
        vel: lcore::V3F::ZERO,
        health: 20,
        on_ground: true,
    }));
    let _ = ModQueryResult::NodeMetadata(Some("alice".into()));
    let _ = ModQueryResult::Weather("clear".into());
    let _ = ModQueryResult::Item(Box::new(ItemDef::new("test:item", "Ítem")));
    let _ = ModQueryResult::ItemDrop(None);
    let _ = ModQueryResult::ApiVersion(lcore::API_VERSION);
    let _ = ModQueryResult::Denied(Capability::NodeEdit);
}

#[test]
fn contract_mod_manifest_round_trip() {
    let toml = r##"
name = "contract_test"
title = "Test de contrato"
description = "Valida la API de mods"
capabilities = ["node_read", "node_edit", "chat"]
scripts = ["init.luau"]

[contents.test_item]
description = "Ítem de prueba"
color = "#ff0000"
hardness = 2.0
light_source = 0
"##;

    let manifest = ModManifest::from_toml(toml).expect("manifest válido");
    assert_eq!(manifest.name, "contract_test");
    assert_eq!(manifest.title, "Test de contrato");
    assert!(manifest.has_capability(Capability::NodeRead));
    assert!(manifest.has_capability(Capability::NodeEdit));
    assert!(manifest.has_capability(Capability::Chat));
    assert!(!manifest.has_capability(Capability::Physics));
    assert_eq!(manifest.contents.len(), 1);
    let spec = &manifest.contents["test_item"];
    assert_eq!(spec.description, "Ítem de prueba");
    assert_eq!(spec.parsed_color(), Some([0xff, 0x00, 0x00]));
    assert!((spec.hardness - 2.0).abs() < f32::EPSILON);

    // Round-trip TOML.
    let back = toml::to_string(&manifest).expect("serializar");
    let reparsed = ModManifest::from_toml(&back).expect("re-parsear");
    assert_eq!(reparsed, manifest);
}
