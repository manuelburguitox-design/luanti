//! Servicio de gameplay sobre el estado compartido ([`Inner`]): inventarios
//! por jugador + registro de crafteo.
//!
//! Módulo interno (la API pública son los métodos de [`crate::Server`] y el
//! puente de mods en [`crate::mods`]): reúne las piezas puras
//! ([`crate::inventory`], [`crate::crafting`]) con el estado compartido del
//! servidor (los tres `Mutex` nuevos de [`Inner`]: `inventories`, `crafts`,
//! `stack_limits`), con el patrón de locks del crate (corto, veneno
//! recuperado vía [`lock_shared`], nunca sostenido a través de un `.await`).
//!
//! # Ciclo de vida de los inventarios (documentado)
//!
//! * **Lazy**: el inventario de un jugador se crea la primera vez que se le
//!   escribe (`add_items`/`add_items_at`/`craft`); las lecturas y los
//!   [`remove_items`] sobre jugadores desconocidos NO crean nada (devuelven
//!   el inventario vacío / [`InventoryError::InsufficientItems`] con
//!   `available: 0`).
//! * **En memoria**: viven durante la vida del servidor. La persistencia a
//!   disco se DIFIERE (junto con la UI de cliente y el cable de
//!   inventario — propuesta en el reporte de la fase).
//! * **Sin gate de settings**: las APIs son servicio interno; el gate de
//!   acceso (qué conexión o mod puede llamarlas) lo decidirá el llamador
//!   futuro. El puente de mods SÍ está gated: capacidades `inventory`/`craft`
//!   de `lmods` (doble barrera: runtime + [`crate::mods::ServerHost`]).
//!
//! # Crafteo ([`craft`])
//!
//! Resolución del grid ([`crate::crafting::CraftRegistry::match_grid`],
//! prioridades upstream) + colocación del resultado en el slot
//! `craftresult` (misma comprobación que `list_craftresult->itemFits(0,
//! crafted)` upstream, `src/inventorymanager.cpp`) + consumo del grid (−1 a
//! cada celda no vacía, `craftDecrementInput` upstream). Atómico: un solo
//! lock de por medio; si el resultado no cabe, el grid NO se consume.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};

use crate::crafting::{
    CraftError, CraftRegistry, CraftStatus, RecipeId, ShapedRecipe, ShapelessRecipe,
};
use crate::inventory::{
    InventoryError, InventoryListId, ItemStack, ItemStackLimits, PlayerInventory,
};
use crate::server::{lock_shared, Inner};

/// Bloquea el mapa de inventarios por jugador, recuperándose de un veneno
/// (patrón del crate: ver [`lock_shared`]).
pub(crate) fn lock_inventories(
    inventories: &Mutex<HashMap<String, PlayerInventory>>,
) -> MutexGuard<'_, HashMap<String, PlayerInventory>> {
    lock_shared("inventarios de jugadores", inventories)
}

/// Bloquea el registro de recetas de crafteo, recuperándose de un veneno.
pub(crate) fn lock_crafts(crafts: &Mutex<CraftRegistry>) -> MutexGuard<'_, CraftRegistry> {
    lock_shared("registro de crafteo", crafts)
}

/// Bloquea el registro de límites de stack por item, recuperándose de un
/// veneno.
pub(crate) fn lock_limits(limits: &Mutex<ItemStackLimits>) -> MutexGuard<'_, ItemStackLimits> {
    lock_shared("límites de stack", limits)
}

/// Añade `count` unidades de `item` a la lista `id` del inventario de
/// `player` (lo crea lazy si no existe). Colocación automática con apilado
/// (semántica [`InventoryList::add_item`]); devuelve el *leftover* (cuánto
/// no cupo).
///
/// # Errors
///
/// [`InventoryError::EmptyPlayerName`] si `player` está vacío; los mismos
/// de [`InventoryList::add_item`] para `item`/`count`/límites.
pub(crate) fn add_items(
    inner: &Inner,
    player: &str,
    list: InventoryListId,
    item: &str,
    count: u16,
) -> Result<u16, InventoryError> {
    if player.is_empty() {
        return Err(InventoryError::EmptyPlayerName);
    }
    let stack_max = lock_limits(&inner.stack_limits).max_for(item);
    let mut inventories = lock_inventories(&inner.inventories);
    let inventory = inventories.entry(player.to_owned()).or_default();
    inventory.add_to(list, item, count, stack_max)
}

