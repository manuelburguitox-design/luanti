//! Sistema de crafteo con recetas con forma (shaped) y sin forma (shapeless).
//!
//! Capa 1 del ecosistema de mods (visión en `NOTES.md`): el motor aporta el
//! mecanismo genérico ([`CraftRegistry`]); el contenido (las recetas del
//! juego) lo registrarán después los mods/capas de contenido vía las APIs de
//! servicio ([`crate::Server::register_shaped_recipe`] y compañía).
//!
//! # Semántica upstream verificada (`src/craftdef.cpp` / `src/craftdef.h`,
//! luanti-org/luanti master, consultados el 2026-12-17)
//!
//! * **Recetas con forma** ([`ShapedRecipe`]): `CraftDefinitionShaped::check`
//!   compara los *bounding boxes* de celdas no vacías del grid y de la receta
//!   y exige igualdad celda a celda (`src/craftdef.cpp`, función `check` y
//!   auxiliar `craftGetBounds`). Consecuencias que este subset espeja:
//!   * **Traslación libre**: la receta puede colocarse en CUALQUIER posición
//!     del grid 3×3 (el bounding box absorbe el desplazamiento); una receta
//!     1×1 encaja en las 9 posiciones, una 2×2 en las 4.
//!   * **SIN rotación ni espejado**: la comparación es posicional dentro del
//!     bounding box (no hay rama que invierta índices ni gire la matriz); la
//!     doc de `CraftDefinitionShaped` en `src/craftdef.h` lo dice: "Requires
//!     the input items to be arranged exactly like in the recipe".
//!   * Celdas vacías de la receta (en el interior del bounding box) exigen
//!     celdas vacías del grid (comparación de nombres, `"" == ""` en
//!     `inputItemMatchesRecipe`).
//! * **Recetas sin forma** ([`ShapelessRecipe`]): `CraftDefinitionShapeless::check`
//!   filtra los items no vacíos del grid, exige el MISMO número de items que
//!   ingredientes y compara las dos listas ordenadas (igualdad de multiconjo:
//!   el orden da igual — `src/craftdef.h`: "Input items can arranged in any
//!   way").
//! * **Resolución** ([`CraftRegistry::match_grid`]): upstream prueba las
//!   recetas por prioridad y, a igualdad, la ÚLTIMA registrada gana
//!   (`src/craftdef.h`, `RecipePriority`: `PRIORITY_SHAPED` >
//!   `PRIORITY_SHAPELESS`; `src/craftdef.cpp`, `getCraftResult`: "Walk
//!   crafting definitions from back to front, so that later definitions can
//!   override earlier ones"). Subset: sin grupos (`group:*`) ni
//!   `toolrepair`/`cooking`/`fuel` (diferidos); shaped gana a shapeless y, a
//!   igualdad de forma, gana el registro más reciente.
//! * **Consumo**: alcraftar, upstream resta 1 a cada stack de entrada no
//!   vacío (`craftDecrementInput`, `src/craftdef.cpp`) y coloca el resultado
//!   en el slot de resultado (`ICraftAction::apply`,
//!   `src/inventorymanager.cpp`: `list_craftresult->addItem(0, crafted)`).
//!   El consumo lo aplica la capa de servicio ([`crate::gameplay`] /
//!   [`crate::Server::craft`]); [`CraftRegistry::match_grid`] es pura
//!   resolución (no muta).
//!
//! # Representation de las recetas shaped (decisión propia, documentada)
//!
//! Upstream guarda la forma como filas de itemstrings (`std::vector<std::string>`
//! + `width`). Este subset usa un patrón de caracteres + mapa de claves
//! (compacto y legible en tests/registro):
//!
//! ```text
//! pattern = ["WCW", " | ", " | "]   con key { 'W' => "default:wood", 'C' => "default:coal" }
//! ```
//!
//! donde `'.'` es la celda vacía reservada (cualquier otro carácter debe
//! estar en la `key`). Las filas pueden medir 0..=3 caracteres y haber 1..=3
//! filas (las filas cortas se rellenan con celdas vacías a la derecha, como
//! el relleno `""` de upstream en `check`).
//!
//! # Diferido (documentado)
//!
//! * Groups (`group:wood` etc.) como ingredientes/resultado: upstream los
//!   resuelve con el `IItemDefManager` (aqua `inputItemMatchesRecipe`); este
//!   subset compara NOMBRES EXACTOS.
//! * `wear`/metadatos en items (no hay herramientas todavía).
//! * Recetas de hornos (`cooking`/`fuel`) y reparación de herramientas
//!   (`toolrepair`): otros métodos de crafteo upstream (`CraftMethod`).

use std::collections::BTreeMap;
use std::fmt;

use crate::inventory::ItemStack;

/// Ancho del grid de crafteo (3×3): las recetas shaped tienen ≤ 3 filas y
/// ≤ 3 caracteres por fila.
pub const CRAFT_GRID_WIDTH: usize = 3;

/// Carácter reservado para celdas vacías en el patrón de una receta shaped.
const EMPTY_CELL: char = '.';

/// Una receta con forma (shaped): patrón de caracteres + claves + resultado.
///
/// Véase la doc del módulo para la representation del patrón y la semántica
/// upstream (traslación libre, SIN rotación/espejado). La validez se
/// comprueba al REGISTRAR ([`CraftRegistry::register_shaped`]): construir un
/// [`ShapedRecipe`] inválido no paniquea, pero registrarlo devuelve
/// [`CraftError`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShapedRecipe {
    name: String,
    pattern: Vec<Vec<char>>,
    key: BTreeMap<char, String>,
    result: ItemStack,
}

