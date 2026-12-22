//! Parameter conversion (Python -> Cypher): rich temporal/point params,
//! cycles and depth caps, UUID/bytes/tuple params, DB-API errors.

use super::*;
use crate::temporal_values::date_to_py;
use pyo3::exceptions::PyUnicodeEncodeError;

#[test]
fn test_datetime_param_naive_is_localdatetime() {
    with_py(|py| {
        let dtmod = py.import("datetime").unwrap();
        let dt = dtmod
            .call_method1("datetime", (2024, 3, 14, 12, 30, 45))
            .unwrap();
        let cv = py_to_cypher_value(&dt).unwrap();
        assert!(
            matches!(cv, CypherValue::LocalDateTime(_)),
            "expected LocalDateTime, got {}",
            cv.type_name()
        );
    });
}

#[test]
fn test_date_param_roundtrips() {
    with_py(|py| {
        let dtmod = py.import("datetime").unwrap();
        let d = dtmod.call_method1("date", (2024, 3, 14)).unwrap();
        let cv = py_to_cypher_value(&d).unwrap();
        let back = date_to_py(py, &expect_date(cv)).unwrap();
        assert!(back.bind(py).eq(&d).unwrap());
    });
}

#[test]
fn test_point_param_roundtrips() {
    with_py(|py| {
        let pt = Py::new(
            py,
            Point {
                srid: 4326,
                x: -73.98,
                y: 40.75,
                z: None,
                crs: relate_model::wire::crs_name(4326).to_string(),
            },
        )
        .unwrap();
        let bound = pt.bind(py).clone().into_any();
        let cv = py_to_cypher_value(&bound).unwrap();
        let p = expect_point(cv);
        assert_eq!(p.srid, 4326);
        assert_eq!(p.x, -73.98);
        assert_eq!(p.y, 40.75);
    });
}

#[test]
fn test_unknown_param_type_raises() {
    with_py(|py| {
        // A set is not convertible.
        let obj = py.eval(c"{1, 2, 3}", None, None).unwrap();
        let err = py_to_cypher_value(&obj).unwrap_err();
        assert!(err.is_instance_of::<PyTypeError>(py));
    });
}

#[test]
fn test_cyclic_list_param_raises() {
    with_py(|py| {
        // a = []; a.append(a)
        let list = PyList::empty(py);
        list.append(list.clone()).unwrap();
        let obj = list.into_any();
        let err = py_to_cypher_value(&obj).unwrap_err();
        assert!(err.is_instance_of::<PyValueError>(py));
        assert!(
            err.to_string().to_lowercase().contains("cycle"),
            "expected cycle in message, got: {err}"
        );
    });
}

#[test]
fn test_cyclic_dict_param_raises() {
    with_py(|py| {
        // d = {}; d["self"] = d
        let dict = PyDict::new(py);
        dict.set_item("self", dict.clone()).unwrap();
        let obj = dict.into_any();
        let err = py_to_cypher_value(&obj).unwrap_err();
        assert!(err.is_instance_of::<PyValueError>(py));
        assert!(
            err.to_string().to_lowercase().contains("cycle"),
            "expected cycle in message, got: {err}"
        );
    });
}

#[test]
fn test_over_deep_nesting_raises() {
    with_py(|py| {
        // Build far more than `PY_VALUE_DEPTH_CAP` nested single-item lists.
        let mut current = PyList::empty(py).into_any();
        for _ in 0..(PY_VALUE_DEPTH_CAP + 64) {
            let outer = PyList::empty(py);
            outer.append(current.clone()).unwrap();
            current = outer.into_any();
        }
        let err = py_to_cypher_value(&current).unwrap_err();
        assert!(err.is_instance_of::<PyValueError>(py));
        assert!(
            err.to_string().contains("depth"),
            "expected depth in message, got: {err}"
        );
    });
}

#[test]
fn test_shared_substructure_is_not_a_cycle() {
    with_py(|py| {
        // The same list referenced twice is a DAG, not a cycle: it must
        // still convert, since the shared node is only on the path once.
        let shared = PyList::new(py, [1, 2, 3]).unwrap();
        let outer = PyList::empty(py);
        outer.append(shared.clone()).unwrap();
        outer.append(shared.clone()).unwrap();
        let obj = outer.into_any();
        assert_eq!(expect_list(py_to_cypher_value(&obj).unwrap()).len(), 2);
    });
}