/// Añade `count` unidades de `item` al slot `slot` CONCRETO de la lista `id`
/// del inventario de `player` (lo crea lazy si no existe). Es la puerta de
/// los mods para llenar el grid de crafteo (un ítem por celda, como hace el
/// jugador arrastrando en la UI upstream).
///
/// Semántica de `ItemStack::addItem` upstream aplicada al slot
/// (`src/inventory.cpp`): slot vacío → colocar el stack entero (aunque
/// exceda el máximo, como upstream); mismo item → fusionar hasta el máximo
/// (devuelve el *leftover* que no cupo); item distinto → no colocar nada
/// (leftover = `count`).
///
/// # Errors
///
/// [`InventoryError::EmptyPlayerName`] si `player` está vacío;
/// [`InventoryError::IndexOutOfRange`] si `slot` queda fuera del ancho de la
/// lista; los mismos de validación de `item`/`count`.
pub(crate) fn add_items_at(
    inner: &Inner,
    player: &str,
    list: InventoryListId,
    item: &str,
    count: u16,
    slot: u16,
) -> Result<u16, InventoryError> {
    if player.is_empty() {
        return Err(InventoryError::EmptyPlayerName);
    }
    if item.is_empty() {
        return Err(InventoryError::EmptyItemName);
    }
    if count == 0 {
        return Err(InventoryError::ZeroCount);
    }
    let stack_max = lock_limits(&inner.stack_limits).max_for(item);
    let index = usize::from(slot);
    if index >= list.width() {
        return Err(InventoryError::IndexOutOfRange {
            index,
            width: list.width(),
        });
    }
    let mut inventories = lock_inventories(&inner.inventories);
    let inventory = inventories.entry(player.to_owned()).or_default();
    let list_ref = inventory.list_mut(list);
    match list_ref.get(index).cloned() {
        None => {
            list_ref.set(index, Some(ItemStack::new(item, count)))?;
            Ok(0)
        }
        Some(existing) if existing.item == item => {
            // La fusión no excede `stack_max` (to_add ≤ space = max − count).
            let space = stack_max.saturating_sub(existing.count);
            let to_add = space.min(count);
            if to_add > 0 {
                let merged = existing.count + to_add;
                list_ref.set(index, Some(ItemStack::new(item, merged)))?;
            }
            Ok(count - to_add)
        }
        // Item distinto: upstream no coloca nada y devuelve el leftover.
        Some(_) => Ok(count),
    }
}

/// Quita `count` unidades de `item` de la lista `id` del inventario de
/// `player` (atómico: si no hay suficiente, error y nada se quita). Un
/// jugador sin inventario NO se crea: devuelve
/// [`InventoryError::InsufficientItems`] con `available: 0`.
///
/// # Errors
///
/// [`InventoryError::EmptyPlayerName`] si `player` está vacío;
/// [`InventoryError::InsufficientItems`] si no hay suficiente (incluido el
/// caso jugador-desconocido); los mismos de [`InventoryList::remove_item`].
pub(crate) fn remove_items(
    inner: &Inner,
    player: &str,
    list: InventoryListId,
    item: &str,
    count: u16,
) -> Result<(), InventoryError> {
    if player.is_empty() {
        return Err(InventoryError::EmptyPlayerName);
    }
    let mut inventories = lock_inventories(&inner.inventories);
    let Some(inventory) = inventories.get_mut(player) else {
        return Err(InventoryError::InsufficientItems {
            item: item.to_owned(),
            requested: count,
            available: 0,
        });
    };
    inventory.remove_from(list, item, count)
}

