//! Modelo de inventario por jugador (sistemas genéricos de gameplay).
//!
//! Capa 1 del ecosistema de mods (visión en `NOTES.md`): Luanti/Minecraft
//! separan **motor** (sistemas genéricos reutilizables) de **game**
//! (contenido: recipes, items). Este módulo es la lógica PURA del inventario
//! —sin E/S, sin red, sin estado global— testeable de forma determinista; el
//! estado compartido vive en [`crate::server::Inner`] (un inventario por
//! jugador, creados lazy) y el puente hacia mods en [`crate::mods`].
//!
//! # Modelo (subset documentado de upstream)
//!
//! * [`ItemStack`]: campos mínimos viables `{ item, count }`. El `ItemStack`
//!   upstream (`src/itemstack.h`, `src/inventory.cpp`) además lleva `wear`
//!   (desgaste de herramientas) y `metadata` (formulario de ítems); ambos se
//!   DIFIEREN (no hay herramientas ni formularios en este subset). Un stack
//!   vacío es `item` vacío o `count == 0` (igual que `ItemStack::clear()`
//!   upstream: `if (name.empty() || count == 0) clear()`).
//! * Listas por jugador con los nombres y tamaños de convención upstream
//!   (verificados en `src/inventorymanager.cpp`, `ICraftAction::apply`:
//!   `getList("main")`/`getList("craft")`/`getList("craftresult")`):
//!   * [`InventoryListId::Main`] — 32 slots (inventario principal).
//!   * [`InventoryListId::Craft`] — 9 slots (grid de crafteo 3×3, ver
//!     [`crate::crafting`]).
//!   * [`InventoryListId::CraftResult`] — 1 slot (resultado del crafteo; lo
//!     gestiona el crafteo, no las operaciones de ajout/quite).
//! * Stack máximo por defecto: [`DEFAULT_STACK_MAX`] = 99, verificado en
//!   `src/itemdef.cpp` upstream (`ItemDefinition::reset()`: `stack_max = 99;`;
//!   el campo es `u16 stack_max` en `src/itemdef.h`). Sobrescribible por item
//!   con [`ItemStackLimits`] (el registro de items del juego lo llamará; NO
//!   se depende de `lmap::ContentDefinitions` porque ese registro indexa por
//!   [`lcore::NodeId`] contenidos de MUNDO —nodos— y los items son entidades
//!   de gameplay con nombre propio, verificado al leer `src/itemdef.h`).
//!
//! # Semántica de las operaciones (verificada en `src/inventory.cpp`)
//!
//! * [`InventoryList::add_item`]: como `InventoryList::addItem` upstream —
//!   primera pasada absorbe en stacks EXISTENTES del mismo item (hasta el
//!   stack máximo), segunda pasada llena slots VACÍOS; devuelve el *leftover*
//!   (cuánto no cupo).
//! * [`InventoryList::remove_item`]: ATÓMICO — si hay menos de lo pedido,
//!   error [`InventoryError::InsufficientItems`] y el inventario NO cambia.
//!   Desviación deliberada de upstream: `InventoryList::removeItem` upstream
//!   es indulgente (devuelve lo que haya, sin fallo); este subset tipa el
//!   error porque el contrato de la fase lo pide ("quitar de más → error").
//!   El orden de vaciado es de ÚLTIMO a PRIMERO (upstream itera `rbegin`).
//! * [`PlayerInventory::move_slot`]: mover el stack COMPLETO entre slots.
//!   Destino vacío → mover; mismo item → fusionar hasta el stack máximo
//!   (atómico: si no cabe entero, error y nada se mueve); item distinto →
//!   error. El *swap* entre dos items distintos (camino `swap_if_needed` de
//!   `InventoryList::moveItem` upstream) se DIFIERE: se compone con
//!   [`InventoryList::take`] + [`InventoryList::set`].
//! * Conteo: [`InventoryList::count_item`] y [`PlayerInventory::count_total`]
//!   (suma entre las tres listas). Los conteos son `u32` porque la suma de
//!   32 slots × 65535 excede `u16`.
//!
//! # Ciclo de vida (documentado)
//!
//! Los inventarios viven en memoria durante la vida del servidor (los crea
//! [`crate::gameplay`] lazy por nombre de jugador al primer uso). La
//! persistencia a DISCO se DIFIERE (junto con la UI de cliente y los mensajes
//! de cable de inventario — propuesta en el reporte de la fase).

use std::collections::HashMap;
use std::fmt;

/// Stack máximo por defecto de un item no registrado: 99.
///
/// Verificado en `src/itemdef.cpp` upstream (master, consultado el
/// 2026-12-17): `ItemDefinition::reset()` fija `stack_max = 99;` (el campo es
/// `u16 stack_max`, `src/itemdef.h`). [`ItemStackLimits`] permite
/// sobrescribirlo por item.
pub const DEFAULT_STACK_MAX: u16 = 99;

/// Slots de la lista principal (`"main"`) del inventario de un jugador.
///
/// Convención upstream (tamaño 32 del inventario de jugador); ver la doc del
/// módulo.
pub const MAIN_SLOTS: usize = 32;

/// Slots del grid de crafteo (`"craft"`): 3×3 = 9.
///
/// El grid lo consume [`crate::crafting::CraftRegistry::match_grid`].
pub const CRAFT_GRID_SLOTS: usize = 9;

/// Slots de la lista de resultado de crafteo (`"craftresult"`): 1.
///
/// Lo gestiona el crafteo (ver [`crate::crafting::CraftStatus`]).
pub const CRAFT_RESULT_SLOTS: usize = 1;

