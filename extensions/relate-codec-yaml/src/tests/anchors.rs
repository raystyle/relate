use relate_model::folder_codec::CodecErrorKind;
use relate_model::CypherValue;

use super::{edit, items, scalar, scalars, set, str};
use crate::{parse, Edits, ListItem, Node, Syntax};

#[test]
fn aliased_flow_collections_are_not_edited() {
    let text = "a: &x [1, 2]\nb: *x\n";
    let root = parse("f", text).unwrap();
    let mut edits = Edits::new("f", text, Syntax::Yaml);
    let error = edits
        .remove_item(root.get("b").unwrap(), "b", 0)
        .unwrap_err();
    assert_eq!(error.kind, CodecErrorKind::Unsupported, "{error}");
}

#[test]
fn values_under_an_alias_are_not_rewritten() {
    let text = "a: &r one\nb: *r\n";
    let root = parse("f", text).unwrap();
    let mut edits = Edits::new("f", text, Syntax::Yaml);
    let error = set(&mut edits, &root, "b", &str("two")).unwrap_err();
    assert_eq!(error.kind, CodecErrorKind::Unsupported, "{error}");
    assert!(error.message.contains("in place"), "{error}");
    let out = edit(text, Syntax::Yaml, |e, root| {
        set(e, root, "a", &str("two")).unwrap()
    });
    assert_eq!(out, "a: &r two\nb: *r\n");
    assert_eq!(scalar(&out, &["b"]), str("two"));
}

fn refused_at_apply(text: &str, f: impl FnOnce(&mut Edits, &Node)) -> String {
    let root = parse("f", text).unwrap();
    let mut edits = Edits::new("f", text, Syntax::Yaml);
    f(&mut edits, &root);
    let error = edits.apply().unwrap_err();
    assert_eq!(error.kind, CodecErrorKind::Unsupported, "{error}");
    error.message
}

#[test]
fn an_anchored_scalar_keeps_its_anchor_in_every_context() {
    for (text, key, expected) in [
        ("a: &r one\nb: *r\n", "a", "a: &r two\nb: *r\n"),
        ("a: &r 'one' # c\nb: *r\n", "a", "a: &r 'two' # c\nb: *r\n"),
        ("a: &r \"one\"\nb: *r\n", "a", "a: &r \"two\"\nb: *r\n"),
        ("{a: &r one, b: *r}", "a", "{a: &r two, b: *r}"),
        (
            "{\"a\": &r \"one\", \"b\": *r}",
            "a",
            "{\"a\": &r \"two\", \"b\": *r}",
        ),
    ] {
        let out = edit(text, Syntax::Yaml, |e, root| {
            set(e, root, key, &str("two")).unwrap()
        });
        assert_eq!(out, expected, "{text:?}");
        assert_eq!(scalar(&out, &["b"]), str("two"), "{text:?}");
    }
    let text = "a: &r |\n  one\nb: *r\n";
    let out = edit(text, Syntax::Yaml, |e, root| {
        set(e, root, "a", &str("two\nlines\n")).unwrap()
    });
    assert_eq!(out, "a: &r |\n  two\n  lines\nb: *r\n");
    assert_eq!(scalar(&out, &["b"]), str("two\nlines\n"));
    let text = "xs:\n  - &r one\n  - [&s x, *s]\nys: [*r]\n";
    let out = edit(text, Syntax::Yaml, |e, root| {
        let xs = items(root.get("xs").unwrap());
        e.set_scalar(xs[0], "xs[0]", &str("two")).unwrap();
        e.set_scalar(items(xs[1])[0], "xs[1][0]", &str("y"))
            .unwrap();
    });
    assert_eq!(out, "xs:\n  - &r two\n  - [&s y, *s]\nys: [*r]\n");
    assert_eq!(scalars(&out, "ys"), [str("two")]);
    let mut edits = Edits::new("f", "a: &r\nb: *r\n", Syntax::Yaml);
    let error = set(
        &mut edits,
        &parse("f", "a: &r\nb: *r\n").unwrap(),
        "a",
        &str("x"),
    )
    .unwrap_err();
    assert!(error.message.contains("empty value"), "{error}");
}

#[test]
fn an_anchored_tagged_scalar_keeps_both_properties() {
    let text = "a: &r !!str 30\nb: *r\nc: !!str &s x\nd: *s\n";
    let out = edit(text, Syntax::Yaml, |e, root| {
        set(e, root, "a", &CypherValue::Int(45)).unwrap();
        set(e, root, "c", &str("y z")).unwrap();
    });
    assert_eq!(out, "a: &r !!str 45\nb: *r\nc: !!str &s y z\nd: *s\n");
    assert_eq!(scalar(&out, &["b"]), str("45"));
    assert_eq!(scalar(&out, &["d"]), str("y z"));

    let commented = "a: &r # c1\n  !!str # c2\n  30\nb: *r\n";
    let out = edit(commented, Syntax::Yaml, |e, root| {
        set(e, root, "a", &CypherValue::Int(45)).unwrap();
    });
    assert_eq!(out, "a: &r # c1\n  !!str # c2\n  45\nb: *r\n");
    assert_eq!(scalar(&out, &["b"]), str("45"));
}

