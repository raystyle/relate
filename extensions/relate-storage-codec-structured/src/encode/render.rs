use relate_codec_yaml::{Edits, Splices, Syntax};
use relate_model::folder_codec::CodecError;

use super::doc;
use super::text;
use super::{Batch, Changes, Placed, RowChange};
use crate::decode::Model;
use crate::mapping::Mapping;
use crate::rows::{merge_doc_syntax, DocGroup, Kind, Source, SourceIndex};

pub(super) enum Rendered {
    Unchanged,
    Changed(String),
}

fn resolve_doc_syntax(
    source: &Source,
    docs: &[Batch<'_, '_, &DocGroup<'_>>],
) -> Result<Syntax, CodecError> {
    let mut syntax = source.doc_syntax;
    for batch in docs {
        merge_doc_syntax(source.path(), &mut syntax, batch.kind.syntax)?;
    }
    syntax.ok_or_else(|| {
        CodecError::malformed(format!("{}: no document syntax resolved", source.path()))
    })
}

pub(super) fn render(
    sources: &[Source],
    model: &Model,
    mapping: &Mapping,
    changes: &Changes,
) -> Result<(Vec<(SourceIndex, Rendered)>, Placed), CodecError> {
    let mut by_source: Vec<Vec<usize>> = vec![Vec::new(); sources.len()];
    for (g, group) in model.groups.iter().enumerate() {
        by_source[group.source.0].push(g);
    }
    let mut placed = Placed::new();
    let mut out = Vec::with_capacity(sources.len());
    for (s, source) in sources.iter().enumerate() {
        let source_groups = &by_source[s];
        let untouched = source_groups.iter().all(|&g| {
            changes.by_group[g].is_empty()
                && model.groups[g]
                    .rows()
                    .all(|r| matches!(changes.rows[r], RowChange::Keep))
        });
        if untouched {
            out.push((SourceIndex(s), Rendered::Unchanged));
            continue;
        }
        let mut texts_of = Vec::new();
        let mut docs_of = Vec::new();
        for &g in source_groups {
            let group = &model.groups[g];
            let table = &mapping.tables[group.table];
            let new = changes.by_group[g].as_slice();
            match &group.kind {
                Kind::Text(kind) => texts_of.push(Batch {
                    source,
                    table,
                    first: group.first,
                    changes,
                    new,
                    kind,
                }),
                Kind::Doc(kind) => docs_of.push(Batch {
                    source,
                    table,
                    first: group.first,
                    changes,
                    new,
                    kind,
                }),
            }
        }
        let mut splices = Splices::new(source.path(), source.text());
        text::write(&mut splices, source.text(), &texts_of)?;
        let text = if docs_of.is_empty() {
            splices.apply()?
        } else {
            let syntax = resolve_doc_syntax(source, &docs_of)?;
            let doc = source.doc(syntax)?;
            let mut edits = Edits::over(splices, doc.syntax);
            placed.extend(doc::write(&mut edits, source.path(), doc, &docs_of)?);
            edits.apply()?
        };
        if text == source.text() {
            out.push((SourceIndex(s), Rendered::Unchanged));
        } else {
            out.push((SourceIndex(s), Rendered::Changed(text)));
        }
    }
    Ok((out, placed))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use relate_core::glob::PathGlob;

    use super::*;
    use crate::rows::{CachedFile, FileIndex};
    use crate::table::{Table, View};

    #[test]
    fn resolve_doc_syntax_accepts_matching_and_refuses_mismatch() {
        let mapping = Mapping {
            tables: Vec::new(),
            nodes: Vec::new(),
            rels: Vec::new(),
            node_map_of_table: Vec::new(),
        };
        let cached = Arc::new(CachedFile::build("cfg.yml", "a: 1\n".into(), &mapping).unwrap());
        let source = Source::from_cached(FileIndex(0), Arc::clone(&cached), Some(Syntax::Yaml));
        let table = Table {
            id: "cfg".into(),
            files: PathGlob::compile("cfg.yml"),
            view: View::Csv {
                columns: Vec::new(),
            },
        };
        let changes = Changes {
            rows: Vec::new(),
            appends: Vec::new(),
            by_group: Vec::new(),
        };
        let yaml_group = DocGroup {
            syntax: Syntax::Yaml,
            rows: &[],
            columns: &[],
            segs: &[],
        };
        let json_group = DocGroup {
            syntax: Syntax::Json,
            rows: &[],
            columns: &[],
            segs: &[],
        };
        let batch_yaml = Batch {
            source: &source,
            table: &table,
            first: 0,
            changes: &changes,
            new: &[],
            kind: &yaml_group,
        };
        assert_eq!(
            resolve_doc_syntax(&source, &[batch_yaml]).unwrap(),
            Syntax::Yaml
        );

        let batch_json = Batch {
            source: &source,
            table: &table,
            first: 0,
            changes: &changes,
            new: &[],
            kind: &json_group,
        };
        let err = resolve_doc_syntax(&source, &[batch_json]).unwrap_err();
        assert!(
            err.message.contains("YAML") && err.message.contains("JSON"),
            "{err}"
        );

        let untyped = Source::from_cached(FileIndex(0), cached, None);
        let b1 = Batch {
            source: &untyped,
            table: &table,
            first: 0,
            changes: &changes,
            new: &[],
            kind: &yaml_group,
        };
        let b2 = Batch {
            source: &untyped,
            table: &table,
            first: 0,
            changes: &changes,
            new: &[],
            kind: &json_group,
        };
        let err = resolve_doc_syntax(&untyped, &[b1, b2]).unwrap_err();
        assert!(
            err.message.contains("YAML") && err.message.contains("JSON"),
            "{err}"
        );
    }
}