/// Un apilado de ítems: nombre del item + cantidad.
///
/// Subset mínimo del `ItemStack` upstream (`{ item, count }` frente a
/// `name/count/wear/metadata` — el desgaste y los metadatos se difieren, ver
/// la doc del módulo). Un stack con `item` vacío o `count == 0` está vacío
/// (misma convención que `ItemStack::clear()` upstream).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ItemStack {
    /// Nombre del item (p. ej. `"default:wood"`); vacío = stack vacío.
    pub item: String,
    /// Cantidad en el stack (0 = stack vacío).
    pub count: u16,
}

impl ItemStack {
    /// Crea un stack con `item` y `count`.
    #[must_use]
    pub fn new(item: impl Into<String>, count: u16) -> Self {
        Self {
            item: item.into(),
            count,
        }
    }

    /// ¿El stack está vacío? (item vacío o count 0, como upstream).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.item.is_empty() || self.count == 0
    }
}

/// Identidad de una lista del inventario de jugador.
///
/// Los nombres (`"main"`/`"craft"`/`"craftresult"`) son los de convención
/// upstream (verificados en `src/inventorymanager.cpp`) y son los que viajan
/// por el puente de mods (los comandos `inventory_add`/`inventory_remove`
/// llevan la lista por NOMBRE; el host la resuelve, mismo patrón que el
/// `content` de `SetNode`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum InventoryListId {
    /// Inventario principal (32 slots).
    Main,
    /// Grid de crafteo 3×3 (9 slots).
    Craft,
    /// Resultado de crafteo (1 slot; lo gestiona el crafteo).
    CraftResult,
}

impl InventoryListId {
    /// Todas las listas en orden canónico (main → craft → craftresult).
    pub const ALL: [Self; 3] = [Self::Main, Self::Craft, Self::CraftResult];

    /// Nombre en el cable (puente de mods, logs), como upstream.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Main => "main",
            Self::Craft => "craft",
            Self::CraftResult => "craftresult",
        }
    }

    /// Parsea desde su nombre; `None` si desconocido.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "main" => Some(Self::Main),
            "craft" => Some(Self::Craft),
            "craftresult" => Some(Self::CraftResult),
            _ => None,
        }
    }

    /// Número de slots de la lista.
    #[must_use]
    pub const fn width(self) -> usize {
        match self {
            Self::Main => MAIN_SLOTS,
            Self::Craft => CRAFT_GRID_SLOTS,
            Self::CraftResult => CRAFT_RESULT_SLOTS,
        }
    }
}

impl fmt::Display for InventoryListId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for InventoryListId {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        Self::parse(s).ok_or_else(|| format!("unknown inventory list '{s}'"))
    }
}

/// Una lista de slots de tamaño fijo (como `InventoryList` upstream).
///
/// `None` = slot vacío. [`InventoryList::set`] normaliza: colocar un stack
/// vacío equivale a vaciar el slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InventoryList {
    width: usize,
    slots: Vec<Option<ItemStack>>,
}

impl InventoryList {
    /// Crea una lista vacía de `width` slots.
    #[must_use]
    pub fn new(width: usize) -> Self {
        Self {
            width,
            slots: vec![None; width],
        }
    }

    /// Número de slots de la lista.
    #[must_use]
    pub fn width(&self) -> usize {
        self.width
    }

    /// Acceso inmutable a los slots internos (orden fila-mayor para el grid
    /// de crafteo; lo consume [`crate::crafting::CraftRegistry::match_grid`]).
    pub fn slots(&self) -> &[Option<ItemStack>] {
        &self.slots
    }

    /// Stack en el slot `index`, si existe y no está vacío.
    ///
    /// `None` si el índice está fuera de rango O el slot está vacío.
    #[must_use]
    pub fn get(&self, index: usize) -> Option<&ItemStack> {
        self.slots
            .get(index)
            .and_then(|slot| slot.as_ref())
            .filter(|stack| !stack.is_empty())
    }

    /// Coloca `stack` en el slot `index` (normaliza: `Some` vacío = `None`).
    ///
    /// # Errors
    ///
    /// [`InventoryError::IndexOutOfRange`] si `index >= width`.
    pub fn set(&mut self, index: usize, stack: Option<ItemStack>) -> Result<(), InventoryError> {
        let slot = self
            .slots
            .get_mut(index)
            .ok_or(InventoryError::IndexOutOfRange {
                index,
                width: self.width,
            })?;
        *slot = stack.filter(|stack| !stack.is_empty());
        Ok(())
    }

    /// Extrae el stack del slot `index` dejándolo vacío.
    ///
    /// # Errors
    ///
    /// [`InventoryError::IndexOutOfRange`] si `index >= width`.
    pub fn take(&mut self, index: usize) -> Result<Option<ItemStack>, InventoryError> {
        let slot = self
            .slots
            .get_mut(index)
            .ok_or(InventoryError::IndexOutOfRange {
                index,
                width: self.width,
            })?;
        Ok(slot.take())
    }

    /// Índice del primer slot vacío, si lo hay.
    #[must_use]
    pub fn first_empty(&self) -> Option<usize> {
        self.slots
            .iter()
            .position(|slot| slot.as_ref().is_none_or(ItemStack::is_empty))
    }

    /// Número de slots ocupados (como `InventoryList::getUsedSlots` upstream).
    #[must_use]
    pub fn used_slots(&self) -> usize {
        self.slots
            .iter()
            .filter(|slot| slot.as_ref().is_some_and(|stack| !stack.is_empty()))
            .count()
    }

    /// ¿La lista está completamente vacía?
    #[must_use]
    pub fn is_clear(&self) -> bool {
        self.used_slots() == 0
    }

