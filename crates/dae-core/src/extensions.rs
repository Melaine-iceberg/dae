//! Extension contracts and registry for WLX previewers and WDX custom columns.
//!
//! External extensions live as immediate subdirectories under the extensions
//! directory (`DAE_EXTENSIONS_DIR` or `<config_dir>/extensions`), each holding
//! an `extension.toml` manifest with `apiVersion = 1`. Commands run directly
//! without a shell, bounded by timeouts, output caps, and [`CancellationToken`].
//!
//! External VFS (WFX) extensions are intentionally deferred; see
//! `docs/decisions/extensions-contract.md` for the evaluation and future plan
//! reusing `--vfs-worker` NDJSON stdio RPC.

pub mod manifest;
pub mod registry;
#[cfg(test)]
mod tests;
pub mod wdx;
pub mod wlx;

pub use manifest::{
    ColumnAlign, ColumnProviderSpec, EXTENSION_API_VERSION, ExtensionManifest, LoadedManifest,
    PreviewOutputFormat, PreviewerSpec, WdxProtocol, canonical_column_id, default_extensions_dir,
    discover_manifests, is_valid_custom_column_id,
};
pub use registry::{ExtensionRegistry, ExtensionSummary, global};
pub use wdx::{
    ColumnDescriptor, ColumnValueCache, ExternalColumnProvider, MetadataColumnExtension,
};
pub use wlx::{
    ExternalPreviewer, PreviewExtension, PreviewOutput, PreviewRequest, sanitize_preview_html,
};
