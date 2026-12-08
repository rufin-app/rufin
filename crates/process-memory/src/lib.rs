//! Process memory on Linux with glibc: allocator settings applied at startup and a background
//! request to give freed memory back to the system after large library work. Elsewhere both
//! calls do nothing.

#[cfg(all(target_os = "linux", target_env = "gnu"))]
mod glibc;
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub use glibc::{configure_allocator, request_reclaim};

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
pub fn configure_allocator() {}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
pub fn request_reclaim() {}