    /// Añade `count` unidades de `item` (hasta [`DEFAULT_STACK_MAX`] por
    /// stack o el `stack_max` dado), con la semántica de
    /// `InventoryList::addItem` upstream: primera pasada absorbe en
    /// stacks existentes del mismo item (hasta su stack máximo), segunda
    /// pasada llena slots vacíos. Devuelve el *leftover* (cuánto no cupo;
    /// 0 = entró todo).
    ///
    /// # Errors
    ///
    /// * [`InventoryError::EmptyItemName`] si `item` está vacío.
    /// * [`InventoryError::ZeroCount`] si `count == 0`.
    /// * [`InventoryError::InvalidStackMax`] si `stack_max == 0`.
    pub fn add_item(
        &mut self,
        item: &str,
        count: u16,
        stack_max: u16,
    ) -> Result<u16, InventoryError> {
        if item.is_empty() {
            return Err(InventoryError::EmptyItemName);
        }
        if count == 0 {
            return Err(InventoryError::ZeroCount);
        }
        if stack_max == 0 {
            return Err(InventoryError::InvalidStackMax {
                item: item.to_owned(),
            });
        }

        let mut remaining = count;

        // Primera pasada: absorber en stacks existentes del mismo item.
        for slot in self.slots.iter_mut() {
            if remaining == 0 {
                break;
            }
            let Some(stack) = slot.as_mut() else {
                continue;
            };
            if stack.item != item || stack.is_empty() {
                continue;
            }
            let space = stack_max.saturating_sub(stack.count);
            let to_add = space.min(remaining);
            stack.count += to_add;
            remaining -= to_add;
        }

        // Segunda pasada: llenar slots vacíos.
        while remaining > 0 {
            let Some(empty) = self.first_empty() else {
                break;
            };
            let to_place = remaining.min(stack_max);
            self.slots[empty] = Some(ItemStack::new(item, to_place));
            remaining -= to_place;
        }

        Ok(remaining)
    }

    /// Quita `count` unidades de `item` de la lista, de ÚLTIMO a PRIMERO
    /// (orden de `InventoryList::removeItem` upstream, que itera `rbegin`).
    ///
    /// ATÓMICO: si la lista tiene menos de `count` unidades, devuelve
    /// [`InventoryError::InsufficientItems`] y NO cambia nada (desviación
    /// deliberada de la indulgencia upstream; ver la doc del módulo).
    ///
    /// # Errors
    ///
    /// * [`InventoryError::EmptyItemName`] si `item` está vacío.
    /// * [`InventoryError::ZeroCount`] si `count == 0`.
    /// * [`InventoryError::InsufficientItems`] si hay menos de `count`
    ///   unidades del item.
    pub fn remove_item(&mut self, item: &str, count: u16) -> Result<(), InventoryError> {
        if item.is_empty() {
            return Err(InventoryError::EmptyItemName);
        }
        if count == 0 {
            return Err(InventoryError::ZeroCount);
        }
        let available = self.count_item(item);
        if u32::from(count) > available {
            return Err(InventoryError::InsufficientItems {
                item: item.to_owned(),
                requested: count,
                available,
            });
        }

        // Vaciamos de último a primero; `remaining <= count <= u16::MAX` y
        // `taken <= remaining`, así que la aritmética en u16 no desborda.
        let mut remaining = count;
        for slot in self.slots.iter_mut().rev() {
            if remaining == 0 {
                break;
            }
            let Some(stack) = slot.as_mut() else {
                continue;
            };
            if stack.item != item {
                continue;
            }
            let taken = stack.count.min(remaining);
            stack.count -= taken;
            remaining -= taken;
            if stack.count == 0 {
                *slot = None;
            }
        }
        Ok(())
    }

    /// Total de unidades de `item` en la lista (puede exceder `u16`: 32
    /// slots × 65535).
    #[must_use]
    pub fn count_item(&self, item: &str) -> u32 {
        self.slots
            .iter()
            .filter_map(|slot| slot.as_ref())
            .filter(|stack| stack.item == item && !stack.is_empty())
            .map(|stack| u32::from(stack.count))
            .sum()
    }

    /// Resta 1 unidad a cada slot no vacío (los que llegan a 0 quedan
    /// vacíos) y devuelve cuántas unidades se restaron. Equivalente a
    /// `craftDecrementInput` upstream (`src/craftdef.cpp`) aplicado a una
    /// lista: lo usa el consumo del grid al solicitar crafteo
    /// ([`crate::Server::craft`]).
    pub fn decrement_non_empty(&mut self) -> u32 {
        let mut decremented = 0;
        for slot in self.slots.iter_mut() {
            if let Some(stack) = slot.as_mut().filter(|stack| !stack.is_empty()) {
                stack.count -= 1;
                decremented += 1;
                if stack.count == 0 {
                    *slot = None;
                }
            }
        }
        decremented
    }
}

/// El inventario de un jugador: principal + grid de crafteo + resultado.
///
/// Creado lazy por [`crate::gameplay`] al primer uso de cada jugador; vive en
/// memoria durante la vida del servidor (persistencia a disco diferida, ver
/// la doc del módulo).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayerInventory {
    /// Lista principal (`"main"`, 32 slots).
    pub main: InventoryList,
    /// Grid de crafteo (`"craft"`, 9 slots, 3×3).
    pub craft_grid: InventoryList,
    /// Resultado de crafteo (`"craftresult"`, 1 slot).
    pub craft_result: InventoryList,
}

impl Default for PlayerInventory {
    /// Inventario estándar: 32 + 9 + 1 slots vacíos.
    fn default() -> Self {
        Self::new()
    }
}

impl PlayerInventory {
    /// Inventario vacío con los tamaños estándar
    /// ([`MAIN_SLOTS`]/[`CRAFT_GRID_SLOTS`]/[`CRAFT_RESULT_SLOTS`]).
    #[must_use]
    pub fn new() -> Self {
        Self {
            main: InventoryList::new(MAIN_SLOTS),
            craft_grid: InventoryList::new(CRAFT_GRID_SLOTS),
            craft_result: InventoryList::new(CRAFT_RESULT_SLOTS),
        }
    }

