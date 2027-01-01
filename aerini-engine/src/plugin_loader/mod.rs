//! Loads third-party `.wasm` components as node implementations.
//!
//! Use [`PluginLoader::shared`]: the [`wasmtime::Engine`] is expensive to build.
//! [`load_plugins_from_dir`](PluginLoader::load_plugins_from_dir) registers nodes and
//! leaks their static strings once per process;
//! [`describe_plugin`](PluginLoader::describe_plugin) returns owned metadata for
//! repeated calls.
//!
//! # Isolation
//!
//! - Every `execute()` gets a fresh [`wasmtime::Store`].
//! - [`PluginLimits`] caps each store's total linear memory at [`PLUGIN_MEMORY_LIMIT`]
//!   and each table at [`PLUGIN_TABLE_ELEMENT_LIMIT`] elements.
//! - The linker adds full WASIp2 plus only `wasi:http`; the proxy world alone would
//!   lack `wasi:filesystem` and `wasi:random`. No directories are preopened.
//! - Outbound HTTP uses `SsrfPolicy::Strict` with the validated address pinned
//!   (`plugin_http`). Both engines share [`PluginHttpHooks`].
//!
//! # Optional host imports
//!
//! Linked into every plugin; see `wit/node.wit`.
//!
//! - `storage`: bounded key-value store per plugin type-id ([`PluginStorage`]).
//! - `fs-watch`: the only view of the real filesystem. [`FsWatchRegistry`] buffers
//!   events until the plugin calls `poll()`.
//!
//! # Trigger plugins
//!
//! Components exporting `trigger` run on a second, async-enabled engine (see
//! `wit/node.wit` for why). Those importing WASI 0.3 cannot run on the sync engine, so
//! their `describe`/`execute` run there too, on a scratch runtime where the caller is
//! synchronous. See [`PluginLoader::start_trigger`].

mod bindings;
mod convert;
mod describe;
mod error;
mod fs_watch;
mod http_hooks;
mod limits;
mod loader;
mod node;
mod register;
pub mod signature;
mod state;
mod storage;
mod trigger;

pub use error::PluginLoadError;
pub use loader::{PluginDescriptor, PluginLoader};
pub use node::WasmPluginNode;
pub use register::{load_plugins, PluginLoadReport};
pub use trigger::NextFireWatch;
