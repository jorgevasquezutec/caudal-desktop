//! Dominio de Caudal: dinero, fechas, base de datos, parsers y servicios.
//!
//! No depende de la interfaz ni de la red. La app de escritorio y el servidor
//! MCP usan exactamente este mismo código sobre el mismo archivo SQLite.

pub mod dates;
pub mod db;
pub mod error;
pub mod import_web;
pub mod models;
pub mod money;
pub mod parsers;
pub mod services;
pub mod text;

pub use db::Db;
pub use error::{Error, Result};
