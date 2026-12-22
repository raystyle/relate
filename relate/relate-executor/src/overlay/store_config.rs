//! The store-config delegations: the store-level configuration facts an
//! [`ExecGraph`](super::ExecGraph) forwards to its base graph — the
//! resolved preview set and its per-source parts, the advertised
//! serving address, and the markdown vault's exclusion list. Extracted
//! from `mod.rs` (the no-1k-line rule, LABS-311): one concern cluster,
//! one child module, the file's own established shape.

impl super::ExecGraph<'_> {
    /// The store's advertised serving address (ADR-0729), `None` when
    /// embedded.
    pub(crate) fn advertised_address(&self) -> Option<&str> {
        self.base.advertised_address()
    }

    /// The store's resolved preview sources (ADR-0719) — the parts
    /// behind the derived union, for the provenance `SHOW SETTINGS`
    /// reports.
    pub(crate) fn preview_sources(&self) -> relate_core::PreviewSources {
        self.base.preview_sources()
    }

    /// The store's resolved markdown exclusion list (ADR-0804) — the
    /// `SHOW SETTINGS` row's value on the markdown store that declared
    /// it.
    pub(crate) fn markdown_exclude(&self) -> &[String] {
        self.base.markdown_exclude()
    }
}