    /// Acceso inmutable a una lista por identidad.
    #[must_use]
    pub fn list(&self, id: InventoryListId) -> &InventoryList {
        match id {
            InventoryListId::Main => &self.main,
            InventoryListId::Craft => &self.craft_grid,
            InventoryListId::CraftResult => &self.craft_result,
        }
    }

    /// Acceso mutable a una lista por identidad.
    pub fn list_mut(&mut self, id: InventoryListId) -> &mut InventoryList {
        match id {
            InventoryListId::Main => &mut self.main,
            InventoryListId::Craft => &mut self.craft_grid,
            InventoryListId::CraftResult => &mut self.craft_result,
        }
    }

    /// Añade `count` unidades de `item` a la lista `id` (ver
    /// [`InventoryList::add_item`]); devuelve el *leftover*.
    ///
    /// # Errors
    ///
    /// Los mismos de [`InventoryList::add_item`].
    pub fn add_to(
        &mut self,
        id: InventoryListId,
        item: &str,
        count: u16,
        stack_max: u16,
    ) -> Result<u16, InventoryError> {
        self.list_mut(id).add_item(item, count, stack_max)
    }

    /// Quita `count` unidades de `item` de la lista `id` (atómico; ver
    /// [`InventoryList::remove_item`]).
    ///
    /// # Errors
    ///
    /// Los mismos de [`InventoryList::remove_item`].
    pub fn remove_from(
        &mut self,
        id: InventoryListId,
        item: &str,
        count: u16,
    ) -> Result<(), InventoryError> {
        self.list_mut(id).remove_item(item, count)
    }

    /// Unidades de `item` en la lista `id`.
    #[must_use]
    pub fn count_in(&self, id: InventoryListId, item: &str) -> u32 {
        self.list(id).count_item(item)
    }

    /// Unidades de `item` en TODO el inventario (las tres listas sumadas).
    #[must_use]
    pub fn count_total(&self, item: &str) -> u32 {
        InventoryListId::ALL
            .into_iter()
            .map(|id| self.count_in(id, item))
            .sum()
    }

    /// ¿El inventario completo está vacío?
    #[must_use]
    pub fn is_clear(&self) -> bool {
        self.main.is_clear() && self.craft_grid.is_clear() && self.craft_result.is_clear()
    }

    /// Mueve el stack COMPLETO del slot `from_index` de la lista `from` al
    /// slot `to_index` de la lista `to`.
    ///
    /// Semántica (ver la doc del módulo): mismo slot → no-op `Ok` (como
    /// upstream, aunque el origen esté vacío); origen vacío →
    /// [`InventoryError::EmptySlot`]; destino vacío → mover; mismo item →
    /// fusionar hasta `stack_max` (atómico: si no cabe entero,
    /// [`InventoryError::StackLimitExceeded`] y nada se mueve); item
    /// distinto → [`InventoryError::SlotOccupied`]. El swap entre items
    /// distintos se compone con [`InventoryList::take`] +
    /// [`InventoryList::set`] (diferido como operación propia).
    ///
    /// # Errors
    ///
    /// * [`InventoryError::IndexOutOfRange`] si algún índice queda fuera del
    ///   ancho de su lista.
    /// * [`InventoryError::EmptySlot`] si el origen está vacío.
    /// * [`InventoryError::SlotOccupied`] si el destino tiene otro item.
    /// * [`InventoryError::StackLimitExceeded`] si la fusión excede
    ///   `stack_max`.
    pub fn move_slot(
        &mut self,
        from: InventoryListId,
        from_index: usize,
        to: InventoryListId,
        to_index: usize,
        stack_max: u16,
    ) -> Result<(), InventoryError> {
        if stack_max == 0 {
            return Err(InventoryError::InvalidStackMax {
                item: String::new(),
            });
        }
        // Rango del origen ANTES de tocar nada (atómico).
        if from_index >= from.width() {
            return Err(InventoryError::IndexOutOfRange {
                index: from_index,
                width: from.width(),
            });
        }
        // Mismo slot: no-op (como upstream, `InventoryList::moveItem`:
        // "Same slot → return"), aunque el origen esté vacío.
        if from == to && from_index == to_index {
            return Ok(());
        }
        let source =
            self.list(from)
                .get(from_index)
                .cloned()
                .ok_or_else(|| InventoryError::EmptySlot {
                    list: from.as_str().to_owned(),
                    index: from_index,
                })?;
        // Validación de rango del destino ANTES de tocar nada (atómico).
        if to_index >= to.width() {
            return Err(InventoryError::IndexOutOfRange {
                index: to_index,
                width: to.width(),
            });
        }

        match self.list(to).get(to_index).cloned() {
            None => {
                // Destino vacío: mover el stack entero.
                self.list_mut(from).set(from_index, None)?;
                self.list_mut(to).set(to_index, Some(source))
            }
            Some(target) if target.item == source.item => {
                // Fusión atómica: comprobar antes de mutar (si no cabe
                // entera, nada se mueve).
                if u32::from(target.count) + u32::from(source.count) > u32::from(stack_max) {
                    return Err(InventoryError::StackLimitExceeded {
                        item: source.item,
                        to_list: to.as_str().to_owned(),
                        to_index,
                        stack_max,
                    });
                }
                // La suma cabe en `stack_max <= u16::MAX`: no desborda.
                let merged_count = target.count + source.count;
                self.list_mut(from).set(from_index, None)?;
                self.list_mut(to)
                    .set(to_index, Some(ItemStack::new(target.item, merged_count)))
            }
            Some(target) => Err(InventoryError::SlotOccupied {
                to_list: to.as_str().to_owned(),
                to_index,
                held: target.item,
            }),
        }
    }