impl ShapedRecipe {
    /// Construye la receta.
    ///
    /// * `pattern`: filas del patrón (1..=3 filas de 0..=3 caracteres);
    ///   [`EMPTY_CELL`] (`'.'`) = celda vacía.
    /// * `key`: mapa carácter → nombre de item (los valores deben ser no
    ///   vacíos; `'.'` no puede mapearse).
    /// * `result`: el item producido (nombre no vacío, count ≥ 1; puede
    ///   exceder el stack máximo — upstream permite salidas sobredimensionadas).
    #[must_use]
    pub fn new(
        name: impl Into<String>,
        pattern: &[&str],
        key: impl IntoIterator<Item = (char, impl Into<String>)>,
        result: ItemStack,
    ) -> Self {
        Self {
            name: name.into(),
            pattern: pattern.iter().map(|row| row.chars().collect()).collect(),
            key: key
                .into_iter()
                .map(|(ch, item)| (ch, item.into()))
                .collect(),
            result,
        }
    }

    /// Nombre único de la receta.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Filas del patrón (cada fila, sus caracteres).
    #[must_use]
    pub fn pattern(&self) -> &[Vec<char>] {
        &self.pattern
    }

    /// Mapa carácter → item.
    #[must_use]
    pub fn key(&self) -> &BTreeMap<char, String> {
        &self.key
    }

    /// Item de resultado.
    #[must_use]
    pub fn result(&self) -> &ItemStack {
        &self.result
    }
}

/// Una receta sin forma (shapeless): multiconjo de ingredientes + resultado.
///
/// El orden de los ingredientes da igual (ver la doc del módulo). La validez
/// se comprueba al registrar ([`CraftRegistry::register_shapeless`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShapelessRecipe {
    name: String,
    ingredients: Vec<String>,
    result: ItemStack,
}

impl ShapelessRecipe {
    /// Construye la receta con `ingredients` (lista no vacía de nombres no
    /// vacíos; el orden es irrelevante) y `result` (nombre no vacío,
    /// count ≥ 1).
    #[must_use]
    pub fn new(
        name: impl Into<String>,
        ingredients: impl IntoIterator<Item = impl Into<String>>,
        result: ItemStack,
    ) -> Self {
        Self {
            name: name.into(),
            ingredients: ingredients.into_iter().map(Into::into).collect(),
            result,
        }
    }

    /// Nombre único de la receta.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Ingredientes (multiconjo; el orden es irrelevante).
    #[must_use]
    pub fn ingredients(&self) -> &[String] {
        &self.ingredients
    }

    /// Item de resultado.
    #[must_use]
    pub fn result(&self) -> &ItemStack {
        &self.result
    }
}

/// Identificador de una receta registrada (índice de registro, estable
/// mientras el registro no se recrie).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RecipeId(pub usize);

/// Forma de una receta (para diagnóstico/logs).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RecipeKind {
    /// Receta con forma (shaped).
    Shaped,
    /// Receta sin forma (shapeless).
    Shapeless,
}

/// Resultado de resolver un grid contra [`CraftRegistry`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CraftMatch {
    /// Id de la receta ganadora.
    pub id: RecipeId,
    /// Forma de la receta ganadora.
    pub kind: RecipeKind,
    /// Item de resultado (clon; la capa de servicio lo coloca y consume el
    /// grid — ver [`CraftStatus`]).
    pub result: ItemStack,
}

/// Estado de una solicitud de crafteo (lo devuelve la capa de servicio
/// [`crate::Server::craft`]; el puente de mods lo loguea).
///
/// Las denegaciones ([`CraftStatus::NoRecipe`] /
/// [`CraftStatus::ResultBlocked`]) NO son errores de programación: son
/// resultados legítimos (grid sin receta; slot de resultado ocupado por un
/// item distinto o sin espacio — misma comprobación que
/// `list_craftresult->itemFits(0, crafted)` de upstream,
/// `src/inventorymanager.cpp`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CraftStatus {
    /// Crafteo aplicado: el grid se consumió (−1 a cada celda no vacía) y
    /// este resultado se colocó en el slot de resultado.
    Crafted(ItemStack),
    /// El grid no coincide con ninguna receta registrada (o está vacío).
    NoRecipe,
    /// El slot de resultado está ocupado por un item distinto o la suma
    /// excede el stack máximo del item resultado.
    ResultBlocked,
}

/// Registro de recetas de crafteo (shaped + shapeless).
///
/// Resolución ([`match_grid`](Self::match_grid)) con las prioridades
/// upstream: shaped antes que shapeless y, a igualdad, la receta registrada
/// más tarde gana (ver la doc del módulo). El registro no muta al resolver
/// (el consumo del grid lo aplica la capa de servicio).
#[derive(Clone, Debug, Default)]
pub struct CraftRegistry {
    recipes: Vec<RegisteredRecipe>,
    names: std::collections::HashMap<String, RecipeId>,
}

/// Receta registrada (interna: la forma pública es [`RecipeKind`]).
#[derive(Clone, Debug)]
enum RegisteredRecipe {
    Shaped(ShapedRecipe),
    Shapeless(ShapelessRecipe),
}

