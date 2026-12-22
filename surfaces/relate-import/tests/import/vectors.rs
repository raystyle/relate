//! `relate import` — vectors.

use relate::{Database, Value};
use relate_import::{run, ImportError};

use crate::support::*;

#[test]
fn csv_vector_columns_import_as_vector_values_of_the_declared_type() {
    let dir = tempfile::tempdir().unwrap();
    let f = write(
        dir.path(),
        "v.csv",
        "id:ID(V),\"emb:vector{coordinateType:float,dimensions:3}\",\"small:vector{coordinateType:byte,dimensions:2}\"\n\
         1,0.5;0.25;1.0,1;-2\n\
         2,,3;4\n",
    );
    let db_path = dir.path().join("store");
    run(&opts(&db_path, &[format!("V={f}")], &[])).unwrap();
    let db = Database::open(db_path.to_str().unwrap()).unwrap();
    assert_eq!(
        count(
            &db,
            "MATCH (v:V {id: 1}) RETURN vector_dimension_count(v.emb)"
        ),
        3
    );
    assert_eq!(
        count(
            &db,
            "MATCH (v:V {id: 2}) RETURN vector_dimension_count(v.small)"
        ),
        2
    );
    // a null cell is an absent property
    assert_eq!(
        count(
            &db,
            "MATCH (v:V {id: 2}) WHERE v.emb IS NULL RETURN count(v)"
        ),
        1
    );
    // the coordinate type is the declared one
    assert_eq!(
        count(
            &db,
            "MATCH (v:V {id: 1}) WHERE valueType(v.emb) STARTS WITH 'VECTOR<FLOAT32' RETURN count(v)"
        ),
        1
    );
}

/// `coordinateType` omitted stores the vector under the undeclared default
/// (FLOAT16, ADR-0772/0821): two bytes per coordinate, each coordinate
/// rounded to the nearest binary16. `0.1` is the rounding probe.
#[test]
fn an_omitted_coordinate_type_imports_the_undeclared_default_kind() {
    let dir = tempfile::tempdir().unwrap();
    let f = write(
        dir.path(),
        "v.csv",
        "id:ID(V),\"emb:vector{dimensions:3}\"\n\
         1,0.5;0.1;1.0\n",
    );
    let db_path = dir.path().join("store");
    run(&opts(&db_path, &[format!("V={f}")], &[])).unwrap();
    let db = Database::open(db_path.to_str().unwrap()).unwrap();
    assert_eq!(
        count(
            &db,
            "MATCH (v:V {id: 1}) WHERE valueType(v.emb) STARTS WITH 'VECTOR<FLOAT16' RETURN count(v)"
        ),
        1
    );
    // The stored coordinates are the rounded ones, not the input text.
    let Value::Vector { coords, .. } = scalar(&db, "MATCH (v:V {id: 1}) RETURN v.emb") else {
        panic!("the property is not a vector");
    };
    assert_eq!(coords.to_f64_vec(), vec![0.5, 0.0999755859375, 1.0]);
}

/// The default kind's range rule is the typed rejected row, not a clamp and
/// not a silent widening.
#[test]
fn an_omitted_coordinate_type_refuses_a_coordinate_outside_the_default_range() {
    let dir = tempfile::tempdir().unwrap();
    let f = write(
        dir.path(),
        "v.csv",
        "id:ID(V),\"emb:vector{dimensions:2}\"\n1,1;70000\n",
    );
    let err = run(&opts(&dir.path().join("store"), &[format!("V={f}")], &[])).unwrap_err();
    assert!(
        matches!(&err, ImportError::Validation { message, .. } if message.contains("outside")),
        "{err:?}"
    );
}

/// An integer coordinate the `f64` form cannot denote exactly is refused
/// instead of stored shifted: `2^53 + 1` widens to `2^53` in an `f64`, while
/// `2^53` itself is exact and imports.
#[test]
fn an_integer_coordinate_past_the_f64_exact_range_is_a_rejected_row() {
    let dir = tempfile::tempdir().unwrap();
    let exact = write(
        dir.path(),
        "exact.csv",
        "id:ID(V),\"emb:vector{coordinateType:double,dimensions:2}\"\n\
         1,0.5;9007199254740992\n",
    );
    let db_path = dir.path().join("store");
    run(&opts(&db_path, &[format!("V={exact}")], &[])).unwrap();
    let db = Database::open(db_path.to_str().unwrap()).unwrap();
    let Value::Vector { coords, .. } = scalar(&db, "MATCH (v:V {id: 1}) RETURN v.emb") else {
        panic!("the property is not a vector");
    };
    assert_eq!(coords.to_f64_vec(), vec![0.5, 9_007_199_254_740_992.0]);

    let shifted = write(
        dir.path(),
        "shifted.csv",
        "id:ID(V),\"emb:vector{coordinateType:double,dimensions:2}\"\n\
         1,0.5;9007199254740993\n",
    );
    let err = run(&opts(
        &dir.path().join("store2"),
        &[format!("V={shifted}")],
        &[],
    ))
    .unwrap_err();
    assert!(
        matches!(&err, ImportError::Validation { message, .. } if message.contains("outside the coordinate type's range")),
        "{err:?}"
    );
}