    /// Listado de todos los stacks NO vacíos del inventario, en orden
    /// determinista (main → craft → craftresult, índices ascendentes):
    /// pares `(item, count)`. Lo usa la consulta `get_inventory` del puente
    /// de mods.
    #[must_use]
    pub fn listing(&self) -> Vec<(String, u16)> {
        let mut listing = Vec::new();
        for id in InventoryListId::ALL {
            for slot in self.list(id).slots() {
                if let Some(stack) = slot.as_ref().filter(|stack| !stack.is_empty()) {
                    listing.push((stack.item.clone(), stack.count));
                }
            }
        }
        listing
    }
}

/// Registro de límites de stack por item (default [`DEFAULT_STACK_MAX`]).
///
/// El contenido del juego (items) aporta sus límites; el servidor los
/// consume al añadir/fusionar. Sin dependencias de `lmap::ContentDefinitions`
/// (ese registro indexa contenidos de MUNDO por [`lcore::NodeId`]; los items
/// son entidades de gameplay con nombre propio — ver la doc del módulo).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemStackLimits {
    default_max: u16,
    per_item: HashMap<String, u16>,
}

impl Default for ItemStackLimits {
    /// Límites con el default [`DEFAULT_STACK_MAX`] (99, verificado en
    /// `src/itemdef.cpp` upstream).
    fn default() -> Self {
        Self::new()
    }
}

impl ItemStackLimits {
    /// Registro con el stack máximo por defecto [`DEFAULT_STACK_MAX`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            default_max: DEFAULT_STACK_MAX,
            per_item: HashMap::new(),
        }
    }

    /// Registro con un stack máximo por defecto propio (p. ej. 1 para un
    /// subset de herramientas no apilables).
    #[must_use]
    pub fn with_default_max(default_max: u16) -> Self {
        Self {
            default_max,
            per_item: HashMap::new(),
        }
    }

    /// Stack máximo por defecto del registro.
    #[must_use]
    pub fn default_max(&self) -> u16 {
        self.default_max
    }

    /// Límite de stack para `item` (el override registrado, o el default).
    #[must_use]
    pub fn max_for(&self, item: &str) -> u16 {
        self.per_item.get(item).copied().unwrap_or(self.default_max)
    }

    /// Registra (o sobrescribe) el límite de stack de `item`.
    ///
    /// # Errors
    ///
    /// * [`InventoryError::EmptyItemName`] si `item` está vacío.
    /// * [`InventoryError::InvalidStackMax`] si `max == 0`.
    pub fn set_max(&mut self, item: &str, max: u16) -> Result<(), InventoryError> {
        if item.is_empty() {
            return Err(InventoryError::EmptyItemName);
        }
        if max == 0 {
            return Err(InventoryError::InvalidStackMax {
                item: item.to_owned(),
            });
        }
        self.per_item.insert(item.to_owned(), max);
        Ok(())
    }
}