impl RegisteredRecipe {
    /// Prioridad de resolución (shaped > shapeless; ver `RecipePriority`
    /// upstream en `src/craftdef.h`).
    fn priority(&self) -> u8 {
        match self {
            Self::Shaped(_) => 1,
            Self::Shapeless(_) => 0,
        }
    }

    /// Nombre de la receta.
    fn name(&self) -> &str {
        match self {
            Self::Shaped(recipe) => &recipe.name,
            Self::Shapeless(recipe) => &recipe.name,
        }
    }

    /// ¿Este registro resuelve el grid?
    fn matches(&self, cells: &[GridCell<'_>]) -> bool {
        match self {
            Self::Shaped(recipe) => matches_shaped(recipe, cells),
            Self::Shapeless(recipe) => matches_shapeless(recipe, cells),
        }
    }

    /// Resultado de la receta.
    fn result(&self) -> &ItemStack {
        match self {
            Self::Shaped(recipe) => &recipe.result,
            Self::Shapeless(recipe) => &recipe.result,
        }
    }
}

impl CraftRegistry {
    /// Registro vacío.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Número de recetas registradas.
    #[must_use]
    pub fn len(&self) -> usize {
        self.recipes.len()
    }

    /// ¿Sin recetas registradas?
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.recipes.is_empty()
    }

    /// Registra una receta con forma.
    ///
    /// # Errors
    ///
    /// [`CraftError`] si la receta es inválida (nombre vacío, nombre
    /// duplicado, patrón fuera de 3×3, carácter sin clave, clave con ítem
    /// vacío o `'.'`, resultado vacío o con count 0). Un registro inválido
    /// NO paniquea ni deja el registro a medias.
    pub fn register_shaped(&mut self, recipe: ShapedRecipe) -> Result<RecipeId, CraftError> {
        validate_common(&recipe.name, &recipe.result)?;
        if recipe.pattern.is_empty() || recipe.pattern.len() > CRAFT_GRID_WIDTH {
            return Err(CraftError::PatternRowCount {
                name: recipe.name.clone(),
                rows: recipe.pattern.len(),
                max: CRAFT_GRID_WIDTH,
            });
        }
        let mut used_any = false;
        for (row_index, row) in recipe.pattern.iter().enumerate() {
            if row.len() > CRAFT_GRID_WIDTH {
                return Err(CraftError::PatternRowTooLong {
                    name: recipe.name.clone(),
                    row: row_index,
                    width: row.len(),
                    max: CRAFT_GRID_WIDTH,
                });
            }
            for ch in row {
                if *ch == EMPTY_CELL {
                    continue;
                }
                used_any = true;
                if !recipe.key.contains_key(ch) {
                    return Err(CraftError::UnknownKeyChar {
                        name: recipe.name.clone(),
                        ch: *ch,
                    });
                }
            }
        }
        if !used_any {
            return Err(CraftError::PatternEmpty {
                name: recipe.name.clone(),
            });
        }
        for (ch, item) in &recipe.key {
            if *ch == EMPTY_CELL {
                return Err(CraftError::ReservedKeyChar {
                    name: recipe.name.clone(),
                    ch: *ch,
                });
            }
            if item.is_empty() {
                return Err(CraftError::EmptyKeyItem {
                    name: recipe.name.clone(),
                    ch: *ch,
                });
            }
        }
        self.insert(RegisteredRecipe::Shaped(recipe))
    }

    /// Registra una receta sin forma.
    ///
    /// # Errors
    ///
    /// [`CraftError`] si la receta es inválida (nombre vacío o duplicado,
    /// lista de ingredientes vacía o con algún ítem vacío, resultado vacío o
    /// con count 0).
    pub fn register_shapeless(&mut self, recipe: ShapelessRecipe) -> Result<RecipeId, CraftError> {
        validate_common(&recipe.name, &recipe.result)?;
        if recipe.ingredients.is_empty() {
            return Err(CraftError::EmptyIngredients {
                name: recipe.name.clone(),
            });
        }
        for (index, ingredient) in recipe.ingredients.iter().enumerate() {
            if ingredient.is_empty() {
                return Err(CraftError::EmptyIngredient {
                    name: recipe.name.clone(),
                    index,
                });
            }
        }
        self.insert(RegisteredRecipe::Shapeless(recipe))
    }

    /// Inserta una receta ya validada (nombre único garantizado por
    /// `validate_common` + chequeo aquí).
    fn insert(&mut self, recipe: RegisteredRecipe) -> Result<RecipeId, CraftError> {
        if self.names.contains_key(recipe.name()) {
            return Err(CraftError::DuplicateName(recipe.name().to_owned()));
        }
        let id = RecipeId(self.recipes.len());
        self.names.insert(recipe.name().to_owned(), id);
        self.recipes.push(recipe);
        Ok(id)
    }