/// Mueve hasta `count` unidades del slot `from_slot` de la lista `from` al
/// slot `to_slot` de la lista `to` del inventario de `player` (ola 3, cable
/// de inventario: lo maneja el handler de `TOSERVER_INVENTORY_MOVE`).
///
/// Semántica (espejo de [`PlayerInventory::move_slot`] con cantidad):
///
/// * `count >= 1` (el subset NO admite el centinela upstream `count = 0` =
///   "todo" de `IMoveAction`; ver [`crate::inventory`] y la doc de
///   `lnet::TOSERVER_INVENTORY_MOVE`). Si `count` excede el stack del
///   origen, se mueve el stack entero.
/// * Stack COMPLETO (o `count` >= stack): delega en
///   [`PlayerInventory::move_slot`] —la primitiva ya testeada— con sus
///   mismas reglas de destino (destino vacío → mover; mismo item → fusionar
///   hasta `stack_max` atómicamente; item distinto →
///   [`InventoryError::SlotOccupied`]).
/// * Stack PARCIAL (`count` < stack): mismas reglas de destino, compostas
///   con [`InventoryList::set`] (ya testeado): origen → resto, destino →
///   movidas (o la fusión). TODAS las comprobaciones ocurren ANTES de
///   mutar (atomicidad: un rechazo no deja el inventario a medias).
/// * Mismo slot (`from == to` y mismo índice): no-op `Ok` (espejo de
///   [`PlayerInventory::move_slot`], aunque el origen esté vacío).
/// * Un jugador SIN inventario (o un slot de origen vacío) devuelve
///   [`InventoryError::EmptySlot`]: las operaciones de movimiento NO crean
///   inventarios (mismo ciclo de vida lazy que el resto del servicio).
///
/// # Errors
///
/// * [`InventoryError::EmptyPlayerName`] si `player` está vacío.
/// * [`InventoryError::ZeroCount`] si `count == 0`.
/// * [`InventoryError::IndexOutOfRange`] si algún índice queda fuera del
///   ancho de su lista (comprobado ANTES de mutar).
/// * [`InventoryError::EmptySlot`] si el origen está vacío (o el jugador no
///   tiene inventario).
/// * [`InventoryError::SlotOccupied`] si el destino tiene otro item.
/// * [`InventoryError::StackLimitExceeded`] si la fusión excede `stack_max`
///   (el límite se resuelve por el item del ORIGEN, como en
///   [`PlayerInventory::move_slot`]).
pub(crate) fn move_items(
    inner: &Inner,
    player: &str,
    from: InventoryListId,
    from_slot: u16,
    to: InventoryListId,
    to_slot: u16,
    count: u16,
) -> Result<(), InventoryError> {
    if player.is_empty() {
        return Err(InventoryError::EmptyPlayerName);
    }
    if count == 0 {
        return Err(InventoryError::ZeroCount);
    }
    let mut inventories = lock_inventories(&inner.inventories);
    // Sin inventario el origen está vacío siempre: no se crea (las
    // operaciones fallidas no crean estado; ver la doc del módulo).
    let Some(inventory) = inventories.get_mut(player) else {
        return Err(InventoryError::EmptySlot {
            list: from.as_str().to_owned(),
            index: usize::from(from_slot),
        });
    };
    // Rangos de AMBOS slots ANTES de tocar nada (atómico; mismo orden
    // conceptual que PlayerInventory::move_slot).
    if usize::from(from_slot) >= from.width() {
        return Err(InventoryError::IndexOutOfRange {
            index: usize::from(from_slot),
            width: from.width(),
        });
    }
    if usize::from(to_slot) >= to.width() {
        return Err(InventoryError::IndexOutOfRange {
            index: usize::from(to_slot),
            width: to.width(),
        });
    }
    // Mismo slot: no-op (espejo de move_slot/upstream, aunque esté vacío).
    if from == to && from_slot == to_slot {
        return Ok(());
    }
    let Some(source) = inventory.list(from).get(usize::from(from_slot)).cloned() else {
        return Err(InventoryError::EmptySlot {
            list: from.as_str().to_owned(),
            index: usize::from(from_slot),
        });
    };
    // Límite de stack del item del origen (lock anidado inventarios →
    // límites, el mismo orden que `craft`; nunca al revés).
    let stack_max = lock_limits(&inner.stack_limits).max_for(&source.item);
    let moving = count.min(source.count);
    if moving == source.count {
        // Stack completo: la primitiva ya testeada resuelve destino,
        // fusión y atomicidad.
        return inventory.move_slot(
            from,
            usize::from(from_slot),
            to,
            usize::from(to_slot),
            stack_max,
        );
    }
    // Stack parcial: mismas reglas de destino que move_slot, decididas
    // ANTES de mutar (atomicidad) y aplicadas con `set` (testeado).
    let remainder = source.count - moving;
    let destination = inventory.list(to).get(usize::from(to_slot)).cloned();
    match destination {
        // Destino vacío: mover las `moving` unidades; el resto queda.
        None => {
            inventory.list_mut(from).set(
                usize::from(from_slot),
                Some(ItemStack::new(&source.item, remainder)),
            )?;
            inventory.list_mut(to).set(
                usize::from(to_slot),
                Some(ItemStack::new(&source.item, moving)),
            )?;
            Ok(())
        }
        // Mismo item: fusión atómica (si no cabe entera, nada se mueve).
        Some(target) if target.item == source.item => {
            if u32::from(target.count) + u32::from(moving) > u32::from(stack_max) {
                return Err(InventoryError::StackLimitExceeded {
                    item: source.item,
                    to_list: to.as_str().to_owned(),
                    to_index: usize::from(to_slot),
                    stack_max,
                });
            }
            let merged = target.count + moving;
            inventory.list_mut(from).set(
                usize::from(from_slot),
                Some(ItemStack::new(&source.item, remainder)),
            )?;
            inventory.list_mut(to).set(
                usize::from(to_slot),
                Some(ItemStack::new(&target.item, merged)),
            )?;
            Ok(())
        }
        // Item distinto: denegado sin mutar (espejo de move_slot).
        Some(target) => Err(InventoryError::SlotOccupied {
            to_list: to.as_str().to_owned(),
            to_index: usize::from(to_slot),
            held: target.item,
        }),
    }
}

/// Snapshot (clon) del inventario de `player`. Un jugador desconocido
/// devuelve el inventario vacío ESTÁNDAR (no lo crea: las lecturas no
/// mutan).
#[must_use]
pub(crate) fn inventory_snapshot(inner: &Inner, player: &str) -> PlayerInventory {
    lock_inventories(&inner.inventories)
        .get(player)
        .cloned()
        .unwrap_or_default()
}

/// Listado de stacks no vacíos del inventario de `player` (lo consume la
/// consulta `get_inventory` del puente de mods; jugador desconocido →
/// listado vacío).
#[must_use]
pub(crate) fn inventory_listing(inner: &Inner, player: &str) -> Vec<(String, u16)> {
    inventory_snapshot(inner, player).listing()
}