#[test]
fn a_vector_of_the_wrong_length_or_out_of_range_is_a_rejected_row() {
    let dir = tempfile::tempdir().unwrap();
    for (n, header, row, needle) in [
        (
            "len",
            "emb:vector{coordinateType:float,dimensions:3}",
            "1;2",
            "declares 3",
        ),
        (
            "range",
            "emb:vector{coordinateType:byte,dimensions:2}",
            "1;300",
            "outside",
        ),
        (
            "text",
            "emb:vector{coordinateType:float,dimensions:2}",
            "1;x",
            "not a number",
        ),
    ] {
        let f = write(
            dir.path(),
            &format!("{n}.csv"),
            &format!("id:ID(V),\"{header}\"\n1,{row}\n"),
        );
        let err = run(&opts(&dir.path().join(n), &[format!("V={f}")], &[])).unwrap_err();
        assert!(
            matches!(&err, ImportError::Validation { message, .. } if message.contains(needle)),
            "{n}: {err:?}"
        );
    }
}

#[test]
fn a_malformed_vector_header_names_its_fix() {
    let dir = tempfile::tempdir().unwrap();
    for (n, header, needle) in [
        (
            "dim",
            "emb:vector{coordinateType:float,dimensions:5000}",
            "dimensions must be",
        ),
        ("key", "emb:vector{coordinateType:int}", "needs dimensions"),
        (
            "kind",
            "emb:vector{coordinateType:half,dimensions:3}",
            "not a vector coordinate type",
        ),
    ] {
        let f = write(
            dir.path(),
            &format!("{n}.csv"),
            &format!("id:ID(V),\"{header}\"\n1,1;2;3\n"),
        );
        let err = run(&opts(&dir.path().join(n), &[format!("V={f}")], &[])).unwrap_err();
        assert!(
            matches!(&err, ImportError::Validation { message, .. } if message.contains(needle)),
            "{n}: {err:?}"
        );
    }
}

#[test]
fn parquet_list_columns_import_as_vectors_when_declared() {
    use arrow_array::builder::{FixedSizeListBuilder, Float32Builder, Float64Builder, ListBuilder};
    use arrow_array::{ArrayRef, Int64Array};
    use std::sync::Arc;
    let dir = tempfile::tempdir().unwrap();
    let mut list = ListBuilder::new(Float64Builder::new());
    list.values().append_slice(&[0.5, 0.25]);
    list.append(true);
    list.append(false);
    let mut fixed = FixedSizeListBuilder::new(Float32Builder::new(), 2);
    fixed.values().append_slice(&[1.0, 2.0]);
    fixed.append(true);
    fixed.values().append_slice(&[3.0, 4.0]);
    fixed.append(true);
    let path = dir.path().join("e.parquet");
    write_parquet(
        &path,
        vec![
            ("Id", Arc::new(Int64Array::from(vec![1, 2])) as ArrayRef),
            ("Emb", Arc::new(list.finish()) as ArrayRef),
            ("Fix", Arc::new(fixed.finish()) as ArrayRef),
        ],
    );
    let file = path.to_string_lossy();
    let db_path = dir.path().join("store");
    run(&opts(
        &db_path,
        &[format!(
            "E={{id:ID(E)=Id; \"emb:vector{{coordinateType:double,dimensions:2}}\"=Emb; \"fix:vector{{coordinateType:float,dimensions:2}}\"=Fix}},{file}"
        )],
        &[],
    ))
    .unwrap();
    let db = Database::open(db_path.to_str().unwrap()).unwrap();
    assert_eq!(
        count(
            &db,
            "MATCH (e:E {id: 1}) RETURN vector_dimension_count(e.emb)"
        ),
        2
    );
    assert_eq!(
        count(
            &db,
            "MATCH (e:E {id: 2}) WHERE e.emb IS NULL RETURN count(e)"
        ),
        1
    );
    assert_eq!(
        count(
            &db,
            "MATCH (e:E {id: 2}) RETURN vector_dimension_count(e.fix)"
        ),
        2
    );
    // an undeclared list column is refused, naming the fix
    let err = run(&opts(
        &dir.path().join("store2"),
        &[format!("E={{id:ID(E)=Id; Emb}},{file}")],
        &[],
    ))
    .unwrap_err();
    assert!(
        matches!(&err, ImportError::Validation { message, .. } if message.contains("declared as vector")),
        "{err:?}"
    );
}