    /// Resuelve el grid contra las recetas registradas.
    ///
    /// `grid` son las celdas en orden fila-mayor (debe tener exactamente
    /// [`crate::inventory::CRAFT_GRID_SLOTS`] celdas; cualquier otra
    /// longitud devuelve `None` — defensivo, el grid del inventario siempre
    /// mide 9). `None` o un stack vacío cuentan como celda vacía (un stack
    /// vacío normalizado nunca llega desde el inventario, pero la función es
    /// robusta).
    ///
    /// Resolución con prioridades upstream: shaped > shapeless y, a
    /// igualdad, el registro más reciente gana (ver la doc del módulo).
    #[must_use]
    pub fn match_grid(&self, grid: &[Option<ItemStack>]) -> Option<CraftMatch> {
        if grid.len() != crate::inventory::CRAFT_GRID_SLOTS {
            return None;
        }
        let cells = normalize_cells(grid);
        // Iteración en orden de registro (ascendente): la condición `>=`
        // da las prioridades upstream (más alta gana; a igualdad, el
        // índice mayor = registro más reciente, equivalente a caminar de
        // atrás hacia adelante con prioridad estricta de upstream).
        let mut best: Option<(u8, usize, &RegisteredRecipe)> = None;
        for (index, recipe) in self.recipes.iter().enumerate() {
            if !recipe.matches(&cells) {
                continue;
            }
            let wins = best.is_none_or(|(best_priority, ..)| recipe.priority() >= best_priority);
            if wins {
                best = Some((recipe.priority(), index, recipe));
            }
        }
        let (_priority, index, recipe) = best?;
        Some(CraftMatch {
            // El índice de registro ES el id (las recetas nunca se retiran).
            id: RecipeId(index),
            kind: match recipe {
                RegisteredRecipe::Shaped(_) => RecipeKind::Shaped,
                RegisteredRecipe::Shapeless(_) => RecipeKind::Shapeless,
            },
            result: recipe.result().clone(),
        })
    }
}

/// Valida nombre y resultado (común a las dos formas de receta).
fn validate_common(name: &str, result: &ItemStack) -> Result<(), CraftError> {
    if name.is_empty() {
        return Err(CraftError::EmptyName);
    }
    if result.item.is_empty() {
        return Err(CraftError::EmptyResult {
            name: name.to_owned(),
        });
    }
    if result.count == 0 {
        return Err(CraftError::ZeroResultCount {
            name: name.to_owned(),
        });
    }
    Ok(())
}

/// Celda del grid normalizada: `None` = vacía; si no, el nombre del item.
type GridCell<'a> = Option<&'a str>;

/// Normaliza el grid a celdas de nombres (None/stack vacío → celda vacía).
fn normalize_cells(grid: &[Option<ItemStack>]) -> Vec<GridCell<'_>> {
    grid.iter()
        .map(|slot| {
            slot.as_ref()
                .filter(|stack| !stack.is_empty())
                .map(|stack| stack.item.as_str())
        })
        .collect()
}

