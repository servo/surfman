//! Bindings to Apple's OpenGL implementation on macOS.

// All of Apple's OpenGL APIs are deprecated, so this is necessary to avoid
// compilation warnings.
#![allow(deprecated)]

pub mod connection;
pub mod context;
pub mod device;
pub mod surface;

mod error;

#[cfg(test)]
use self::connection::CglConnection as Connection;
#[cfg(test)]
use self::device::CglDevice as ConcreteDevice;
#[cfg(test)]
#[path = "../tests.rs"]
mod tests;