#[test]
fn anchored_collections_keep_their_anchor_through_every_edit() {
    let list = |values: &[&str]| -> Vec<ListItem> {
        values.iter().map(|v| ListItem::Write(str(v))).collect()
    };
    let text = "tags: &t [x, y]\nflags: &f\n  - a\n  - b\nt: *t\nf: *f\n";
    let out = edit(text, Syntax::Yaml, |e, root| {
        e.push_item(root.get("tags").unwrap(), "tags", "z").unwrap();
        e.set_list(root, "root", "flags", &list(&["b", "d"]))
            .unwrap();
    });
    assert_eq!(
        out,
        "tags: &t [x, y, z]\nflags: &f\n  - b\n  - d\nt: *t\nf: *f\n"
    );
    assert_eq!(scalars(&out, "t"), [str("x"), str("y"), str("z")]);
    assert_eq!(scalars(&out, "f"), [str("b"), str("d")]);

    let text = "a: &r\n  - x\n  - y\nb: *r\n";
    let out = edit(text, Syntax::Yaml, |e, root| {
        e.replace(root.get("a").unwrap(), "a", "[z]".into())
            .unwrap()
    });
    assert_eq!(out, "a: &r\n  [z]\nb: *r\n");
    assert_eq!(scalars(&out, "b"), [str("z")]);
    let out = edit(text, Syntax::Yaml, |e, root| {
        let a = root.get("a").unwrap();
        e.remove_item(a, "a", 0).unwrap();
        e.push_item(a, "a", "w").unwrap();
    });
    assert_eq!(out, "a: &r\n  - y\n  - w\nb: *r\n");
    assert_eq!(scalars(&out, "b"), [str("y"), str("w")]);

    let out = edit("a: &r []\nb: *r\n", Syntax::Yaml, |e, root| {
        e.push_item(root.get("a").unwrap(), "a", "x").unwrap()
    });
    assert_eq!(out, "a: &r [x]\nb: *r\n");
    let out = edit("a: &r [x, y]\nb: *r\n", Syntax::Yaml, |e, root| {
        e.remove_item(root.get("a").unwrap(), "a", 0).unwrap()
    });
    assert_eq!(out, "a: &r [y]\nb: *r\n");

    let text = "m: &m\n  k: v\n  l: w\nn: *m\n";
    let out = edit(text, Syntax::Yaml, |e, root| {
        let m = root.get("m").unwrap();
        e.remove(m, "m", "l").unwrap();
        e.append(m, "m", &["z: 1".into()]).unwrap();
    });
    assert_eq!(out, "m: &m\n  k: v\n  z: 1\nn: *m\n");
    assert_eq!(scalar(&out, &["n", "z"]), CypherValue::Int(1));
    let out = edit("m: &m {k: v}\nn: *m\n", Syntax::Yaml, |e, root| {
        let m = root.get("m").unwrap();
        e.remove(m, "m", "k").unwrap();
        e.append(m, "m", &["j: u".into()]).unwrap();
    });
    assert_eq!(out, "m: &m {j: u}\nn: *m\n");

    let text = "xs:\n  - &i one\n  - *i\n  - two\n";
    let root = parse("f", text).unwrap();
    let xs = items(root.get("xs").unwrap());
    let out = edit(text, Syntax::Yaml, |e, root| {
        let keep = [
            ListItem::Keep(xs[0]),
            ListItem::Keep(xs[1]),
            ListItem::Write(str("three")),
        ];
        e.set_list(root, "root", "xs", &keep).unwrap();
    });
    assert_eq!(out, "xs:\n  - &i one\n  - *i\n  - three\n");
}

#[test]
fn removing_an_anchor_an_alias_still_refers_to_is_refused() {
    let message = refused_at_apply("a: &r one\nb: *r\nc: *r\n", |e, root| {
        e.remove(root, "root", "a").unwrap()
    });
    assert!(
        message.contains("'&r'") && message.contains("2 alias"),
        "{message}"
    );
    let text = "xs:\n  - &i one\n  - two\ny: [*i]\n";
    refused_at_apply(text, |e, root| {
        e.remove_item(root.get("xs").unwrap(), "xs", 0).unwrap()
    });
    refused_at_apply(text, |e, root| {
        e.set_list(root, "root", "xs", &[ListItem::Write(str("two"))])
            .unwrap()
    });
    refused_at_apply(text, |e, root| {
        e.replace(root.get("xs").unwrap(), "xs", "[]".into())
            .unwrap()
    });
    refused_at_apply("{a: {k: &k v}, b: *k}", |e, root| {
        e.remove(root, "root", "a").unwrap()
    });
    refused_at_apply("a: &r [x]\nb: *r\n", |e, root| {
        e.remove(root, "root", "a").unwrap()
    });

    let out = edit("a: &r one\nb: *r\nc: 1\n", Syntax::Yaml, |e, root| {
        e.remove(root, "root", "a").unwrap();
        e.remove(root, "root", "b").unwrap();
    });
    assert_eq!(out, "c: 1\n");
    let out = edit("a: &r one\nb: *r\n", Syntax::Yaml, |e, root| {
        e.remove(root, "root", "b").unwrap()
    });
    assert_eq!(out, "a: &r one\n");
    let out = edit("a: &r one\nb: 1\n", Syntax::Yaml, |e, root| {
        e.remove(root, "root", "a").unwrap()
    });
    assert_eq!(out, "b: 1\n");
}

#[test]
fn what_an_alias_stands_for_is_not_edited() {
    let text = "a: &r {k: v, l: [x]}\nb: *r\n";
    let root = parse("f", text).unwrap();
    let b = root.get("b").unwrap();
    assert_eq!(b.get("k").unwrap().scalar(), Some("v"));
    let mut edits = Edits::new("f", text, Syntax::Yaml);
    let error = set(&mut edits, b, "k", &str("w")).unwrap_err();
    assert!(error.message.contains("in place"), "{error}");
    let error = edits.push_item(b.get("l").unwrap(), "l", "y").unwrap_err();
    assert!(error.message.contains("alias"), "{error}");
    let error = edits.remove(b, "b", "k").unwrap_err();
    assert!(error.message.contains("alias"), "{error}");
}
