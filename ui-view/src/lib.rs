//! Lenguaje declarativo `view!`: IR, codificación textual y parser.
//!
//! El crate se divide en dos capas sin acoplamiento al motor:
//!
//! - [`ir`]: árbol de la vista, props permitidas por kind, codificación
//!   estable ([`ir::encode`]) y decodificación ([`ir::decode`]). Sin
//!   dependencias externas.
//! - [`diff`]: diff estructural por `key` entre dos IR (hot reload), también
//!   sin dependencias externas.
//! - `parse` (feature `parse`): convierte tokens de Rust a la IR, con errores
//!   de `syn` y span preciso.
//!
//! La expansión a código (`ui-macros`) consume estas dos capas; el motor `ui`
//! no se referencia desde aquí.

pub mod diff;
#[cfg(feature = "parse")]
pub mod expression;
pub mod hot_asset;
pub mod ir;

#[cfg(feature = "parse")]
pub mod parse;

pub use diff::{AddedNode, PropChange, Reorder, ViewDiff, diff};
#[cfg(feature = "parse")]
pub use ir::ViewSpan;
pub use ir::{
    ForNode, IfNode, IrError, Kind, PropName, TokenType, Value, ViewChild, ViewNode, decode,
    encode, token_type, token_type_for_prop,
};

#[cfg(feature = "parse")]
pub use expression::expression_paths;
#[cfg(feature = "parse")]
pub use parse::parse_view;