/// ¿El grid coincide con la receta shaped?
///
/// Algoritmo de `CraftDefinitionShaped::check` upstream
/// (`src/craftdef.cpp`): bounding boxes iguales + igualdad celda a celda.
/// SIN rotación ni espejado (la comparación es posicional dentro del
/// bounding box).
fn matches_shaped(recipe: &ShapedRecipe, cells: &[GridCell<'_>]) -> bool {
    // Bounding box de la receta (filas/columnas con celda no vacía).
    let Some((rec_min_row, rec_max_row, rec_min_col, rec_max_col)) = recipe_bounding_box(recipe)
    else {
        return false; // Patrón vacío: inválido al registrar; defensivo.
    };
    let rec_width = rec_max_col - rec_min_col + 1;
    let rec_height = rec_max_row - rec_min_row + 1;

    // Bounding box del grid (ancho fijo 3, orden fila-mayor).
    let Some((grid_min_row, grid_max_row, grid_min_col, grid_max_col)) =
        grid_bounding_box(cells, CRAFT_GRID_WIDTH)
    else {
        return false; // Grid vacío: sin receta (upstream: craftGetBounds false).
    };
    let grid_width = grid_max_col - grid_min_col + 1;
    let grid_height = grid_max_row - grid_min_row + 1;

    // Mismo tamaño de bounding box (la traslación ya está absorbida).
    if grid_width != rec_width || grid_height != rec_height {
        return false;
    }

    // Igualdad celda a celda dentro de los bounding boxes.
    for y in 0..grid_height {
        for x in 0..grid_width {
            let grid_index = (grid_min_row + y) * CRAFT_GRID_WIDTH + (grid_min_col + x);
            // El bounding box garantiza índice en 0..9; `.get` es la red de
            // seguridad (fuera de rango contaría como celda vacía).
            let grid_item = cells.get(grid_index).copied().flatten();
            let rec_row = recipe.pattern.get(rec_min_row + y);
            let rec_item = rec_row
                .and_then(|row| row.get(rec_min_col + x))
                .and_then(|ch| {
                    if *ch == EMPTY_CELL {
                        None
                    } else {
                        recipe.key.get(ch).map(String::as_str)
                    }
                });
            // Comparación de nombres exactos (upstream compara itemstrings;
            // "" == "" es match, ítem vs vacío es mismatch).
            if grid_item != rec_item {
                return false;
            }
        }
    }
    true
}

/// Bounding box de la receta shaped: (fila_min, fila_max, col_min, col_max)
/// de las celdas no vacías, o `None` si el patrón está vacío.
fn recipe_bounding_box(recipe: &ShapedRecipe) -> Option<(usize, usize, usize, usize)> {
    let mut min_row = usize::MAX;
    let mut max_row = 0;
    let mut min_col = usize::MAX;
    let mut max_col = 0;
    let mut found = false;
    for (row, chars) in recipe.pattern.iter().enumerate() {
        for (col, ch) in chars.iter().enumerate() {
            if *ch == EMPTY_CELL {
                continue;
            }
            found = true;
            min_row = min_row.min(row);
            max_row = max_row.max(row);
            min_col = min_col.min(col);
            max_col = max_col.max(col);
        }
    }
    found.then_some((min_row, max_row, min_col, max_col))
}

/// Bounding box del grid (ancho `width`, orden fila-mayor):
/// (fila_min, fila_max, col_min, col_max) de las celdas no vacías, o `None`
/// si el grid está vacío (equivalente a `craftGetBounds` upstream).
fn grid_bounding_box(cells: &[GridCell<'_>], width: usize) -> Option<(usize, usize, usize, usize)> {
    let mut min_row = usize::MAX;
    let mut max_row = 0;
    let mut min_col = usize::MAX;
    let mut max_col = 0;
    let mut found = false;
    for (index, cell) in cells.iter().enumerate() {
        if cell.is_none() {
            continue;
        }
        found = true;
        let row = index / width;
        let col = index % width;
        min_row = min_row.min(row);
        max_row = max_row.max(row);
        min_col = min_col.min(col);
        max_col = max_col.max(col);
    }
    found.then_some((min_row, max_row, min_col, max_col))
}

/// ¿El grid coincide con la receta shapeless?
///
/// Algoritmo de `CraftDefinitionShapeless::check` upstream
/// (`src/craftdef.cpp`): mismo número de items no vacíos + igualdad de
/// multiconjos (listas ordenadas). El orden del grid da igual.
fn matches_shapeless(recipe: &ShapelessRecipe, cells: &[GridCell<'_>]) -> bool {
    let mut grid_items: Vec<&str> = cells.iter().filter_map(|cell| *cell).collect();
    if grid_items.len() != recipe.ingredients.len() {
        return false;
    }
    // Igualdad de multiconjos: las dos listas ordenadas (como upstream).
    grid_items.sort_unstable();
    let mut ingredients: Vec<&str> = recipe.ingredients.iter().map(String::as_str).collect();
    ingredients.sort_unstable();
    grid_items == ingredients
}

/// Errores del registro de crafteo (todos tipados; registrar una receta
/// inválida nunca paniquea).
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CraftError {
    /// Nombre de receta vacío.
    #[error("recipe name must not be empty")]
    EmptyName,

    /// Ya existe una receta con ese nombre (las shaped y shapeless comparten
    /// el espacio de nombres).
    #[error("a recipe named '{0}' is already registered")]
    DuplicateName(String),

    /// El patrón shaped tiene un número de filas fuera de 1..=3.
    #[error("recipe '{name}': pattern must have 1..={max} rows (got {rows})")]
    PatternRowCount {
        /// Nombre de la receta.
        name: String,
        /// Filas recibidas.
        rows: usize,
        /// Máximo permitido.
        max: usize,
    },

    /// Una fila del patrón shaped excede el ancho del grid.
    #[error("recipe '{name}': pattern row {row} has {width} characters (max {max})")]
    PatternRowTooLong {
        /// Nombre de la receta.
        name: String,
        /// Índice de la fila (0-based).
        row: usize,
        /// Caracteres de la fila.
        width: usize,
        /// Máximo permitido.
        max: usize,
    },

    /// El patrón shaped no tiene ninguna celda con ingrediente.
    #[error("recipe '{name}': pattern has no ingredients")]
    PatternEmpty {
        /// Nombre de la receta.
        name: String,
    },

    /// Un carácter del patrón shaped no está definido en la `key`.
    #[error("recipe '{name}': pattern char '{ch}' is not defined in the key")]
    UnknownKeyChar {
        /// Nombre de la receta.
        name: String,
        /// Carácter sin definición.
        ch: char,
    },

    /// La `key` intenta mapear el carácter reservado de celda vacía.
    #[error("recipe '{name}': char '{ch}' is reserved for empty cells and cannot be mapped")]
    ReservedKeyChar {
        /// Nombre de la receta.
        name: String,
        /// Carácter reservado.
        ch: char,
    },

    /// Una entrada de la `key` tiene nombre de ítem vacío.
    #[error("recipe '{name}': key char '{ch}' maps to an empty item name")]
    EmptyKeyItem {
        /// Nombre de la receta.
        name: String,
        /// Carácter de la clave.
        ch: char,
    },

    /// La lista de ingredientes shapeless está vacía.
    #[error("recipe '{name}': shapeless recipe must have at least one ingredient")]
    EmptyIngredients {
        /// Nombre de la receta.
        name: String,
    },

    /// Un ingrediente shapeless tiene nombre vacío.
    #[error("recipe '{name}': ingredient at index {index} must not be empty")]
    EmptyIngredient {
        /// Nombre de la receta.
        name: String,
        /// Índice del ingrediente (0-based).
        index: usize,
    },

    /// El resultado tiene nombre de ítem vacío.
    #[error("recipe '{name}': result must have a non-empty item name")]
    EmptyResult {
        /// Nombre de la receta.
        name: String,
    },

    /// El resultado tiene count 0.
    #[error("recipe '{name}': result count must be at least 1")]
    ZeroResultCount {
        /// Nombre de la receta.
        name: String,
    },
}

impl fmt::Display for RecipeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "recipe#{}", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inventory::CRAFT_GRID_SLOTS;

    /// Receta de referencia: 1 wood vertical → 4 planks (como el crafteo
    /// clásico de Luanti).
    fn plank_recipe() -> ShapedRecipe {
        ShapedRecipe::new(
            "planks",
            &["W", "W"],
            [('W', "default:wood")],
            ItemStack::new("default:planks", 4),
        )
    }

    /// Grid fila-mayor de 9 celdas con los pares (índice, item) dados.
    fn grid(items: &[(usize, &str)]) -> Vec<Option<ItemStack>> {
        let mut grid = vec![None; CRAFT_GRID_SLOTS];
        for (index, item) in items {
            grid[*index] = Some(ItemStack::new(*item, 1));
        }
        grid
    }

    fn registry_with(recipe: ShapedRecipe) -> CraftRegistry {
        let mut registry = CraftRegistry::new();
        registry.register_shaped(recipe).expect("registro válido");
        registry
    }

    // ---------------------------------------------------------------------
    // Recetas shaped: posición, rotación, espejado
    // ---------------------------------------------------------------------

    #[test]
    fn shaped_matches_at_every_position_in_the_grid() {
        // Receta 1×1: encaja en las 9 posiciones del grid 3×3 (la traslación
        // la absorbe el bounding box, verificado en craftdef.cpp).
        let registry = registry_with(ShapedRecipe::new(
            "single",
            &["W"],
            [('W', "default:wood")],
            ItemStack::new("default:planks", 1),
        ));
        for index in 0..CRAFT_GRID_SLOTS {
            let match_ = registry.match_grid(&grid(&[(index, "default:wood")]));
            let found = match_.as_ref().expect("debe casar en cualquier posición");
            assert_eq!(found.kind, RecipeKind::Shaped);
            assert_eq!(found.result, ItemStack::new("default:planks", 1));
        }
        // Receta 2×2: encaja en las 4 posiciones posibles (esquina
        // superior-izquierda en los índices de grid 0, 1, 3 y 4).
        let registry = registry_with(ShapedRecipe::new(
            "square",
            &["WW", "WW"],
            [('W', "default:wood")],
            ItemStack::new("default:workbench", 1),
        ));
        for start in [0, 1, 3, 4] {
            let items = [
                (start, "default:wood"),
                (start + 1, "default:wood"),
                (start + 3, "default:wood"),
                (start + 4, "default:wood"),
            ];
            assert!(
                registry.match_grid(&grid(&items)).is_some(),
                "2×2 con esquina en {start}"
            );
        }
        // misplaced: diagonal → bounding box 2×2 con huecos → no casa.
        assert!(registry
            .match_grid(&grid(&[(0, "default:wood"), (4, "default:wood")]))
            .is_none());
    }

    #[test]
    fn shaped_exact_pattern_and_result_count() {
        let registry = registry_with(plank_recipe());
        // Vertical en la columna 1 (posición central del grid 3×3).
        let found = registry
            .match_grid(&grid(&[(1, "default:wood"), (4, "default:wood")]))
            .expect("receta vertical");
        assert_eq!(found.result, ItemStack::new("default:planks", 4));
        // Horizontal NO casa (sin rotación: verificado en craftdef.cpp,
        // la comparación es posicional dentro del bounding box).
        assert!(registry
            .match_grid(&grid(&[(0, "default:wood"), (1, "default:wood")]))
            .is_none());
    }

    #[test]
    fn shaped_does_not_rotate_or_mirror() {
        // Forma en L (asimétrica): ocupadas TL, TR, BL (índices 0, 1, 3);
        // hueco en BR (4). Ni rotación ni espejado deben casar (verificado
        // en craftdef.cpp: la comparación es posicional, sin rama que gire
        // o invierta índices).
        let registry = registry_with(ShapedRecipe::new(
            "l_shape",
            &["AA", "A."],
            [('A', "default:wood")],
            ItemStack::new("default:l", 1),
        ));
        // Original: casa.
        assert!(registry
            .match_grid(&grid(&[
                (0, "default:wood"),
                (1, "default:wood"),
                (3, "default:wood"),
            ]))
            .is_some());
        // Volteada verticalmente (TL, BL, BR = 0, 3, 4): mismo bounding box
        // 2×2, distinta disposición → NO casa.
        assert!(registry
            .match_grid(&grid(&[
                (0, "default:wood"),
                (3, "default:wood"),
                (4, "default:wood"),
            ]))
            .is_none());
        // Espejada horizontalmente / rotada (TL, TR, BR = 0, 1, 4): NO casa.
        assert!(registry
            .match_grid(&grid(&[
                (0, "default:wood"),
                (1, "default:wood"),
                (4, "default:wood"),
            ]))
            .is_none());
    }

    #[test]
    fn shaped_interior_empty_cells_must_be_empty_in_the_grid() {
        // Patrón "W.W" (hueco en el centro del bounding box 1×3).
        let registry = registry_with(ShapedRecipe::new(
            "gap",
            &["W.W"],
            [('W', "default:wood")],
            ItemStack::new("default:gap", 1),
        ));
        // Con el centro vacío: casa.
        assert!(registry
            .match_grid(&grid(&[(0, "default:wood"), (2, "default:wood")]))
            .is_some());
        // Con algo en el centro: no casa (la celda vacía de la receta exige
        // celda vacía del grid).
        assert!(registry
            .match_grid(&grid(&[
                (0, "default:wood"),
                (1, "default:stone"),
                (2, "default:wood"),
            ]))
            .is_none());
    }

    #[test]
    fn shaped_multi_item_recipes() {
        // Como un pico: tres materials arriba + dos palos abajo.
        let registry = registry_with(ShapedRecipe::new(
            "pick",
            &["MMM", ".S.", ".S."],
            [('M', "default:stone"), ('S', "default:stick")],
            ItemStack::new("default:pick_stone", 1),
        ));
        assert!(registry
            .match_grid(&grid(&[
                (0, "default:stone"),
                (1, "default:stone"),
                (2, "default:stone"),
                (4, "default:stick"),
                (7, "default:stick"),
            ]))
            .is_some());
        // Falta un material: no casa.
        assert!(registry
            .match_grid(&grid(&[
                (0, "default:stone"),
                (1, "default:stone"),
                (4, "default:stick"),
                (7, "default:stick"),
            ]))
            .is_none());
    }

    // ---------------------------------------------------------------------
    // Recetas shapeless
    // ---------------------------------------------------------------------

    #[test]
    fn shapeless_matches_in_any_order() {
        let mut registry = CraftRegistry::new();
        registry
            .register_shapeless(ShapelessRecipe::new(
                "torch",
                ["default:coal", "default:stick"],
                ItemStack::new("default:torch", 4),
            ))
            .expect("registro");
        // orden 1
        assert!(registry
            .match_grid(&grid(&[(0, "default:coal"), (8, "default:stick"),]))
            .is_some());
        // orden invertido (da igual, multiconjo)
        assert!(registry
            .match_grid(&grid(&[(2, "default:stick"), (6, "default:coal"),]))
            .is_some());
        // item distinto de más: no casa (mismo número exigido).
        assert!(registry
            .match_grid(&grid(&[
                (0, "default:coal"),
                (1, "default:stick"),
                (2, "default:stone"),
            ]))
            .is_none());
        // falta un ingrediente: no casa.
        assert!(registry.match_grid(&grid(&[(0, "default:coal")])).is_none());
        assert_eq!(
            registry
                .match_grid(&grid(&[(0, "default:coal"), (8, "default:stick"),]))
                .expect("casa")
                .result,
            ItemStack::new("default:torch", 4)
        );
    }

    #[test]
    fn shapeless_single_ingredient_loses_to_shaped() {
        // A igualdad de grid (1 item), la receta shaped gana
        // (PRIORITY_SHAPED > PRIORITY_SHAPELESS, src/craftdef.h).
        let mut registry = CraftRegistry::new();
        registry
            .register_shapeless(ShapelessRecipe::new(
                "shapeless_one",
                ["default:wood"],
                ItemStack::new("default:from_shapeless", 1),
            ))
            .expect("registro shapeless");
        registry
            .register_shaped(ShapedRecipe::new(
                "shaped_one",
                &["W"],
                [('W', "default:wood")],
                ItemStack::new("default:from_shaped", 1),
            ))
            .expect("registro shaped");
        let found = registry
            .match_grid(&grid(&[(5, "default:wood")]))
            .expect("casa");
        assert_eq!(found.kind, RecipeKind::Shaped);
        assert_eq!(found.result.item, "default:from_shaped");
    }

    // ---------------------------------------------------------------------
    // Resolución: prioridad, duplicadas, vacíos, longitudes
    // ---------------------------------------------------------------------

    #[test]
    fn later_registration_wins_among_equals() {
        // Dos shaped 1×1 con el mismo ingrediente: la última registrada
        // gana ("later definitions can override earlier ones",
        // src/craftdef.cpp).
        let mut registry = CraftRegistry::new();
        registry
            .register_shaped(ShapedRecipe::new(
                "first",
                &["W"],
                [('W', "default:wood")],
                ItemStack::new("first_output", 1),
            ))
            .expect("primera");
        registry
            .register_shaped(ShapedRecipe::new(
                "second",
                &["W"],
                [('W', "default:wood")],
                ItemStack::new("second_output", 1),
            ))
            .expect("segunda");
        let found = registry
            .match_grid(&grid(&[(0, "default:wood")]))
            .expect("casa");
        assert_eq!(found.result.item, "second_output");
        assert_eq!(found.id, RecipeId(1));
    }

    #[test]
    fn empty_grid_and_wrong_length_do_not_match() {
        let registry = registry_with(plank_recipe());
        // Grid vacío: sin receta (upstream: CraftInput::empty → false).
        assert!(registry.match_grid(&grid(&[])).is_none());
        // Longitud incorrecta: defensivo, None.
        assert!(registry.match_grid(&vec![None; 8]).is_none());
        assert!(registry.match_grid(&vec![None; 10]).is_none());
        // Stack vacío explícito cuenta como celda vacía.
        let empty_stacks: Vec<Option<ItemStack>> = (0..CRAFT_GRID_SLOTS)
            .map(|_| Some(ItemStack::new("", 0)))
            .collect();
        assert!(registry.match_grid(&empty_stacks).is_none());
    }

    #[test]
    fn duplicate_names_are_rejected() {
        let mut registry = CraftRegistry::new();
        registry.register_shaped(plank_recipe()).expect("primera");
        let err = registry
            .register_shaped(ShapedRecipe::new(
                "planks",
                &["W", "W"],
                [('W', "default:wood")],
                ItemStack::new("other", 1),
            ))
            .expect_err("duplicada shaped");
        assert!(matches!(err, CraftError::DuplicateName(name) if name == "planks"));
        // El espacio de nombres es compartido (shaped vs shapeless).
        let err = registry
            .register_shapeless(ShapelessRecipe::new(
                "planks",
                ["default:wood"],
                ItemStack::new("other", 1),
            ))
            .expect_err("duplicada cross-forma");
        assert!(matches!(err, CraftError::DuplicateName(_)));
        assert_eq!(registry.len(), 1, "el registro no cambió");
    }

    // ---------------------------------------------------------------------
    // Validación de registro (errores tipados, nunca pánico)
    // ---------------------------------------------------------------------

    #[test]
    fn invalid_shaped_recipes_are_typed_errors() {
        let mut registry = CraftRegistry::new();
        // Nombre vacío.
        assert!(matches!(
            registry.register_shaped(ShapedRecipe::new(
                "",
                &["W"],
                [('W', "wood")],
                ItemStack::new("out", 1)
            )),
            Err(CraftError::EmptyName)
        ));
        // Demasiadas filas.
        assert!(matches!(
            registry.register_shaped(ShapedRecipe::new(
                "tall",
                &["W", "W", "W", "W"],
                [('W', "wood")],
                ItemStack::new("out", 1)
            )),
            Err(CraftError::PatternRowCount { rows: 4, .. })
        ));
        // Fila demasiado larga.
        assert!(matches!(
            registry.register_shaped(ShapedRecipe::new(
                "wide",
                &["WWWW"],
                [('W', "wood")],
                ItemStack::new("out", 1)
            )),
            Err(CraftError::PatternRowTooLong { width: 4, .. })
        ));
        // Patrón todo vacío (la key no se consulta: el patrón no tiene
        // caracteres más que '.'; el tipo concreto de `iter::empty` evita la
        // ambigüedad del literal `[]`).
        assert!(matches!(
            registry.register_shaped(ShapedRecipe::new(
                "empty",
                &["..", ".."],
                std::iter::empty::<(char, String)>(),
                ItemStack::new("out", 1)
            )),
            Err(CraftError::PatternEmpty { .. })
        ));
        // Carácter sin clave.
        assert!(matches!(
            registry.register_shaped(ShapedRecipe::new(
                "unk",
                &["W"],
                std::iter::empty::<(char, String)>(),
                ItemStack::new("out", 1)
            )),
            Err(CraftError::UnknownKeyChar { ch: 'W', .. })
        ));
        // '.' reservado en la key.
        assert!(matches!(
            registry.register_shaped(ShapedRecipe::new(
                "dot",
                &["W"],
                [('.', "wood"), ('W', "wood")],
                ItemStack::new("out", 1)
            )),
            Err(CraftError::ReservedKeyChar { .. })
        ));
        // Clave con ítem vacío.
        assert!(matches!(
            registry.register_shaped(ShapedRecipe::new(
                "emptykey",
                &["W"],
                [('W', "")],
                ItemStack::new("out", 1)
            )),
            Err(CraftError::EmptyKeyItem { .. })
        ));
        // Resultado vacío / count 0.
        assert!(matches!(
            registry.register_shaped(ShapedRecipe::new(
                "noresult",
                &["W"],
                [('W', "wood")],
                ItemStack::new("", 1)
            )),
            Err(CraftError::EmptyResult { .. })
        ));
        assert!(matches!(
            registry.register_shaped(ShapedRecipe::new(
                "zeroresult",
                &["W"],
                [('W', "wood")],
                ItemStack::new("out", 0)
            )),
            Err(CraftError::ZeroResultCount { .. })
        ));
        assert!(registry.is_empty(), "ningún registro inválido entró");
    }

    #[test]
    fn invalid_shapeless_recipes_are_typed_errors() {
        let mut registry = CraftRegistry::new();
        // Sin ingredientes.
        assert!(matches!(
            registry.register_shapeless(ShapelessRecipe::new(
                "none",
                Vec::<String>::new(),
                ItemStack::new("out", 1)
            )),
            Err(CraftError::EmptyIngredients { .. })
        ));
        // Ingrediente vacío.
        assert!(matches!(
            registry.register_shapeless(ShapelessRecipe::new(
                "bad",
                ["wood", ""],
                ItemStack::new("out", 1)
            )),
            Err(CraftError::EmptyIngredient { index: 1, .. })
        ));
        // Resultado inválido.
        assert!(matches!(
            registry.register_shapeless(ShapelessRecipe::new(
                "badresult",
                ["wood"],
                ItemStack::new("out", 0)
            )),
            Err(CraftError::ZeroResultCount { .. })
        ));
        assert!(registry.is_empty());
    }

    #[test]
    fn accessors_and_ids() {
        let recipe = plank_recipe();
        assert_eq!(recipe.name(), "planks");
        assert_eq!(recipe.pattern().len(), 2);
        assert_eq!(recipe.result().count, 4);
        let mut registry = CraftRegistry::new();
        let id = registry.register_shaped(recipe).expect("registro");
        assert_eq!(id, RecipeId(0));
        assert_eq!(id.to_string(), "recipe#0");
        assert_eq!(registry.len(), 1);
        assert!(!registry.is_empty());
    }
}
