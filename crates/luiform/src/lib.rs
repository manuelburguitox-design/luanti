//! # luiform — UI avanzada y formspecs para la Capa Visual 2
//!
//! Provee a la API general el control sobre:
//! - HUD por jugador (barras, iconos, texto flotante)
//! - Ventanas de inventario y máquinas (formspecs)
//! - Botones, sliders, inputs de texto, listas, tabs
//! - Tooltips y notificaciones
//! - Sincronización servidor→cliente de estado de UI
//!
//! Todo se declara en mod.toml y se aplica como órdenes validadas por Rust.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Identificador de un elemento de UI.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct UiElementId(pub String);

/// Identificador de una ventana/formspec.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FormId(pub String);

/// Tipo de elemento de UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum UiElementType {
    Text = 0,
    Image = 1,
    Button = 2,
    Slider = 3,
    Input = 4,
    List = 5,
    Tab = 6,
    Grid = 7,
    Tooltip = 8,
}

/// Posición y tamaño de un elemento de UI (en unidades relativas 0..1 o píxeles).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct UiRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    /// Si true, las coordenadas son relativas (0..1); si false, píxeles absolutos.
    pub relative: bool,
}

/// Color RGBA para UI.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct UiColor {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

/// Definición de un elemento de UI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiElementDef {
    pub id: UiElementId,
    pub element_type: UiElementType,
    pub rect: UiRect,
    /// Texto mostrado (para botón, texto, input, tooltip).
    pub text: String,
    /// Textura asociada (para imagen, botón con ícono).
    pub texture: Option<String>,
    /// Color de fondo.
    pub bg_color: UiColor,
    /// Color del texto.
    pub text_color: UiColor,
    /// Si el elemento es interactivo (clickeable, editable).
    pub interactive: bool,
    /// Valor inicial (para slider, input).
    pub initial_value: f32,
    /// Rango mínimo/máximo (para slider).
    pub min_value: f32,
    pub max_value: f32,
    /// Tooltip mostrado al pasar el mouse.
    pub tooltip: Option<String>,
}

/// Definición de una ventana/formspec completa.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FormDef {
    pub id: FormId,
    pub title: String,
    pub rect: UiRect,
    /// Elementos de UI contenidos en este form.
    pub elements: Vec<UiElementDef>,
    /// Si la ventana es modal (bloquea interacción con el resto).
    pub modal: bool,
    /// Si se puede cerrar con ESC.
    pub closable: bool,
}

/// Evento de UI generado por el cliente (envuelto como comando al servidor).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum UiEvent {
    /// Un botón fue presionado.
    ButtonClicked {
        form_id: FormId,
        element_id: UiElementId,
    },
    /// Un slider cambió su valor.
    SliderChanged {
        form_id: FormId,
        element_id: UiElementId,
        value: f32,
    },
    /// Un input de texto cambió.
    InputChanged {
        form_id: FormId,
        element_id: UiElementId,
        text: String,
    },
    /// Una pestaña fue seleccionada.
    TabSelected { form_id: FormId, tab_index: usize },
    /// Un ítem de lista fue seleccionado.
    ListSelected {
        form_id: FormId,
        element_id: UiElementId,
        index: usize,
    },
    /// Ventana cerrada por el usuario.
    FormClosed { form_id: FormId },
}

/// Errores tipados del sistema de UI.
#[derive(Debug, Error)]
pub enum UiError {
    #[error("formulario no encontrado: {0:?}")]
    FormNotFound(FormId),
    #[error("elemento de UI no encontrado: {0:?}")]
    ElementNotFound(UiElementId),
    #[error("demasiados elementos en un formulario: {0} (máx. 200)")]
    TooManyElements(usize),
    #[error("ID de formulario duplicado: {0:?}")]
    DuplicateFormId(String),
    #[error("ID de elemento duplicado: {0:?}")]
    DuplicateElementId(String),
    #[error("coordenadas de UI fuera de rango")]
    InvalidRect,
}

/// Registro de formularios y elementos de UI.
#[derive(Debug, Clone, Default)]
pub struct UiRegistry {
    forms: Vec<FormDef>,
    active_forms: Vec<(FormId, String)>, // (form_id, jugador)
}