/// Errores del modelo de inventario (todos tipados; nunca pánico).
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum InventoryError {
    /// El nombre del item está vacío.
    #[error("item name must not be empty")]
    EmptyItemName,

    /// Nombre de jugador vacío (guarda de la capa de servicio: un
    /// inventario anónimo no es una entidad válida; la política de nombres
    /// —longitud/caracteres— la decide quien autenticaba, p. ej. `lauth`).
    #[error("player name must not be empty")]
    EmptyPlayerName,

    /// La cantidad pedida es 0 (operaciones sin efecto se rechazan de forma
    /// explícita en vez de ser un no-op silencioso).
    #[error("item count must be greater than zero")]
    ZeroCount,

    /// Límite de stack inválido (0): un stack no puede alojar nada.
    #[error("stack limit for '{item}' must be at least 1")]
    InvalidStackMax {
        /// Item cuyo límite es inválido (vacío en [`PlayerInventory::move_slot`]
        /// con `stack_max` 0, donde el item aún se desconoce).
        item: String,
    },

    /// Índice de slot fuera del ancho de la lista (la lista pura no lleva
    /// nombre —lo aporta la capa de servicio que eligió la lista).
    #[error("slot index {index} is out of range (list width {width})")]
    IndexOutOfRange {
        /// Índice solicitado.
        index: usize,
        /// Ancho real de la lista.
        width: usize,
    },

    /// Origen de un movimiento vacío.
    #[error("slot {index} of list '{list}' is empty")]
    EmptySlot {
        /// Lista de origen.
        list: String,
        /// Índice de origen.
        index: usize,
    },

    /// No hay suficientes unidades del item para la petición (la operación
    /// es atómica: nada se quitó).
    #[error("not enough '{item}': requested {requested}, available {available}")]
    InsufficientItems {
        /// Item pedido.
        item: String,
        /// Unidades pedidas.
        requested: u16,
        /// Unidades disponibles (suma de la lista, puede exceder u16).
        available: u32,
    },

    /// Destino de un movimiento ocupado por un item distinto.
    #[error("slot {to_index} of list '{to_list}' already holds a different item ('{held}')")]
    SlotOccupied {
        /// Lista de destino.
        to_list: String,
        /// Índice de destino.
        to_index: usize,
        /// Item que ocupa el destino.
        held: String,
    },

    /// La fusión de un movimiento excedería el stack máximo del item.
    #[error("moving '{item}' into slot {to_index} of '{to_list}' would exceed its stack limit ({stack_max})")]
    StackLimitExceeded {
        /// Item movido.
        item: String,
        /// Lista de destino.
        to_list: String,
        /// Índice de destino.
        to_index: usize,
        /// Límite de stack aplicado.
        stack_max: u16,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---------------------------------------------------------------------
    // ItemStack
    // ---------------------------------------------------------------------

    #[test]
    fn item_stack_emptiness() {
        assert!(ItemStack::new("", 0).is_empty());
        assert!(ItemStack::new("", 5).is_empty(), "nombre vacío = vacío");
        assert!(ItemStack::new("dirt", 0).is_empty(), "count 0 = vacío");
        assert!(!ItemStack::new("dirt", 1).is_empty());
        assert_eq!(ItemStack::default(), ItemStack::new("", 0));
    }

    // ---------------------------------------------------------------------
    // InventoryListId
    // ---------------------------------------------------------------------

    #[test]
    fn list_id_round_trip_and_widths() {
        for id in InventoryListId::ALL {
            let text = id.as_str();
            assert_eq!(InventoryListId::parse(text), Some(id));
            assert_eq!(text.parse::<InventoryListId>().expect("parse"), id);
            assert_eq!(id.to_string(), text);
        }
        assert_eq!(InventoryListId::Main.width(), MAIN_SLOTS);
        assert_eq!(InventoryListId::Craft.width(), CRAFT_GRID_SLOTS);
        assert_eq!(InventoryListId::CraftResult.width(), CRAFT_RESULT_SLOTS);
        assert_eq!(InventoryListId::parse("hand"), None);
        assert_eq!(InventoryListId::parse(""), None);
    }

    // ---------------------------------------------------------------------
    // Añadir / apilar (semántica upstream de InventoryList::addItem)
    // ---------------------------------------------------------------------

    #[test]
    fn add_fills_empty_slots_and_stacks_up_to_max() {
        let mut list = InventoryList::new(4);
        // Lista vacía: llena el primer slot vacío.
        assert_eq!(list.add_item("dirt", 3, 99).expect("add"), 0);
        assert_eq!(list.get(0).expect("slot 0").count, 3);
        // Segundo item distinto: slot vacío siguiente (no se apila).
        assert_eq!(list.add_item("stone", 2, 99).expect("add"), 0);
        assert_eq!(list.get(1).expect("slot 1").item, "stone");
        // Mismo item que el slot 0: se apila (3 + 4 = 7 ≤ 99).
        assert_eq!(list.add_item("dirt", 4, 99).expect("add"), 0);
        assert_eq!(list.get(0).expect("slot 0").count, 7);
        assert_eq!(list.count_item("dirt"), 7);
        assert!(list.first_empty() == Some(2));
    }

    #[test]
    fn add_returns_leftover_when_list_is_full() {
        let mut list = InventoryList::new(2);
        // 150 unidades con stack_max 99: 99 + 51, leftover 0 (caben en 2 slots).
        assert_eq!(list.add_item("dirt", 150, 99).expect("add"), 0);
        assert_eq!(list.get(0).expect("slot 0").count, 99);
        assert_eq!(list.get(1).expect("slot 1").count, 51);
        // El slot 1 todavía tiene hueco (51 < 99): entra entero fusionándose.
        assert_eq!(list.add_item("dirt", 48, 99).expect("add"), 0);
        assert_eq!(list.get(1).expect("slot 1").count, 99);
        // Lista completa al máximo: nada entra, leftover = todo.
        assert_eq!(list.add_item("dirt", 10, 99).expect("add"), 10);
        assert_eq!(list.count_item("dirt"), 198);
    }

    #[test]
    fn add_merges_into_existing_stacks_first_then_empty_slots() {
        let mut list = InventoryList::new(3);
        // Slot 0 con 90 de dirt (max 99): añadir 50 → absorbe 9 en slot 0,
        // el resto (41) va a un slot vacío (semántica upstream: primera
        // pasada stacks existentes, segunda slots vacíos).
        list.set(0, Some(ItemStack::new("dirt", 90))).expect("set");
        assert_eq!(list.add_item("dirt", 50, 99).expect("add"), 0);
        assert_eq!(list.get(0).expect("slot 0").count, 99);
        assert_eq!(list.get(1).expect("slot 1").count, 41);
        assert_eq!(list.count_item("dirt"), 140);
    }

    #[test]
    fn add_rejects_invalid_inputs() {
        let mut list = InventoryList::new(2);
        assert!(matches!(
            list.add_item("", 1, 99),
            Err(InventoryError::EmptyItemName)
        ));
        assert!(matches!(
            list.add_item("dirt", 0, 99),
            Err(InventoryError::ZeroCount)
        ));
        assert!(matches!(
            list.add_item("dirt", 1, 0),
            Err(InventoryError::InvalidStackMax { .. })
        ));
        assert!(list.is_clear());
    }

    // ---------------------------------------------------------------------
    // Quitar (atómico; quitar de más → error)
    // ---------------------------------------------------------------------

    #[test]
    fn remove_exact_and_partial() {
        let mut list = InventoryList::new(3);
        list.add_item("dirt", 10, 99).expect("add");
        list.add_item("stone", 5, 99).expect("add");
        // Parcial: quita 4 de dirt.
        list.remove_item("dirt", 4).expect("remove");
        assert_eq!(list.count_item("dirt"), 6);
        // Exacto: quita los 5 de stone (slot entero → None).
        list.remove_item("stone", 5).expect("remove");
        assert_eq!(list.count_item("stone"), 0);
        assert!(list.get(1).is_none());
    }

    #[test]
    fn remove_takes_from_last_slots_first() {
        let mut list = InventoryList::new(3);
        list.add_item("dirt", 3, 99).expect("add"); // slot 0 (count 3)
        list.add_item("dirt", 4, 99).expect("add"); // se apila en slot 0 → count 7
                                                    // Forzar un segundo slot con el mismo item.
        list.set(2, Some(ItemStack::new("dirt", 2))).expect("set");
        // Quita 5: primero el slot 2 (último: 2 unidades → se vacía), luego
        // el slot 0 (3 unidades → quedan 4). Si el orden fuera al revés, el
        // slot 0 quedaría en 2 y el slot 2 intacto.
        list.remove_item("dirt", 5).expect("remove");
        assert_eq!(list.count_item("dirt"), 4);
        assert!(list.get(2).is_none(), "el slot 2 se vació primero");
        assert_eq!(list.get(0).expect("slot 0").count, 4);
    }

    #[test]
    fn remove_more_than_available_is_an_atomic_error() {
        let mut list = InventoryList::new(2);
        list.add_item("dirt", 3, 99).expect("add");
        let err = list.remove_item("dirt", 4).expect_err("de más");
        assert!(
            matches!(
                err,
                InventoryError::InsufficientItems {
                    requested: 4,
                    available: 3,
                    ..
                }
            ),
            "{err}"
        );
        // Atómico: nada cambió.
        assert_eq!(list.count_item("dirt"), 3);
        // Lista vacía → insuficiente con available 0.
        let mut empty = InventoryList::new(2);
        assert!(matches!(
            empty.remove_item("dirt", 1),
            Err(InventoryError::InsufficientItems { available: 0, .. })
        ));
        // Item inexistente → insuficiente.
        assert!(matches!(
            list.remove_item("stone", 1),
            Err(InventoryError::InsufficientItems { .. })
        ));
    }

    #[test]
    fn remove_rejects_invalid_inputs() {
        let mut list = InventoryList::new(1);
        list.add_item("dirt", 1, 99).expect("add");
        assert!(matches!(
            list.remove_item("", 1),
            Err(InventoryError::EmptyItemName)
        ));
        assert!(matches!(
            list.remove_item("dirt", 0),
            Err(InventoryError::ZeroCount)
        ));
    }

    // ---------------------------------------------------------------------
    // Mover entre listas
    // ---------------------------------------------------------------------

    #[test]
    fn move_to_empty_slot() {
        let mut inv = PlayerInventory::new();
        inv.add_to(InventoryListId::Main, "dirt", 5, 99)
            .expect("add");
        inv.move_slot(InventoryListId::Main, 0, InventoryListId::Craft, 4, 99)
            .expect("move");
        assert_eq!(inv.count_in(InventoryListId::Main, "dirt"), 0);
        assert_eq!(inv.count_in(InventoryListId::Craft, "dirt"), 5);
        assert!(inv.main.get(0).is_none());
        assert_eq!(
            inv.craft_grid.get(4).expect("slot 4"),
            &ItemStack::new("dirt", 5)
        );
    }

    #[test]
    fn move_merges_same_item_up_to_stack_max() {
        let mut inv = PlayerInventory::new();
        inv.add_to(InventoryListId::Main, "dirt", 30, 99)
            .expect("add");
        inv.add_to(InventoryListId::Craft, "dirt", 40, 99)
            .expect("add");
        inv.move_slot(InventoryListId::Main, 0, InventoryListId::Craft, 0, 99)
            .expect("merge");
        assert_eq!(inv.count_in(InventoryListId::Craft, "dirt"), 70);
        assert_eq!(inv.count_in(InventoryListId::Main, "dirt"), 0);
    }

    #[test]
    fn move_merge_beyond_stack_max_is_an_atomic_error() {
        let mut inv = PlayerInventory::new();
        inv.add_to(InventoryListId::Main, "dirt", 60, 99)
            .expect("add");
        inv.add_to(InventoryListId::Craft, "dirt", 90, 99)
            .expect("add");
        let err = inv
            .move_slot(InventoryListId::Main, 0, InventoryListId::Craft, 0, 99)
            .expect_err("60 + 90 > 99");
        assert!(
            matches!(err, InventoryError::StackLimitExceeded { .. }),
            "{err}"
        );
        // Atómico: nada se movió.
        assert_eq!(inv.count_in(InventoryListId::Main, "dirt"), 60);
        assert_eq!(inv.count_in(InventoryListId::Craft, "dirt"), 90);
    }

    #[test]
    fn move_different_item_is_rejected() {
        let mut inv = PlayerInventory::new();
        inv.add_to(InventoryListId::Main, "dirt", 1, 99)
            .expect("add");
        inv.add_to(InventoryListId::Craft, "stone", 1, 99)
            .expect("add");
        let err = inv
            .move_slot(InventoryListId::Main, 0, InventoryListId::Craft, 0, 99)
            .expect_err("item distinto");
        assert!(matches!(err, InventoryError::SlotOccupied { .. }), "{err}");
        assert_eq!(inv.count_in(InventoryListId::Main, "dirt"), 1);
        assert_eq!(inv.count_in(InventoryListId::Craft, "stone"), 1);
    }

    #[test]
    fn move_edge_cases() {
        let mut inv = PlayerInventory::new();
        // Origen vacío.
        assert!(matches!(
            inv.move_slot(InventoryListId::Main, 0, InventoryListId::Craft, 0, 99),
            Err(InventoryError::EmptySlot { .. })
        ));
        // Índice fuera de rango en el origen.
        assert!(matches!(
            inv.move_slot(InventoryListId::Main, 99, InventoryListId::Craft, 0, 99),
            Err(InventoryError::IndexOutOfRange {
                width: MAIN_SLOTS,
                ..
            })
        ));
        inv.add_to(InventoryListId::Main, "dirt", 1, 99)
            .expect("add");
        assert!(matches!(
            inv.move_slot(InventoryListId::Main, 0, InventoryListId::Craft, 9, 99),
            Err(InventoryError::IndexOutOfRange { width: 9, .. })
        ));
        // Mismo slot: no-op.
        assert!(inv
            .move_slot(InventoryListId::Main, 0, InventoryListId::Main, 0, 99)
            .is_ok());
        assert_eq!(inv.count_in(InventoryListId::Main, "dirt"), 1);
        // stack_max 0: error tipado.
        assert!(matches!(
            inv.move_slot(InventoryListId::Main, 0, InventoryListId::Craft, 0, 0),
            Err(InventoryError::InvalidStackMax { .. })
        ));
    }

    // ---------------------------------------------------------------------
    // Conteo, vacíos, listing
    // ---------------------------------------------------------------------

    #[test]
    fn count_in_and_count_total() {
        let mut inv = PlayerInventory::new();
        inv.add_to(InventoryListId::Main, "dirt", 10, 99)
            .expect("add");
        inv.add_to(InventoryListId::Craft, "dirt", 5, 99)
            .expect("add");
        inv.add_to(InventoryListId::CraftResult, "dirt", 2, 99)
            .expect("add");
        inv.add_to(InventoryListId::Main, "stone", 3, 99)
            .expect("add");
        assert_eq!(inv.count_in(InventoryListId::Main, "dirt"), 10);
        assert_eq!(inv.count_in(InventoryListId::Craft, "dirt"), 5);
        assert_eq!(inv.count_total("dirt"), 17);
        assert_eq!(inv.count_total("stone"), 3);
        assert_eq!(inv.count_total("hierro"), 0);
    }

    #[test]
    fn new_inventory_is_clear_and_listing_is_empty() {
        let inv = PlayerInventory::new();
        assert!(inv.is_clear());
        assert!(inv.listing().is_empty());
        assert_eq!(inv.main.width(), MAIN_SLOTS);
        assert_eq!(inv.craft_grid.width(), CRAFT_GRID_SLOTS);
        assert_eq!(inv.craft_result.width(), CRAFT_RESULT_SLOTS);
    }

    #[test]
    fn listing_returns_non_empty_stacks_in_deterministic_order() {
        let mut inv = PlayerInventory::new();
        inv.add_to(InventoryListId::Main, "dirt", 5, 99)
            .expect("add");
        inv.add_to(InventoryListId::Main, "stone", 2, 99)
            .expect("add");
        inv.add_to(InventoryListId::Craft, "dirt", 1, 99)
            .expect("add");
        inv.add_to(InventoryListId::CraftResult, "wood", 4, 99)
            .expect("add");
        assert_eq!(
            inv.listing(),
            vec![
                ("dirt".to_owned(), 5),
                ("stone".to_owned(), 2),
                ("dirt".to_owned(), 1),
                ("wood".to_owned(), 4),
            ]
        );
    }

    #[test]
    fn two_players_have_independent_inventories() {
        let mut alice = PlayerInventory::new();
        let mut bob = PlayerInventory::new();
        alice
            .add_to(InventoryListId::Main, "dirt", 10, 99)
            .expect("add");
        assert_eq!(alice.count_total("dirt"), 10);
        assert_eq!(bob.count_total("dirt"), 0);
        bob.add_to(InventoryListId::Main, "stone", 1, 99)
            .expect("add");
        assert_eq!(bob.count_total("stone"), 1);
        assert_eq!(alice.count_total("stone"), 0);
    }

    // ---------------------------------------------------------------------
    // Slots / take / set
    // ---------------------------------------------------------------------

    #[test]
    fn set_normalizes_empty_stacks_and_validates_range() {
        let mut list = InventoryList::new(2);
        list.set(0, Some(ItemStack::new("", 0))).expect("set");
        assert!(list.get(0).is_none(), "stack vacío normalizado a None");
        list.set(1, Some(ItemStack::new("dirt", 1))).expect("set");
        assert!(matches!(
            list.set(2, None),
            Err(InventoryError::IndexOutOfRange { .. })
        ));
        assert!(matches!(
            list.take(5),
            Err(InventoryError::IndexOutOfRange { .. })
        ));
    }

    #[test]
    fn take_empties_the_slot() {
        let mut list = InventoryList::new(2);
        list.add_item("dirt", 3, 99).expect("add");
        let taken = list.take(0).expect("take").expect("había stack");
        assert_eq!(taken.count, 3);
        assert!(list.get(0).is_none());
        assert!(list.take(0).expect("take").is_none());
    }

    // ---------------------------------------------------------------------
    // ItemStackLimits
    // ---------------------------------------------------------------------

    #[test]
    fn limits_default_99_and_per_item_override() {
        let mut limits = ItemStackLimits::new();
        assert_eq!(limits.default_max(), DEFAULT_STACK_MAX);
        assert_eq!(limits.default_max(), 99, "default verificado upstream");
        assert_eq!(limits.max_for("cualquier_cosa"), 99);
        limits.set_max("dirt", 1).expect("set");
        assert_eq!(limits.max_for("dirt"), 1);
        assert_eq!(
            limits.max_for("stone"),
            99,
            "los demás conservan el default"
        );
        // Default propio.
        let limits = ItemStackLimits::with_default_max(10);
        assert_eq!(limits.max_for("dirt"), 10);
    }

    #[test]
    fn decrement_non_empty_consumes_one_per_slot() {
        let mut list = InventoryList::new(3);
        list.add_item("dirt", 3, 99).expect("add"); // slot 0 (count 3)
        list.set(2, Some(ItemStack::new("stone", 1))).expect("set");
        assert_eq!(list.decrement_non_empty(), 2);
        assert_eq!(list.get(0).expect("slot 0").count, 2);
        assert!(list.get(2).is_none(), "el slot que llegó a 0 se vacía");
        // Lista sin nada: no-op.
        let mut empty = InventoryList::new(2);
        assert_eq!(empty.decrement_non_empty(), 0);
        assert!(empty.is_clear());
    }

    #[test]
    fn limits_reject_invalid_registration() {
        let mut limits = ItemStackLimits::new();
        assert!(matches!(
            limits.set_max("", 5),
            Err(InventoryError::EmptyItemName)
        ));
        assert!(matches!(
            limits.set_max("dirt", 0),
            Err(InventoryError::InvalidStackMax { .. })
        ));
        assert_eq!(limits.max_for("dirt"), 99, "registro fallido no mutó");
    }
}
