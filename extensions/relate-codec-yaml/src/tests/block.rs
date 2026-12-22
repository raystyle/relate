use relate_model::folder_codec::CodecErrorKind;
use relate_model::CypherValue;

use super::{edit, entry, set, str};
use crate::{inline, parse, Context, Edits, ListItem, Node, Syntax};

#[test]
fn block_sequences_append_items() {
    let text = "steps:\n  - a\n  - b # last\nafter: 1\n";
    let out = edit(text, Syntax::Yaml, |e, root| {
        e.push_item(root.get("steps").unwrap(), "steps", "c")
            .unwrap();
    });
    assert_eq!(out, "steps:\n  - a\n  - b # last\n  - c\nafter: 1\n");
    let out = edit("xs:\n- a", Syntax::Yaml, |e, root| {
        e.push_item(root.get("xs").unwrap(), "xs", "b").unwrap();
    });
    assert_eq!(out, "xs:\n- a\n- b\n");
    let text = "steps:\n  - run: a\n    name: b\nnext: 1\n";
    let out = edit(text, Syntax::Yaml, |e, root| {
        e.push_item(root.get("steps").unwrap(), "steps", "run: c")
            .unwrap();
    });
    assert_eq!(
        out,
        "steps:\n  - run: a\n    name: b\n  - run: c\nnext: 1\n"
    );
}

#[test]
fn a_quoted_scalar_ends_at_its_closing_quote() {
    for (text, token) in [
        ("b: \"x\" # c \"q\"\n", "\"x\""),
        ("b: 'it''s' # it's\n", "'it''s'"),
        ("b: \"a\\\"b\" # c\n", "\"a\\\"b\""),
        ("b: [x, y] # c\n", "[x, y]"),
    ] {
        let root = parse("f", text).unwrap();
        let value = root.get("b").unwrap();
        assert_eq!(&text[value.start..value.end], token, "{text:?}");
    }
    let out = edit("a: \"x\" # keep\nb: 1\n", Syntax::Yaml, |e, root| {
        set(e, root, "a", &str("y")).unwrap()
    });
    assert_eq!(out, "a: \"y\" # keep\nb: 1\n");
}

#[test]
fn append_lands_after_the_last_entry() {
    let out = edit(
        "m:\n  a: 1 # one\n  b:\n    - x\nz: 2\n",
        Syntax::Yaml,
        |e, root| {
            let m = root.get("m").unwrap();
            e.append(m, "m", &["c: 3".into()]).unwrap()
        },
    );
    assert_eq!(out, "m:\n  a: 1 # one\n  b:\n    - x\n  c: 3\nz: 2\n");
    let out = edit("a: 1", Syntax::Yaml, |e, root| {
        e.append(root, "root", &["b: 2".into()]).unwrap()
    });
    assert_eq!(out, "a: 1\nb: 2\n");
    let out = edit("{\"a\": 1}", Syntax::Json, |e, root| {
        e.append(root, "root", &["\"b\": 2".into()]).unwrap()
    });
    assert_eq!(out, "{\"a\": 1, \"b\": 2}");
}

#[test]
fn replace_writes_a_node_verbatim() {
    let out = edit("a:\n  - x\n  - y\nb: 1\n", Syntax::Yaml, |e, root| {
        let a = root.get("a").unwrap();
        e.replace(a, "a", "[z]".into()).unwrap()
    });
    assert_eq!(out, "a:\n  [z]\nb: 1\n");
    let root = parse("f", "a:\nb: 1\n").unwrap();
    let mut edits = Edits::new("f", "a:\nb: 1\n", Syntax::Yaml);
    let error = edits
        .replace(root.get("a").unwrap(), "a", "1".into())
        .unwrap_err();
    assert_eq!(error.kind, CodecErrorKind::Unsupported);
}

const BLOCK: &str = r#"# a comment
top:
  label: 'It''s here'   # quoted
  plain: one   # padded comment
  note: "Grüße ✓" # 注释
  script: |
    first
    second
  count: 30
  flags:
    - a
    - b
    - c
  tags: [x, y]
  single: only
tail: end
"#;

fn top(root: &Node) -> &Node {
    root.get("top").unwrap()
}

#[test]
fn a_set_keeps_the_quoting_the_comment_and_every_other_byte() {
    let out = edit(BLOCK, Syntax::Yaml, |e, root| {
        let top = top(root);
        set(e, top, "label", &str("It's there")).unwrap();
        set(e, top, "plain", &str("two words")).unwrap();
        set(e, top, "count", &CypherValue::Int(45)).unwrap();
    });
    assert_eq!(
        out,
        BLOCK
            .replace("'It''s here'", "'It''s there'")
            .replace("plain: one   #", "plain: two words   #")
            .replace("count: 30", "count: 45")
    );
}