/// Solicita el crafteo de `player`: resuelve su grid de crafteo contra el
/// registro, coloca el resultado en el slot `craftresult` y consume el grid.
///
/// Denegaciones (no son errores de programación, ver [`CraftStatus`]):
/// [`CraftStatus::NoRecipe`] (grid vacío o sin receta; jugador sin
/// inventario) y [`CraftStatus::ResultBlocked`] (slot de resultado ocupado
/// por un item distinto o sin espacio para la suma — como upstream: el
/// crafteo se rechaza, el grid NO se consume).
#[must_use]
pub(crate) fn craft(inner: &Inner, player: &str) -> CraftStatus {
    if player.is_empty() {
        return CraftStatus::NoRecipe;
    }
    // 1. Resolución del grid (sin mutar).
    let matched = {
        let inventories = lock_inventories(&inner.inventories);
        let Some(inventory) = inventories.get(player) else {
            // Sin inventario el grid está vacío: sin receta.
            return CraftStatus::NoRecipe;
        };
        let crafts = lock_crafts(&inner.crafts);
        crafts.match_grid(inventory.craft_grid.slots())
    };
    let Some(found) = matched else {
        return CraftStatus::NoRecipe;
    };
    // 2. Colocación + consumo, atómicos (un solo lock del mapa).
    let mut inventories = lock_inventories(&inner.inventories);
    let Some(inventory) = inventories.get_mut(player) else {
        // No debería ocurrir (el jugador existía un momento atrás): defensivo.
        return CraftStatus::NoRecipe;
    };
    let result_max = lock_limits(&inner.stack_limits).max_for(&found.result.item);
    // ¿Cabe el resultado en el slot? (itemFits upstream: slot vacío cabe
    // siempre —aun sobredimensionado—; slot del mismo item solo si la suma
    // cabe; item distinto nunca).
    let fits = match inventory.craft_result.get(0) {
        None => true,
        Some(existing) if existing.item == found.result.item => {
            u32::from(existing.count) + u32::from(found.result.count) <= u32::from(result_max)
        }
        Some(_) => false,
    };
    if !fits {
        return CraftStatus::ResultBlocked;
    }
    if let Some(existing) = inventory.craft_result.get(0).cloned() {
        // Slot del mismo item: fusionar (cabe, chequeado arriba).
        let merged = existing.count + found.result.count;
        if inventory
            .craft_result
            .set(0, Some(ItemStack::new(&existing.item, merged)))
            .is_err()
        {
            // Índice 0 de una lista de 1 slot: inalcanzable.
            return CraftStatus::ResultBlocked;
        }
    } else if inventory
        .craft_result
        .set(0, Some(found.result.clone()))
        .is_err()
    {
        return CraftStatus::ResultBlocked;
    }
    // 3. Consumo del grid: −1 a cada celda no vacía (craftDecrementInput).
    inventory.craft_grid.decrement_non_empty();
    CraftStatus::Crafted(found.result)
}

/// Registra una receta con forma en el servidor.
///
/// # Errors
///
/// Los de [`CraftRegistry::register_shaped`].
pub(crate) fn register_shaped(inner: &Inner, recipe: ShapedRecipe) -> Result<RecipeId, CraftError> {
    lock_crafts(&inner.crafts).register_shaped(recipe)
}

/// Registra una receta sin forma en el servidor.
///
/// # Errors
///
/// Los de [`CraftRegistry::register_shapeless`].
pub(crate) fn register_shapeless(
    inner: &Inner,
    recipe: ShapelessRecipe,
) -> Result<RecipeId, CraftError> {
    lock_crafts(&inner.crafts).register_shapeless(recipe)
}