#[test]
fn temporal_and_point_parameters_remain_rich() {
    with_py(|py| {
        let dtmod = py.import("datetime").unwrap();
        let date = dtmod.call_method1("date", (2024, 3, 14)).unwrap();
        assert!(matches!(
            py_to_cypher_value(&date).unwrap(),
            CypherValue::Date(_)
        ));

        let point = Py::new(py, Point::new(4326, -73.98, 40.75, None)).unwrap();
        assert!(matches!(
            py_to_cypher_value(&point.into_bound(py).into_any()).unwrap(),
            CypherValue::Point(_)
        ));
    });
}

// ============================================================
// ADR-0219: UUID / bytes / tuple params, explicit-only points,
// ordered maps, DB-API-worded parameter errors
// ============================================================

#[test]
fn test_uuid_param_binds_the_uuid_kind() {
    with_py(|py| {
        let uuid_mod = py.import("uuid").unwrap();
        let u = uuid_mod
            .call_method1("UUID", ("12345678-1234-5678-9abc-def012345678",))
            .unwrap();
        let cv = py_to_cypher_value(&u).unwrap();
        assert_eq!(
            cv,
            CypherValue::Uuid(
                relate_model::uuid::uuid_parse("12345678-1234-5678-9abc-def012345678").unwrap()
            )
        );
        // Both hex cases bind the same 128-bit value (ADR-0747).
        let u2 = uuid_mod
            .call_method1("UUID", ("12345678-1234-5678-9ABC-DEF012345678",))
            .unwrap();
        assert_eq!(py_to_cypher_value(&u2).unwrap(), cv);
    });
}

#[test]
fn test_bytes_param_becomes_the_byte_array() {
    with_py(|py| {
        let obj = PyBytes::new(py, b"\x00\x01\xff").as_any().clone();
        assert_eq!(
            py_to_cypher_value(&obj).unwrap(),
            CypherValue::Bytes(vec![0, 1, 255].into())
        );
        // An empty payload converts too.
        let empty = PyBytes::new(py, b"").as_any().clone();
        assert_eq!(
            py_to_cypher_value(&empty).unwrap(),
            CypherValue::Bytes(Vec::new().into())
        );
    });
}

#[test]
fn test_bytearray_param_becomes_the_byte_array() {
    with_py(|py| {
        let obj = py.eval(c"bytearray(b'AB')", None, None).unwrap();
        assert_eq!(
            py_to_cypher_value(&obj).unwrap(),
            CypherValue::Bytes(vec![65, 66].into())
        );
    });
}

#[test]
fn test_tuple_param_becomes_list() {
    with_py(|py| {
        let obj = py.eval(c"(1, 'two', 3.5, (4, 5))", None, None).unwrap();
        let mut items = expect_list(py_to_cypher_value(&obj).unwrap());
        assert_eq!(items[0], CypherValue::Int(1));
        assert_eq!(items[1], CypherValue::Str("two".to_string()));
        assert_eq!(items[2], CypherValue::Float(3.5));
        let inner = expect_list(items.swap_remove(3));
        assert_eq!(inner, vec![CypherValue::Int(4), CypherValue::Int(5)]);
    });
}

#[test]
fn test_cyclic_tuple_param_raises() {
    with_py(|py| {
        // t = ([],); t[0].append(t)
        let obj = PyTuple::new(py, [PyList::empty(py)]).unwrap().into_any();
        obj.get_item(0)
            .unwrap()
            .call_method1("append", (&obj,))
            .unwrap();
        let err = py_to_cypher_value(&obj).unwrap_err();
        assert!(err.is_instance_of::<PyValueError>(py));
        assert!(
            err.to_string().to_lowercase().contains("cycle"),
            "expected cycle in message, got: {err}"
        );
    });
}

#[test]
fn test_srid_dict_stays_a_map() {
    with_py(|py| {
        for text in [
            c"{'srid': 4326, 'x': 1.0, 'y': 2.0}",
            c"{'srid': 4326, 'longitude': -73.98, 'latitude': 40.75}",
            c"{'srid': 9157, 'x': 1.0, 'y': 2.0, 'z': 3.0}",
        ] {
            let obj = py.eval(text, None, None).unwrap();
            let map = expect_map(py_to_cypher_value(&obj).unwrap());
            assert!(map.contains_key("srid"), "map lost its srid key");
        }
    });
}

#[test]
fn test_non_dict_params_error_is_dbapi_worded() {
    with_py(|py| {
        let list = PyList::empty(py).into_any();
        let err = py_params_to_cypher(&list).unwrap_err();
        assert!(err.is_instance_of::<PyTypeError>(py));
        let msg = err.to_string();
        assert!(
            msg.contains("parameters must be a dict"),
            "unexpected message: {msg}"
        );
        assert!(msg.contains("'list'"), "message must name the type: {msg}");
    });
}

