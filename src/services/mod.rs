//! Lectores de sistema, agnósticos de Slint.
//!
//! Regla de dependencias: `app/<widget>/` puede importar `services::*`, pero
//! aquí no se toca `crate::app::*` ni `slint`. Un service lee D-Bus (o lo que
//! sea) y devuelve datos; quién los dibuja decide el controller del widget.
//!
//! `publisher` es el pegamento común: un solo aviso a la UI por fuente y
//! siempre con el último estado.

pub mod bluetooth;
pub mod network;
pub mod publisher;
pub mod record;
pub mod wifi;
