//! The graph type an import derives from its headers (ADR-0751): one node
//! element type per identifying label, with the id column as the key and
//! every other property optional, and one pattern per relationship type.
//! Derivation reads the headers and the per-label counts the run already
//! keeps, so it costs nothing per row.

use std::collections::{BTreeMap, BTreeSet};

use crate::error::{ImportError, Result};
use relate_model::identifier::quote_identifier_always;

use crate::header::{group_labels, group_text, ResolvedColumn};
use crate::layout::NodeKey;
use crate::row::locate;

/// One property as a graph-type declaration spells it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Prop {
    name: String,
    ty: String,
}

/// A declared property type and the file that declared it.
struct PropDecl {
    ty: String,
    file: String,
}

type Props = BTreeMap<String, PropDecl>;

/// A node label's merged declaration (one or more groups sharing the label).
struct MergedNode {
    group: Option<String>,
    key: Option<Prop>,
    /// The label's declaration site (its first group's first file): where the
    /// label-level conflicts are reported.
    declared_by: String,
    props: Props,
    loaded: u64,
}

/// A relationship group's declaration.
struct RelDecl {
    file: String,
    start: Option<String>,
    end: Option<String>,
    types: BTreeSet<String>,
    props: Vec<Prop>,
}

struct MergedRel {
    start: Option<String>,
    end: Option<String>,
    props: Props,
}

/// The declarations an import collects for `--graph-type`: node groups merge
/// into their label as they arrive; relationship groups wait for the id
/// groups' labels, which only the last node group settles.
#[derive(Default)]
pub(crate) struct TypeDraft {
    nodes: BTreeMap<String, MergedNode>,
    rels: Vec<RelDecl>,
    /// The relationship types the current group's rows carried.
    types_seen: BTreeSet<String>,
    /// Id groups of node groups that name no label: their nodes carry no
    /// label to type, so an endpoint in such a group stays unlabeled.
    unlabeled_groups: BTreeSet<Option<String>>,
}

fn props_of(columns: &[ResolvedColumn]) -> Vec<Prop> {
    columns
        .iter()
        .filter_map(|c| match c {
            ResolvedColumn::Prop { name, spec } => Some(Prop {
                name: name.clone(),
                ty: spec.graph_type_name(),
            }),
            ResolvedColumn::Id { .. }
            | ResolvedColumn::StartId { .. }
            | ResolvedColumn::EndId { .. }
            | ResolvedColumn::Label
            | ResolvedColumn::Type
            | ResolvedColumn::Ignore => None,
        })
        .collect()
}

/// The `name :: TYPE` declarations of a property set, in name order.
fn prop_decls(props: &Props) -> Vec<String> {
    props
        .iter()
        .map(|(name, p)| format!("{} :: {}", quote_identifier_always(name), p.ty))
        .collect()
}

fn conflict(file: &str, other: &str, what: String) -> ImportError {
    ImportError::validation(
        locate(file),
        format!("{what} (also declared by {other}); --graph-type needs one declaration, so fix the headers"),
    )
}

/// Merge `props` into `into`, a property of one name having one type.
fn merge_props(into: &mut Props, props: &[Prop], file: &str, owner: &str) -> Result<()> {
    for p in props {
        match into.get(&p.name) {
            Some(held) if held.ty != p.ty => {
                return Err(conflict(
                    file,
                    &held.file,
                    format!(
                        "{owner} property '{}' is {} here but {}",
                        p.name, p.ty, held.ty
                    ),
                ))
            }
            Some(_) => {}
            None => {
                into.insert(
                    p.name.clone(),
                    PropDecl {
                        ty: p.ty.clone(),
                        file: file.to_string(),
                    },
                );
            }
        }
    }
    Ok(())
}

impl TypeDraft {
    pub(crate) fn keyed_label(tag: &str) -> Option<&str> {
        group_labels(tag).next()
    }

