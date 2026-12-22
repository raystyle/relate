//! The native hosts' folder codec provider (ADR-0834): the installed
//! `kind: codec` extensions resolved for a store that names its codec —
//! `relate.yaml`'s `folder.codec`, or the codec its sidecar records — and
//! driven as the engine's [`relate::folder_codec::FolderCodec`] over
//! `relate-codec/1`.
//!
//! Every native surface registers the one provider ([`register`]): the
//! CLI at start (with its command words reserved), the Python module at
//! import, the C ABI at its first path open, and the Bolt entrypoint at
//! start. The WASM build has none. The provider reads only the codec
//! packages installed under the user's config dir
//! ([`config_dir`], [`registry`]); a store names a codec, it never
//! supplies one.
//!
//! - [`config_dir`]: the per-user config directory rule.
//! - [`registry`]: the installed-package facts and the codec-only walk.
//! - [`manifest`]: the codec package's manifest.
//! - [`protocol`]: the cross-kind protocol-compatibility refusal.
//! - [`child`]: an extension child's spawn, drain and reap.
//! - [`bridge`]: an installed codec's child as a `FolderCodec`.

pub mod bridge;
pub mod child;
pub mod config_dir;
pub mod manifest;
pub mod protocol;
mod provider;
pub mod registry;

pub use provider::{launch, register, InstalledCodecs};

#[cfg(test)]
mod testkit;