impl UiRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registra un formulario (formspec) definido por un mod.
    pub fn register_form(&mut self, form: FormDef) -> Result<(), UiError> {
        if self.forms.iter().any(|f| f.id == form.id) {
            return Err(UiError::DuplicateFormId(form.id.0.clone()));
        }
        if form.elements.len() > 200 {
            return Err(UiError::TooManyElements(form.elements.len()));
        }
        // Verificar IDs de elemento únicos dentro del form
        let mut elem_ids = std::collections::HashSet::new();
        for elem in &form.elements {
            if !elem_ids.insert(elem.id.0.clone()) {
                return Err(UiError::DuplicateElementId(elem.id.0.clone()));
            }
        }
        self.forms.push(form);
        Ok(())
    }

    /// Abre un formulario para un jugador específico.
    pub fn open_form(&mut self, form_id: FormId, player: String) -> Result<(), UiError> {
        if !self.forms.iter().any(|f| f.id == form_id) {
            return Err(UiError::FormNotFound(form_id));
        }
        self.active_forms.push((form_id, player));
        Ok(())
    }

    /// Cierra un formulario para un jugador.
    pub fn close_form(&mut self, form_id: FormId, player: &str) -> Result<(), UiError> {
        if let Some(pos) = self
            .active_forms
            .iter()
            .position(|(fid, p)| *fid == form_id && p == player)
        {
            self.active_forms.remove(pos);
            Ok(())
        } else {
            Err(UiError::FormNotFound(form_id))
        }
    }

    /// Lista los formularios abiertos para un jugador.
    pub fn list_active_for_player(&self, player: &str) -> Vec<FormId> {
        self.active_forms
            .iter()
            .filter(|(_, p)| p == player)
            .map(|(fid, _)| fid.clone())
            .collect()
    }

    /// Obtiene la definición de un formulario.
    pub fn get_form(&self, id: FormId) -> Option<&FormDef> {
        self.forms.iter().find(|f| f.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_and_open_form() {
        let mut reg = UiRegistry::new();
        let form = FormDef {
            id: FormId("inventory".into()),
            title: "Inventario".into(),
            rect: UiRect {
                x: 0.1,
                y: 0.1,
                width: 0.8,
                height: 0.8,
                relative: true,
            },
            elements: vec![UiElementDef {
                id: UiElementId("btn_close".into()),
                element_type: UiElementType::Button,
                rect: UiRect {
                    x: 0.45,
                    y: 0.9,
                    width: 0.1,
                    height: 0.05,
                    relative: true,
                },
                text: "Cerrar".into(),
                texture: None,
                bg_color: UiColor {
                    r: 0.3,
                    g: 0.3,
                    b: 0.3,
                    a: 1.0,
                },
                text_color: UiColor {
                    r: 1.0,
                    g: 1.0,
                    b: 1.0,
                    a: 1.0,
                },
                interactive: true,
                initial_value: 0.0,
                min_value: 0.0,
                max_value: 1.0,
                tooltip: Some("Cerrar inventario".into()),
            }],
            modal: true,
            closable: true,
        };

        assert!(reg.register_form(form).is_ok());
        assert!(reg
            .open_form(FormId("inventory".into()), "jugador1".into())
            .is_ok());
        assert_eq!(reg.list_active_for_player("jugador1").len(), 1);
        assert!(reg.get_form(FormId("inventory".into())).is_some());

        assert!(reg
            .close_form(FormId("inventory".into()), "jugador1")
            .is_ok());
        assert_eq!(reg.list_active_for_player("jugador1").len(), 0);
    }

    #[test]
    fn reject_duplicate_form_id() {
        let mut reg = UiRegistry::new();
        let form = FormDef {
            id: FormId("dup".into()),
            title: "Test".into(),
            rect: UiRect {
                x: 0.0,
                y: 0.0,
                width: 1.0,
                height: 1.0,
                relative: true,
            },
            elements: vec![],
            modal: false,
            closable: true,
        };
        assert!(reg.register_form(form.clone()).is_ok());
        assert!(matches!(
            reg.register_form(form),
            Err(UiError::DuplicateFormId(_))
        ));
    }

    #[test]
    fn reject_too_many_elements() {
        let mut reg = UiRegistry::new();
        let mut elements = Vec::new();
        for i in 0..201 {
            elements.push(UiElementDef {
                id: UiElementId(format!("elem_{}", i)),
                element_type: UiElementType::Text,
                rect: UiRect {
                    x: 0.0,
                    y: 0.0,
                    width: 0.1,
                    height: 0.1,
                    relative: true,
                },
                text: format!("texto {}", i),
                texture: None,
                bg_color: UiColor {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 0.0,
                },
                text_color: UiColor {
                    r: 1.0,
                    g: 1.0,
                    b: 1.0,
                    a: 1.0,
                },
                interactive: false,
                initial_value: 0.0,
                min_value: 0.0,
                max_value: 1.0,
                tooltip: None,
            });
        }
        let form = FormDef {
            id: FormId("many".into()),
            title: "Muchos".into(),
            rect: UiRect {
                x: 0.0,
                y: 0.0,
                width: 1.0,
                height: 1.0,
                relative: true,
            },
            elements,
            modal: false,
            closable: true,
        };
        assert!(matches!(
            reg.register_form(form),
            Err(UiError::TooManyElements(_))
        ));
    }
}