    /// Record a node group: its id column and id group, as its layout
    /// resolved them, and `accepted`, the number of nodes it loaded. A
    /// group with no label declares no type. A label another group already
    /// declared must agree with it.
    pub(crate) fn node_group(
        &mut self,
        file: &str,
        tag: &str,
        columns: &[ResolvedColumn],
        id: &NodeKey,
        accepted: u64,
    ) -> Result<()> {
        let group = &id.endpoint.group;
        let Some(label) = Self::keyed_label(tag) else {
            self.unlabeled_groups.insert(group.clone());
            return Ok(());
        };
        let key = id.name.as_ref().map(|name| Prop {
            name: name.clone(),
            ty: id.endpoint.ty.as_scalar().graph_type_name().to_string(),
        });
        let props = props_of(columns);
        let owner = format!("label '{label}'");
        let node = self
            .nodes
            .entry(label.to_string())
            .or_insert_with(|| MergedNode {
                group: group.clone(),
                key: key.clone(),
                declared_by: file.to_string(),
                props: Props::new(),
                loaded: 0,
            });
        if node.group != *group {
            return Err(conflict(
                file,
                &node.declared_by,
                format!(
                    "{owner} has the id groups '{}' and '{}'",
                    group_text(&node.group),
                    group_text(group)
                ),
            ));
        }
        if node.key != key {
            return Err(conflict(
                file,
                &node.declared_by,
                format!("{owner} has different id columns"),
            ));
        }
        merge_props(&mut node.props, &props, file, &owner)?;
        node.loaded += accepted;
        Ok(())
    }

    /// A relationship row carried `ty`.
    pub(crate) fn saw_type(&mut self, ty: &str) {
        // looked up first so a type already seen costs no allocation per row
        if !self.types_seen.contains(ty) {
            self.types_seen.insert(ty.to_string());
        }
    }

    /// Record a relationship group: the id groups at its two ends and its
    /// property columns, with the types its rows carried since the last group.
    pub(crate) fn rel_group(
        &mut self,
        file: &str,
        columns: &[ResolvedColumn],
        start: &Option<String>,
        end: &Option<String>,
    ) {
        self.rels.push(RelDecl {
            file: file.to_string(),
            start: start.clone(),
            end: end.clone(),
            types: std::mem::take(&mut self.types_seen),
            props: props_of(columns),
        });
    }

    /// The graph type's specification text. `labels` are the run's node
    /// counts per label: a typed label that more nodes carry than its own
    /// groups loaded (an extra label of another group, a `:LABEL` value)
    /// would break its key, so it is refused.
    pub(crate) fn spec(&self, labels: &BTreeMap<String, u64>) -> Result<String> {
        let mut parts: Vec<String> = Vec::new();
        for (label, node) in &self.nodes {
            let carried = labels.get(label).copied().unwrap_or(0);
            if carried != node.loaded {
                return Err(ImportError::validation(
                    locate(&node.declared_by),
                    format!(
                        "label '{label}' is carried by {carried} nodes but its own node files loaded {}: another group's extra label or a :LABEL column adds it, so its type would not hold; drop --graph-type or the extra label",
                        node.loaded
                    ),
                ));
            }
            let mut decls: Vec<String> = Vec::new();
            if let Some(key) = &node.key {
                decls.push(format!(
                    "{} :: {} NOT NULL IS KEY",
                    quote_identifier_always(&key.name),
                    key.ty
                ));
            }
            decls.extend(prop_decls(&node.props));
            parts.push(format!(
                "(:{} => {{{}}})",
                quote_identifier_always(label),
                decls.join(", ")
            ));
        }
        let end = |label: &Option<String>| match label {
            Some(l) => format!("(:{})", quote_identifier_always(l)),
            None => "()".to_string(),
        };
        for (ty, rel) in self.merged_rels()? {
            parts.push(format!(
                "{}-[:{} => {{{}}}]->{}",
                end(&rel.start),
                quote_identifier_always(&ty),
                prop_decls(&rel.props).join(", "),
                end(&rel.end)
            ));
        }
        Ok(format!("{{ {} }}", parts.join(", ")))
    }

    fn merged_rels(&self) -> Result<BTreeMap<String, MergedRel>> {
        // The labels of each id group: one means an endpoint can carry it.
        let mut by_group: BTreeMap<&Option<String>, BTreeSet<&str>> = BTreeMap::new();
        for (label, node) in &self.nodes {
            by_group.entry(&node.group).or_default().insert(label);
        }
        let label_of = |group: &Option<String>| match by_group.get(group) {
            Some(labels) if labels.len() == 1 && !self.unlabeled_groups.contains(group) => {
                labels.iter().next().map(|l| l.to_string())
            }
            _ => None,
        };
        let mut merged: BTreeMap<String, MergedRel> = BTreeMap::new();
        for decl in &self.rels {
            let (start, end) = (label_of(&decl.start), label_of(&decl.end));
            for ty in &decl.types {
                let owner = format!("relationship type '{ty}'");
                let rel = merged.entry(ty.clone()).or_insert_with(|| MergedRel {
                    start: start.clone(),
                    end: end.clone(),
                    props: Props::new(),
                });
                if rel.start != start {
                    rel.start = None;
                }
                if rel.end != end {
                    rel.end = None;
                }
                merge_props(&mut rel.props, &decl.props, &decl.file, &owner)?;
            }
        }
        Ok(merged)
    }
}
