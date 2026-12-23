//! 013-J: el hot reload conserva el estado compatible de la interfaz.
//!
//! Cada prueba monta una vista con `view!`, simula al usuario y aplica una IR
//! nueva en el mismo proceso, como hace `nui dev`. La pantalla resultante debe
//! coincidir con el código nuevo o el cambio debe rechazarse sin tocar nada.
#![cfg(debug_assertions)]

mod banco;
mod estado;
mod estructura;
mod generativas;
mod listas;
mod privacidad;
mod recrear;
