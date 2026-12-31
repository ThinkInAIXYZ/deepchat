//! Share NSH's C bindings with Dim while keeping their Rust runtime features
//! separate. Linking both static engines would define the JS_* symbols twice.
pub use nsh_sys::*;