/// Nombres de los jugadores con inventario creado (orden determinista;
/// diagnóstico y tests).
#[must_use]
pub(crate) fn player_names(inner: &Inner) -> Vec<String> {
    let mut names: Vec<String> = lock_inventories(&inner.inventories)
        .keys()
        .cloned()
        .collect();
    names.sort();
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ServerConfig;
    use crate::mods::ServerHost;
    use crate::server::Server;
    use lmods::api::{ModCommand, ModQuery, ModQueryResult};
    use lmods::manifest::Capability;
    use lmods::runtime::ModHostAccess;
    use std::sync::Arc;

    /// `Inner` de prueba sin mods (registro vacío).
    fn test_inner() -> Arc<Inner> {
        Arc::new(Inner::new(ServerConfig::with_port(0)))
    }

    /// Registra la receta de referencia: 1 wood vertical (slots 1 y 4 del
    /// grid fila-mayor) → 4 planks.
    fn register_plank_recipe(inner: &Inner) -> RecipeId {
        let recipe = ShapedRecipe::new(
            "planks",
            &["W", "W"],
            [('W', "default:wood")],
            ItemStack::new("default:planks", 4),
        );
        register_shaped(inner, recipe).expect("receta válida")
    }

    /// Flujo COMPLETO con las APIs internas directamente: registro de
    /// receta → uso de inventario (añadir + llenar el grid) → crafteo
    /// (consumo del grid + resultado en `craftresult`).
    #[test]
    fn full_flow_register_recipe_use_inventory_craft() {
        let inner = test_inner();
        assert_eq!(register_plank_recipe(&inner), RecipeId(0));

        // 6 de madera al main de alice (colocación automática, leftover 0).
        assert_eq!(
            add_items(&inner, "alice", InventoryListId::Main, "default:wood", 6).expect("añadir"),
            0
        );

        // Llenar el grid: 1 wood en el slot 1 y otro en el slot 4 (la
        // receta vertical 1×2 casa por bounding box en cualquier posición).
        assert_eq!(
            add_items_at(
                &inner,
                "alice",
                InventoryListId::Craft,
                "default:wood",
                1,
                1
            )
            .expect("slot 1"),
            0
        );
        assert_eq!(
            add_items_at(
                &inner,
                "alice",
                InventoryListId::Craft,
                "default:wood",
                1,
                4
            )
            .expect("slot 4"),
            0
        );

        // Crafteo: el grid se consume y el resultado queda en craftresult.
        match craft(&inner, "alice") {
            CraftStatus::Crafted(result) => {
                assert_eq!(result.item, "default:planks");
                assert_eq!(result.count, 4);
            }
            other => panic!("crafteo inesperado: {other:?}"),
        }
        let inventory = inventory_snapshot(&inner, "alice");
        assert_eq!(
            inventory.count_in(InventoryListId::Main, "default:wood"),
            6,
            "el main no se tocó"
        );
        assert!(inventory.craft_grid.is_clear(), "el grid se consumió");
        assert_eq!(
            inventory.count_in(InventoryListId::CraftResult, "default:planks"),
            4
        );

        // Un segundo crafteo sin ingredients: NoRecipe (el grid quedó vacío).
        assert_eq!(craft(&inner, "alice"), CraftStatus::NoRecipe);

        // Quita items: atómico y por lista.
        remove_items(&inner, "alice", InventoryListId::Main, "default:wood", 2).expect("quitar");
        assert_eq!(
            inventory_snapshot(&inner, "alice").count_in(InventoryListId::Main, "default:wood"),
            4
        );
        assert!(matches!(
            remove_items(&inner, "alice", InventoryListId::Main, "default:wood", 99),
            Err(InventoryError::InsufficientItems { .. })
        ));
    }

    /// Dos jugadores tienen inventarios independientes y el crafteo de uno
    /// no toca al otro.
    #[test]
    fn two_players_craft_independently() {
        let inner = test_inner();
        register_plank_recipe(&inner);

        // bob llena su grid y craftera; alice solo mira.
        add_items_at(&inner, "bob", InventoryListId::Craft, "default:wood", 1, 0).expect("slot 0");
        add_items_at(&inner, "bob", InventoryListId::Craft, "default:wood", 1, 3).expect("slot 3");
        assert!(matches!(craft(&inner, "bob"), CraftStatus::Crafted(_)));
        assert_eq!(craft(&inner, "alice"), CraftStatus::NoRecipe);

        let bob = inventory_snapshot(&inner, "bob");
        assert_eq!(
            bob.count_in(InventoryListId::CraftResult, "default:planks"),
            4
        );
        let alice = inventory_snapshot(&inner, "alice");
        assert!(alice.is_clear(), "alice no creó inventario al leer");
        assert_eq!(
            player_names(&inner),
            vec!["bob".to_owned()],
            "alice no aparece (solo lecturas)"
        );
    }

    /// Las lecturas y los quitas sobre jugadores desconocidos no crean
    /// inventario; el snapshot es el estándar vacío.
    #[test]
    fn reads_and_removes_do_not_create_inventories() {
        let inner = test_inner();
        assert!(inventory_snapshot(&inner, "fantasma").is_clear());
        assert!(inventory_listing(&inner, "fantasma").is_empty());
        assert!(matches!(
            remove_items(&inner, "fantasma", InventoryListId::Main, "default:wood", 1),
            Err(InventoryError::InsufficientItems { available: 0, .. })
        ));
        assert_eq!(craft(&inner, "fantasma"), CraftStatus::NoRecipe);
        assert!(player_names(&inner).is_empty());
    }

    /// El resultado bloquea el crafteo (slot de resultado con otro item):
    /// el grid NO se consume.
    #[test]
    fn blocked_result_slot_keeps_the_grid() {
        let inner = test_inner();
        register_plank_recipe(&inner);
        add_items_at(
            &inner,
            "alice",
            InventoryListId::Craft,
            "default:wood",
            1,
            1,
        )
        .expect("slot 1");
        add_items_at(
            &inner,
            "alice",
            InventoryListId::Craft,
            "default:wood",
            1,
            4,
        )
        .expect("slot 4");
        // Ocupar el slot de resultado con un item distinto.
        add_items(
            &inner,
            "alice",
            InventoryListId::CraftResult,
            "default:stone",
            1,
        )
        .expect("add");

        assert_eq!(craft(&inner, "alice"), CraftStatus::ResultBlocked);
        let inventory = inventory_snapshot(&inner, "alice");
        assert_eq!(
            inventory.count_in(InventoryListId::Craft, "default:wood"),
            2,
            "el grid NO se consumió"
        );
        assert_eq!(
            inventory.count_in(InventoryListId::CraftResult, "default:stone"),
            1
        );
    }

    /// La fusión del resultado en el slot (mismo item) suma y respeta el
    /// límite de stack; si no cabe, ResultBlocked.
    #[test]
    fn result_slot_merges_same_item_up_to_the_limit() {
        let inner = test_inner();
        register_plank_recipe(&inner);
        // 2 planks previos en el slot de resultado.
        add_items(
            &inner,
            "alice",
            InventoryListId::CraftResult,
            "default:planks",
            2,
        )
        .expect("add");
        for slot in [1, 4] {
            add_items_at(
                &inner,
                "alice",
                InventoryListId::Craft,
                "default:wood",
                1,
                slot,
            )
            .expect("add");
        }
        assert!(matches!(craft(&inner, "alice"), CraftStatus::Crafted(_)));
        assert_eq!(
            inventory_snapshot(&inner, "alice")
                .count_in(InventoryListId::CraftResult, "default:planks"),
            6,
            "2 + 4 fusionados"
        );

        // Ahora el slot tiene 6; con límite 99 caben más, así que bajamos el
        // límite a 8 para forzar el bloqueo (6 + 4 > 8).
        lock_limits(&inner.stack_limits)
            .set_max("default:planks", 8)
            .expect("límite");
        for slot in [1, 4] {
            add_items_at(
                &inner,
                "alice",
                InventoryListId::Craft,
                "default:wood",
                1,
                slot,
            )
            .expect("add");
        }
        assert_eq!(craft(&inner, "alice"), CraftStatus::ResultBlocked);
        assert_eq!(
            inventory_snapshot(&inner, "alice")
                .count_in(InventoryListId::CraftResult, "default:planks"),
            6
        );
    }

    /// El límite de stack por item se aplica al añadir (default 99 y
    /// override por registro).
    #[test]
    fn stack_limits_apply_on_add() {
        let inner = test_inner();
        // Default 99: 150 unidades → 99 + 51 en dos slots, leftover 0.
        assert_eq!(
            add_items(&inner, "alice", InventoryListId::Main, "default:wood", 150).expect("add"),
            0
        );
        // Override: tomas de 1 → cada unidad ocupa un slot.
        lock_limits(&inner.stack_limits)
            .set_max("default:tool", 1)
            .expect("límite");
        assert_eq!(
            add_items(&inner, "alice", InventoryListId::Main, "default:tool", 3).expect("add"),
            0
        );
        let inventory = inventory_snapshot(&inner, "alice");
        assert_eq!(inventory.count_in(InventoryListId::Main, "default:tool"), 3);
        assert_eq!(
            inventory.main.used_slots(),
            5,
            "3 slots de tools + 2 de wood"
        );
    }

    /// `add_items_at` con slot ocupado por otro item: leftover = count
    /// (semántica upstream, nada colocado); slot fuera de rango: error.
    #[test]
    fn add_items_at_slot_semantics() {
        let inner = test_inner();
        add_items(&inner, "alice", InventoryListId::Main, "default:stone", 1).expect("add");
        // Slot 0 del main ocupado por stone: wood no cabe → leftover 2.
        assert_eq!(
            add_items_at(&inner, "alice", InventoryListId::Main, "default:wood", 2, 0)
                .expect("add"),
            2
        );
        // Slot fuera de rango.
        assert!(matches!(
            add_items_at(
                &inner,
                "alice",
                InventoryListId::Craft,
                "default:wood",
                1,
                9
            ),
            Err(InventoryError::IndexOutOfRange { width: 9, .. })
        ));
        // Jugador vacío / count 0 / item vacío: errores tipados.
        assert!(matches!(
            add_items(&inner, "", InventoryListId::Main, "default:wood", 1),
            Err(InventoryError::EmptyPlayerName)
        ));
        assert!(matches!(
            add_items(&inner, "alice", InventoryListId::Main, "default:wood", 0),
            Err(InventoryError::ZeroCount)
        ));
    }

    /// Puente de mods COMPLETO (mismo flujo que el de arriba, pero por las
    /// APIs del host que usan los mods): capacidades `inventory` + `craft`,
    /// comandos `inventory_add`/`craft` y consulta `get_inventory`.
    #[test]
    fn mod_bridge_full_craft_flow() {
        let inner = test_inner();
        register_plank_recipe(&inner);
        let host = ServerHost::new(Arc::clone(&inner));
        host.remember_capabilities("crafteador", vec![Capability::Inventory, Capability::Craft]);

        // Dar 1 de madera al main + llenar el grid (slots 1 y 4).
        host.execute_command(
            "crafteador",
            ModCommand::InventoryAdd {
                player: "alice".to_owned(),
                item: "default:wood".to_owned(),
                count: 1,
                list: "main".to_owned(),
                slot: None,
            },
        )
        .expect("la denegación no es un error del host");
        for slot in [1, 4] {
            host.execute_command(
                "crafteador",
                ModCommand::InventoryAdd {
                    player: "alice".to_owned(),
                    item: "default:wood".to_owned(),
                    count: 1,
                    list: "craft".to_owned(),
                    slot: Some(slot),
                },
            )
            .expect("comando con capacidad");
        }

        // Consulta del inventario ANTES de crafter (debe verse el grid).
        let listing = host.query(
            "crafteador",
            &ModQuery::GetInventory {
                player: "alice".to_owned(),
            },
        );
        let ModQueryResult::Inventory(stacks) = listing else {
            panic!("consulta get_inventory debe responder Inventory: {listing:?}");
        };
        assert_eq!(
            stacks,
            vec![
                ("default:wood".to_owned(), 1), // main slot 0
                ("default:wood".to_owned(), 1), // craft slot 1
                ("default:wood".to_owned(), 1), // craft slot 4
            ]
        );

        // Crafteo por comando.
        host.execute_command(
            "crafteador",
            ModCommand::Craft {
                player: "alice".to_owned(),
            },
        )
        .expect("comando con capacidad");

        let inventory = inventory_snapshot(&inner, "alice");
        assert!(inventory.craft_grid.is_clear());
        assert_eq!(
            inventory.count_in(InventoryListId::CraftResult, "default:planks"),
            4
        );
        assert_eq!(inventory.count_in(InventoryListId::Main, "default:wood"), 1);

        // Quite por comando.
        host.execute_command(
            "crafteador",
            ModCommand::InventoryRemove {
                player: "alice".to_owned(),
                item: "default:wood".to_owned(),
                count: 1,
                list: "main".to_owned(),
            },
        )
        .expect("comando con capacidad");
        assert_eq!(
            inventory_snapshot(&inner, "alice").count_in(InventoryListId::Main, "default:wood"),
            0
        );
    }

    /// Segunda barrera del puente: un mod SIN las capacidades de gameplay
    /// queda denegado (logueado, `Ok`) y el inventario no cambia.
    #[test]
    fn mod_bridge_denies_without_capabilities() {
        let inner = test_inner();
        let host = ServerHost::new(Arc::clone(&inner));
        host.remember_capabilities("sin_juego", vec![Capability::Chat]);

        host.execute_command(
            "sin_juego",
            ModCommand::InventoryAdd {
                player: "alice".to_owned(),
                item: "default:wood".to_owned(),
                count: 5,
                list: "main".to_owned(),
                slot: None,
            },
        )
        .expect("denegado sin pánico");
        host.execute_command(
            "sin_juego",
            ModCommand::Craft {
                player: "alice".to_owned(),
            },
        )
        .expect("denegado sin pánico");
        assert!(player_names(&inner).is_empty(), "ningún inventario creado");

        // Mod desconocido: también denegado (default seguro).
        host.execute_command(
            "fantasma",
            ModCommand::InventoryRemove {
                player: "alice".to_owned(),
                item: "default:wood".to_owned(),
                count: 1,
                list: "main".to_owned(),
            },
        )
        .expect("denegado sin pánico");
    }

    /// La API pública de `Server` expone el mismo flujo (registro de
    /// recetas, inventarios, crafteo) sobre su propio `Inner`.
    #[test]
    fn server_public_api_exposes_the_gameplay_flow() {
        let server = Server::new(ServerConfig::with_port(0));
        let id = server
            .register_shaped_recipe(ShapedRecipe::new(
                "planks",
                &["W", "W"],
                [('W', "default:wood")],
                ItemStack::new("default:planks", 4),
            ))
            .expect("receta válida");
        assert_eq!(id, RecipeId(0));

        assert_eq!(
            server
                .add_items("alice", InventoryListId::Main, "default:wood", 2)
                .expect("add"),
            0
        );
        assert_eq!(
            server
                .add_items_at("alice", InventoryListId::Craft, "default:wood", 1, 1)
                .expect("add"),
            0
        );
        assert_eq!(
            server
                .add_items_at("alice", InventoryListId::Craft, "default:wood", 1, 4)
                .expect("add"),
            0
        );
        assert!(matches!(server.craft("alice"), CraftStatus::Crafted(_)));
        let inventory = server.player_inventory("alice");
        assert_eq!(
            inventory.count_in(InventoryListId::CraftResult, "default:planks"),
            4
        );
        assert_eq!(server.player_names(), vec!["alice".to_owned()]);
        assert_eq!(server.item_stack_max("default:wood"), 99);
        server
            .set_item_stack_max("default:wood", 10)
            .expect("límite");
        assert_eq!(server.item_stack_max("default:wood"), 10);
    }

    // ---------------------------------------------------------------------
    // move_items (ola 3, cable de inventario: TOSERVER_INVENTORY_MOVE)
    // ---------------------------------------------------------------------

    /// Stack completo (o count >= stack): delega en `move_slot` —mover al
    /// grid de crafteo como haría el jugador arrastrando.
    #[test]
    fn move_items_full_stack_delegates_to_move_slot() {
        let inner = test_inner();
        add_items(&inner, "alice", InventoryListId::Main, "default:wood", 6).expect("add");
        // count >= stack (6 >= 6): camino COMPLETO → delega en move_slot.
        // (Bug de la primera versión: count=1 caía en el camino PARCIAL —
        // 5 unidades quedaban en Main y la aserción de stack completo
        // fallaba; el parcial tiene sus propios tests abajo.)
        move_items(
            &inner,
            "alice",
            InventoryListId::Main,
            0,
            InventoryListId::Craft,
            4,
            6,
        )
        .expect("move");
        let inv = inventory_snapshot(&inner, "alice");
        assert_eq!(inv.count_in(InventoryListId::Main, "default:wood"), 0);
        assert_eq!(inv.count_in(InventoryListId::Craft, "default:wood"), 6);
        // count mayor que el stack: se mueve el stack entero. El slot 0 de
        // Main quedó vacío tras el primer move, así que la piedra se apila
        // ahí (primer slot libre) → from_slot = 0.
        add_items(&inner, "alice", InventoryListId::Main, "default:stone", 3).expect("add");
        move_items(
            &inner,
            "alice",
            InventoryListId::Main,
            0,
            InventoryListId::Craft,
            0,
            99,
        )
        .expect("move");
        assert_eq!(
            inv_count(&inner, "alice", InventoryListId::Main, "default:stone"),
            0
        );
        assert_eq!(
            inv_count(&inner, "alice", InventoryListId::Craft, "default:stone"),
            3
        );
    }

    /// helper de conteo (evita clonar el snapshot entero en cada aserción).
    fn inv_count(inner: &Inner, player: &str, list: InventoryListId, item: &str) -> u32 {
        inventory_snapshot(inner, player).count_in(list, item)
    }

    /// Stack parcial: quedan las unidades no movidas en el origen y las
    /// movidas llegan al destino.
    #[test]
    fn move_items_partial_split() {
        let inner = test_inner();
        add_items(&inner, "alice", InventoryListId::Main, "default:wood", 6).expect("add");
        move_items(
            &inner,
            "alice",
            InventoryListId::Main,
            0,
            InventoryListId::Craft,
            1,
            2,
        )
        .expect("parcial");
        assert_eq!(
            inv_count(&inner, "alice", InventoryListId::Main, "default:wood"),
            4
        );
        assert_eq!(
            inv_count(&inner, "alice", InventoryListId::Craft, "default:wood"),
            2
        );
        // Otro parcial desde el mismo origen (quedan 2).
        move_items(
            &inner,
            "alice",
            InventoryListId::Main,
            0,
            InventoryListId::Craft,
            2,
            2,
        )
        .expect("parcial 2");
        assert_eq!(
            inv_count(&inner, "alice", InventoryListId::Main, "default:wood"),
            2
        );
        assert_eq!(
            inv_count(&inner, "alice", InventoryListId::Craft, "default:wood"),
            4
        );
    }

    /// Parcial sobre destino del MISMO item: fusión atómica hasta el
    /// stack_max; si no cabe, error y nada se mueve.
    #[test]
    fn move_items_partial_merge_atomic() {
        let inner = test_inner();
        add_items(&inner, "alice", InventoryListId::Main, "default:wood", 10).expect("add");
        add_items_at(
            &inner,
            "alice",
            InventoryListId::Craft,
            "default:wood",
            5,
            0,
        )
        .expect("grid");
        // 10 en origen + 5 en destino, mover 3: fusión 8 ≤ 99.
        move_items(
            &inner,
            "alice",
            InventoryListId::Main,
            0,
            InventoryListId::Craft,
            0,
            3,
        )
        .expect("fusión");
        assert_eq!(
            inv_count(&inner, "alice", InventoryListId::Main, "default:wood"),
            7
        );
        assert_eq!(
            inv_count(&inner, "alice", InventoryListId::Craft, "default:wood"),
            8
        );

        // Límite 8 con destino en 8: cualquier parcial ya no cabe →
        // StackLimitExceeded y el origen NO se toca (atómico).
        lock_limits(&inner.stack_limits)
            .set_max("default:wood", 8)
            .expect("límite");
        let err = move_items(
            &inner,
            "alice",
            InventoryListId::Main,
            0,
            InventoryListId::Craft,
            0,
            1,
        )
        .expect_err("8 + 1 > 8");
        assert!(
            matches!(err, InventoryError::StackLimitExceeded { .. }),
            "{err}"
        );
        assert_eq!(
            inv_count(&inner, "alice", InventoryListId::Main, "default:wood"),
            7
        );
        assert_eq!(
            inv_count(&inner, "alice", InventoryListId::Craft, "default:wood"),
            8
        );
    }

    /// Parcial sobre destino con OTRO item: SlotOccupied atómico.
    #[test]
    fn move_items_partial_different_item_is_atomic_error() {
        let inner = test_inner();
        add_items(&inner, "alice", InventoryListId::Main, "default:wood", 4).expect("add");
        add_items_at(
            &inner,
            "alice",
            InventoryListId::Craft,
            "default:stone",
            1,
            3,
        )
        .expect("grid");
        let err = move_items(
            &inner,
            "alice",
            InventoryListId::Main,
            0,
            InventoryListId::Craft,
            3,
            1,
        )
        .expect_err("item distinto");
        assert!(matches!(err, InventoryError::SlotOccupied { .. }), "{err}");
        assert_eq!(
            inv_count(&inner, "alice", InventoryListId::Main, "default:wood"),
            4
        );
        assert_eq!(
            inv_count(&inner, "alice", InventoryListId::Craft, "default:stone"),
            1
        );
    }

    /// Validaciones wire-level: jugador vacío, count 0, slots fuera de
    /// rango (ambos extremos), origen vacío y jugador desconocido (que NO
    /// crea inventario).
    #[test]
    fn move_items_validations() {
        let inner = test_inner();
        add_items(&inner, "alice", InventoryListId::Main, "default:wood", 1).expect("add");

        assert!(matches!(
            move_items(
                &inner,
                "",
                InventoryListId::Main,
                0,
                InventoryListId::Craft,
                0,
                1
            ),
            Err(InventoryError::EmptyPlayerName)
        ));
        assert!(matches!(
            move_items(
                &inner,
                "alice",
                InventoryListId::Main,
                0,
                InventoryListId::Craft,
                0,
                0
            ),
            Err(InventoryError::ZeroCount)
        ));
        // Origen fuera de rango (main tiene 32).
        assert!(matches!(
            move_items(
                &inner,
                "alice",
                InventoryListId::Main,
                32,
                InventoryListId::Craft,
                0,
                1
            ),
            Err(InventoryError::IndexOutOfRange { width: 32, .. })
        ));
        // Destino fuera de rango (craft tiene 9).
        assert!(matches!(
            move_items(
                &inner,
                "alice",
                InventoryListId::Main,
                0,
                InventoryListId::Craft,
                9,
                1
            ),
            Err(InventoryError::IndexOutOfRange { width: 9, .. })
        ));
        // Origen vacío (slot 5 del main).
        assert!(matches!(
            move_items(
                &inner,
                "alice",
                InventoryListId::Main,
                5,
                InventoryListId::Craft,
                0,
                1
            ),
            Err(InventoryError::EmptySlot { .. })
        ));
        // Jugador desconocido: EmptySlot y NO se crea su inventario.
        assert!(matches!(
            move_items(
                &inner,
                "fantasma",
                InventoryListId::Main,
                0,
                InventoryListId::Craft,
                0,
                1
            ),
            Err(InventoryError::EmptySlot { .. })
        ));
        assert_eq!(player_names(&inner), vec!["alice".to_owned()]);
        // Mismo slot: no-op Ok (aunque el origen esté vacío).
        move_items(
            &inner,
            "alice",
            InventoryListId::Main,
            5,
            InventoryListId::Main,
            5,
            3,
        )
        .expect("no-op");
        assert_eq!(
            inv_count(&inner, "alice", InventoryListId::Main, "default:wood"),
            1
        );
    }
}