#[test]
fn multibyte_text_edits_at_byte_offsets() {
    let out = edit(BLOCK, Syntax::Yaml, |e, root| {
        set(e, top(root), "note", &str("Schritt ö")).unwrap();
    });
    assert_eq!(
        out,
        BLOCK.replace("\"Grüße ✓\" # 注释", "\"Schritt ö\" # 注释")
    );
}

#[test]
fn a_block_scalar_is_rewritten_as_a_block() {
    let out = edit(BLOCK, Syntax::Yaml, |e, root| {
        set(e, top(root), "script", &str("first --all\nsecond\nthird\n")).unwrap();
    });
    assert_eq!(
        out,
        BLOCK.replace(
            "    first\n    second\n",
            "    first --all\n    second\n    third\n"
        )
    );
}

#[test]
fn a_plain_scalar_is_quoted_when_it_must_be() {
    let out = edit(BLOCK, Syntax::Yaml, |e, root| {
        set(e, top(root), "plain", &str("echo a: b\necho c")).unwrap();
    });
    assert_eq!(
        out,
        BLOCK.replace("plain: one   #", r#"plain: "echo a: b\necho c"   #"#)
    );
    for (value, text) in [
        ("true", "\"true\""),
        ("12", "\"12\""),
        ("- dash", "\"- dash\""),
        ("a #b", "\"a #b\""),
        ("", "\"\""),
    ] {
        assert_eq!(
            inline(&str(value), Context::Block, Syntax::Yaml).unwrap(),
            text
        );
    }
}

#[test]
fn block_mappings_append_and_remove_whole_lines() {
    let out = edit(BLOCK, Syntax::Yaml, |e, root| {
        let top = top(root);
        let entry = entry(top, "added", &str("y z"), Syntax::Yaml);
        e.append(top, "top", &[entry, "nested:\n    k: v".into()])
            .unwrap();
        e.remove(top, "top", "count").unwrap();
        e.remove(top, "top", "script").unwrap();
    });
    assert_eq!(
        out,
        BLOCK
            .replace(
                "  single: only\n",
                "  single: only\n  added: y z\n  nested:\n    k: v\n"
            )
            .replace("  count: 30\n", "")
            .replace("  script: |\n    first\n    second\n", "")
    );
    let out = edit("a:\n  only: 1\nb:\n  - x\n", Syntax::Yaml, |e, root| {
        e.remove(root.get("a").unwrap(), "a", "only").unwrap();
        e.remove_item(root.get("b").unwrap(), "b", 0).unwrap();
    });
    assert_eq!(out, "a:\n  {}\nb:\n  []\n");
    let text = "a:\n  only: 1\n";
    let root = parse("f", text).unwrap();
    let a = root.get("a").unwrap();
    let mut edits = Edits::new("f", text, Syntax::Yaml);
    edits.remove(a, "a", "only").unwrap();
    edits.append(a, "a", &["other: 2".into()]).unwrap();
    let error = edits.apply().unwrap_err();
    assert_eq!(error.kind, CodecErrorKind::Unsupported, "{error}");
    assert!(
        error.message.contains("cannot lose its only entry 'only'"),
        "{error}"
    );
    let mut edits = Edits::new("f", text, Syntax::Yaml);
    edits.append(a, "a", &["other: 2".into()]).unwrap();
    edits.remove(a, "a", "only").unwrap();
    let error = edits.apply().unwrap_err();
    assert_eq!(error.kind, CodecErrorKind::Unsupported, "{error}");
    assert!(
        error.message.contains("cannot lose its only entry 'only'"),
        "{error}"
    );
    let out = edit("- only: 1\n", Syntax::Yaml, |e, root| {
        e.remove(root.item(0).unwrap(), "item", "only").unwrap();
    });
    assert_eq!(out, "- {}\n");
    let out = edit("a:\n  x: 1\n  y: 2\n", Syntax::Yaml, |e, root| {
        let a = root.get("a").unwrap();
        e.remove(a, "a", "x").unwrap();
        e.remove(a, "a", "y").unwrap();
    });
    assert_eq!(out, "a:\n  {}\n");
    let out = edit("a:\n  x: 1\n  y: 2\n", Syntax::Yaml, |e, root| {
        let a = root.get("a").unwrap();
        e.append(a, "a", &["z: 3".into()]).unwrap();
        e.remove(a, "a", "x").unwrap();
        e.remove(a, "a", "y").unwrap();
    });
    assert_eq!(out, "a:\n  z: 3\n");
    let out = edit("xs:\n  - a\n", Syntax::Yaml, |e, root| {
        let xs = root.get("xs").unwrap();
        e.remove_item(xs, "xs", 0).unwrap();
        e.push_item(xs, "xs", "b").unwrap();
    });
    assert_eq!(out, "xs:\n  - b\n");
    let out = edit("xs:\n  - a\n", Syntax::Yaml, |e, root| {
        let xs = root.get("xs").unwrap();
        e.push_item(xs, "xs", "b").unwrap();
        e.remove_item(xs, "xs", 0).unwrap();
    });
    assert_eq!(out, "xs:\n  - b\n");
    let mut edits = Edits::new("f", text, Syntax::Yaml);
    let error = edits.remove(&root, "root", "absent").unwrap_err();
    assert!(error.message.contains("holds no 'absent'"), "{error}");
    let error = edits.remove_item(&root, "root", 0).unwrap_err();
    assert!(error.message.contains("not a sequence"), "{error}");
}

#[test]
fn block_sequence_items_are_removed_line_by_line() {
    let out = edit(BLOCK, Syntax::Yaml, |e, root| {
        let flags = top(root).get("flags").unwrap();
        e.remove_item(flags, "flags", 0).unwrap();
        e.remove_item(flags, "flags", 2).unwrap();
    });
    assert_eq!(out, BLOCK.replace("    - a\n", "").replace("    - c\n", ""));
}

#[test]
fn set_list_rewrites_a_block_list_keeping_its_form() {
    let list = |values: &[CypherValue]| -> Vec<ListItem> {
        values.iter().cloned().map(ListItem::Write).collect()
    };
    let out = edit(BLOCK, Syntax::Yaml, |e, root| {
        e.set_list(top(root), "top", "flags", &list(&[str("b"), str("d")]))
            .unwrap();
    });
    assert_eq!(
        out,
        BLOCK.replace("    - a\n    - b\n    - c\n", "    - b\n    - d\n")
    );
    let out = edit(BLOCK, Syntax::Yaml, |e, root| {
        let values = [CypherValue::Int(1), CypherValue::Float(2.5), str("12")];
        e.set_list(top(root), "top", "flags", &list(&values))
            .unwrap();
    });
    assert_eq!(
        out,
        BLOCK.replace(
            "    - a\n    - b\n    - c\n",
            "    - 1\n    - 2.5\n    - \"12\"\n"
        )
    );
    let out = edit(BLOCK, Syntax::Yaml, |e, root| {
        let top = top(root);
        let error = e.set_list(top, "top", "flags", &[]).unwrap_err();
        assert!(error.message.contains("empty block list"), "{error}");
        for key in ["script", "tags", "absent"] {
            e.set_list(top, "top", key, &list(&[str("a")])).unwrap_err();
        }
    });
    assert_eq!(out, BLOCK);
}

/// Every `name:` scalar in a corpus of real YAML — the repository's own
/// workflow files — renamed through the kit: the edits land on exactly
/// the value spans, so the text keeps its line count, only lines holding
/// a renamed value differ, and the result reparses to the renamed values.
#[test]
fn renaming_every_name_in_a_real_yaml_corpus_touches_only_those_values() {
    fn names<'n>(node: &'n Node, out: &mut Vec<(&'n Node, String)>) {
        for entry in node.entries().unwrap_or_default() {
            let v = entry.value();
            match (entry.key().scalar(), v.scalar()) {
                (Some("name"), Some(name)) if !v.aliased() && v.start < v.end => {
                    out.push((node, name.to_string()))
                }
                _ => names(v, out),
            }
        }
        for item in node.items().into_iter().flatten() {
            names(item, out);
        }
    }
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows");
    let mut total = 0;
    for entry in std::fs::read_dir(&dir).expect("the repository's YAML corpus") {
        let path = entry.unwrap().path();
        if !path.extension().is_some_and(|e| e == "yml" || e == "yaml") {
            continue;
        }
        let file = path.display().to_string();
        let text = std::fs::read_to_string(&path).unwrap();
        let root = parse(&file, &text).unwrap_or_else(|e| panic!("{e}"));
        let mut found = Vec::new();
        names(&root, &mut found);
        let mut edits = Edits::new(&file, &text, Syntax::Yaml);
        for (map, name) in &found {
            set(&mut edits, map, "name", &str(&format!("{name} (renamed)")))
                .unwrap_or_else(|e| panic!("{e}"));
        }
        let out = edits.apply().unwrap();
        assert_eq!(text.lines().count(), out.lines().count(), "{file}");
        for (before, after) in text.lines().zip(out.lines()) {
            assert!(
                before == after || after.contains(" (renamed)"),
                "{file}: {before:?} -> {after:?}"
            );
        }
        let reparsed = parse(&file, &out).unwrap_or_else(|e| panic!("{e}"));
        let mut values = Vec::new();
        names(&reparsed, &mut values);
        let values: Vec<String> = values.into_iter().map(|(_, n)| n).collect();
        let expected: Vec<String> = found
            .iter()
            .map(|(_, n)| format!("{n} (renamed)"))
            .collect();
        assert_eq!(values, expected, "{file}");
        total += found.len();
    }
    assert!(total > 100, "the corpus names its entries: {total}");
}