#[test]
fn test_non_string_param_key_error_is_dbapi_worded() {
    with_py(|py| {
        let dict = PyDict::new(py);
        dict.set_item(42, 1).unwrap();
        let err = py_params_to_cypher(dict.as_any()).unwrap_err();
        assert!(err.is_instance_of::<PyTypeError>(py));
        let msg = err.to_string();
        assert!(
            msg.contains("keys must be strings"),
            "unexpected message: {msg}"
        );
        assert!(msg.contains("'int'"), "message must name the type: {msg}");

        // Same wording inside a nested map parameter value.
        let inner = PyDict::new(py);
        inner.set_item(1.5, "v").unwrap();
        let err = py_to_cypher_value(inner.as_any()).unwrap_err();
        assert!(err.is_instance_of::<PyTypeError>(py));
        assert!(
            err.to_string().contains("keys must be strings"),
            "unexpected message: {err}"
        );
    });
}

#[test]
fn test_lone_surrogate_str_param_raises_unicode_encode_error() {
    with_py(|py| {
        for expr in [c"'a\\udcffb'", c"'a\\ud800b'", c"'\\udc00\\ud800'"] {
            let bad = py.eval(expr, None, None).unwrap();

            let err = py_to_cypher_value(&bad).unwrap_err();
            assert!(
                err.is_instance_of::<PyUnicodeEncodeError>(py),
                "value expected UnicodeEncodeError, got: {err}"
            );

            let map = PyDict::new(py);
            map.set_item(&bad, 1).unwrap();
            let err = py_to_cypher_value(map.as_any()).unwrap_err();
            assert!(
                err.is_instance_of::<PyUnicodeEncodeError>(py),
                "map key expected UnicodeEncodeError, got: {err}"
            );

            let params = PyDict::new(py);
            params.set_item(&bad, 1).unwrap();
            let err = py_params_to_cypher(params.as_any()).unwrap_err();
            assert!(
                err.is_instance_of::<PyUnicodeEncodeError>(py),
                "param key expected UnicodeEncodeError, got: {err}"
            );

            let list = PyList::new(py, [&bad]).unwrap();
            let err = py_to_cypher_value(list.as_any()).unwrap_err();
            assert!(
                err.is_instance_of::<PyUnicodeEncodeError>(py),
                "list item expected UnicodeEncodeError, got: {err}"
            );
        }
    });
}

#[test]
fn test_py_params_to_values_scalars_and_fallbacks() {
    with_py(|py| {
        let dict = PyDict::new(py);
        dict.set_item("none_val", py.None()).unwrap();
        dict.set_item("bool_val", true).unwrap();
        dict.set_item("int_val", 42i64).unwrap();
        dict.set_item("float_val", 2.5f64).unwrap();
        dict.set_item("str_val", "hello").unwrap();
        dict.set_item("bytes_val", PyBytes::new(py, b"xyz"))
            .unwrap();
        dict.set_item("list_val", PyList::new(py, [1, 2, 3]).unwrap())
            .unwrap();

        let values = py_params_to_values(dict.as_any()).unwrap();
        assert_eq!(values.get("none_val"), Some(&relate::Value::Null));
        assert_eq!(values.get("bool_val"), Some(&relate::Value::Bool(true)));
        assert_eq!(values.get("int_val"), Some(&relate::Value::Int(42)));
        assert_eq!(values.get("float_val"), Some(&relate::Value::Float(2.5)));
        assert_eq!(
            values.get("str_val"),
            Some(&relate::Value::String("hello".into()))
        );
        assert_eq!(
            values.get("bytes_val"),
            Some(&relate::Value::Bytes(b"xyz".as_slice().into()))
        );
        assert!(matches!(
            values.get("list_val"),
            Some(relate::Value::List(_))
        ));

        // Integer overflow raises OverflowError
        let big = PyDict::new(py);
        big.set_item("toobig", py.eval(c"2**63", None, None).unwrap())
            .unwrap();
        let err = py_params_to_values(big.as_any()).unwrap_err();
        assert!(err.is_instance_of::<PyOverflowError>(py));

        // Non-dict raises TypeError
        let list = PyList::empty(py).into_any();
        let err = py_params_to_values(&list).unwrap_err();
        assert!(err.is_instance_of::<PyTypeError>(py));

        // Non-string key raises TypeError
        let bad_key = PyDict::new(py);
        bad_key.set_item(123, "v").unwrap();
        let err = py_params_to_values(bad_key.as_any()).unwrap_err();
        assert!(err.is_instance_of::<PyTypeError>(py));
    });
}
