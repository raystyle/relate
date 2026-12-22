use std::collections::HashMap;
use std::sync::Arc;

use arrow::array::ArrayRef;
use arrow::buffer::NullBuffer;
use arrow::error::ArrowError;
use arrow_array::builder::{Int64Builder, ListBuilder, StringBuilder};
use arrow_array::types::{
    ArrowPrimitiveType, Date32Type, Float64Type, Int64Type, IntervalMonthDayNano,
    Time64NanosecondType, TimestampNanosecondType,
};
use arrow_array::{
    Array, BinaryArray, BooleanArray, IntervalMonthDayNanoArray, PrimitiveArray, StringArray,
    StructArray, TimestampNanosecondArray,
};
use arrow_schema::{Field, Fields};
use chrono::{NaiveDate, Timelike};
use indexmap::IndexMap;
use relate_model::canonical_key::eq_i64_f64;
use relate_model::serde_value::format_numeric_offset;
use relate_model::CypherValue;

use crate::geo_encoding::native_spatial_cell;
use crate::schema::PlannedColumn;
use crate::typed_json;

use super::{
    vector, vector_value_type, ColPlan, ENCODING_TYPED_JSON_V1, GEOARROW_EXTENSION_NAME,
    NANOS_PER_SEC, RELATE_ENCODING_KEY, RELATE_SRID_KEY, RELATE_VALUE_TYPE_KEY, VALUE_TYPE_NODE_V1,
    VALUE_TYPE_RELATIONSHIP_V1,
};

pub(super) fn build_column(
    plan: &ColPlan,
    rows: &[IndexMap<String, CypherValue>],
    row_offset: usize,
) -> Result<(ArrayRef, Field), ArrowError> {
    let name = &plan.name;
    match plan.kind {
        PlannedColumn::Null => Ok(plain_col(
            name,
            Arc::new(StringArray::from(vec![None as Option<&str>; rows.len()])),
        )),
        PlannedColumn::Bool => {
            let vals = try_cells(name, rows, row_offset, |v| match v {
                CypherValue::Bool(b) => Ok(*b),
                _ => Err("expected Bool cell".to_string()),
            })?;
            Ok(plain_col(name, Arc::new(BooleanArray::from(vals))))
        }
        PlannedColumn::ExactInt | PlannedColumn::InexactInt => {
            primitive_col::<Int64Type>(name, rows, row_offset, |v| match v {
                CypherValue::Int(i) => Ok(*i),
                _ => Err("expected Int cell".to_string()),
            })
        }
        PlannedColumn::Float => primitive_col::<Float64Type>(name, rows, row_offset, |v| match v {
            CypherValue::Float(f) => Ok(*f),
            CypherValue::Int(i) if eq_i64_f64(*i, *i as f64) => Ok(*i as f64),
            CypherValue::Int(i) => Err(format!("integer {i} loses precision as f64")),
            _ => Err("expected Float or Int cell".to_string()),
        }),
        PlannedColumn::Str => {
            let vals = try_cells(name, rows, row_offset, |v| match v {
                CypherValue::Str(s) => Ok(s.as_str()),
                _ => Err("expected Str cell".to_string()),
            })?;
            Ok(plain_col(name, Arc::new(StringArray::from(vals))))
        }
        PlannedColumn::Date => primitive_col::<Date32Type>(name, rows, row_offset, |v| match v {
            CypherValue::Date(d) => Ok(date_to_epoch_days(*d)),
            _ => Err("expected Date cell".to_string()),
        }),
        PlannedColumn::Time => {
            primitive_col::<Time64NanosecondType>(name, rows, row_offset, |v| match v {
                CypherValue::Time(t, None) => Ok(time_to_nanos(t)),
                _ => Err("expected unzoned Time cell".to_string()),
            })
        }
        PlannedColumn::DateTime(offset) => {
            let vals = try_cells(name, rows, row_offset, |v| match v {
                CypherValue::DateTime(dt, None) => dt.timestamp_nanos_opt().ok_or_else(|| {
                    "DateTime is outside Arrow nanosecond timestamp range".to_string()
                }),
                _ => Err("expected unnamed DateTime cell".to_string()),
            })?;
            let arr =
                TimestampNanosecondArray::from(vals).with_timezone(format_numeric_offset(&offset));
            Ok(plain_col(name, Arc::new(arr)))
        }
        PlannedColumn::LocalDateTime => {
            primitive_col::<TimestampNanosecondType>(name, rows, row_offset, |v| match v {
                CypherValue::LocalDateTime(ndt) => {
                    ndt.and_utc().timestamp_nanos_opt().ok_or_else(|| {
                        "LocalDateTime is outside Arrow nanosecond timestamp range".to_string()
                    })
                }
                _ => Err("expected LocalDateTime cell".to_string()),
            })
        }
        PlannedColumn::Duration => {
            let vals = try_cells(name, rows, row_offset, duration_to_interval)?;
            Ok(plain_col(
                name,
                Arc::new(IntervalMonthDayNanoArray::from_iter(vals)),
            ))
        }
        PlannedColumn::Spatial(srid) => {
            let arr = build_spatial_array(name, rows, row_offset)?;
            let srid_str = srid.to_string();
            let crs = format!("{{\"crs\":\"EPSG:{srid}\"}}");
            Ok(marked_col(
                name,
                arr,
                &[
                    ("ARROW:extension:name", GEOARROW_EXTENSION_NAME),
                    (RELATE_SRID_KEY, srid_str.as_str()),
                    ("ARROW:extension:metadata", crs.as_str()),
                ],
            ))
        }
        PlannedColumn::Vector { coord, dim } => {
            let arr = vector::build_vector_array(name, coord, dim, rows, row_offset)?;
            let marker = vector_value_type(coord);
            Ok(marked_col(
                name,
                arr,
                &[(RELATE_VALUE_TYPE_KEY, marker.as_str())],
            ))
        }
        PlannedColumn::Node => {
            let arr = build_node_array(name, rows, row_offset)?;
            Ok(marked_col(
                name,
                arr,
                &[(RELATE_VALUE_TYPE_KEY, VALUE_TYPE_NODE_V1)],
            ))
        }
        PlannedColumn::Relationship => {
            let arr = build_relationship_array(name, rows, row_offset)?;
            Ok(marked_col(
                name,
                arr,
                &[(RELATE_VALUE_TYPE_KEY, VALUE_TYPE_RELATIONSHIP_V1)],
            ))
        }
        PlannedColumn::TypedJson => {
            let vals = try_cells(name, rows, row_offset, |v| {
                typed_json::encode(v).map_err(|e| e.to_string())
            })?;
            Ok(marked_col(
                name,
                Arc::new(StringArray::from(vals)),
                &[(RELATE_ENCODING_KEY, ENCODING_TYPED_JSON_V1)],
            ))
        }
    }
}

fn field_of(name: &str, arr: &ArrayRef, nullable: bool) -> Field {
    Field::new(name, arr.data_type().clone(), nullable)
}

fn plain_col(name: &str, arr: ArrayRef) -> (ArrayRef, Field) {
    let field = field_of(name, &arr, true);
    (arr, field)
}

fn marked_col(name: &str, arr: ArrayRef, metadata: &[(&str, &str)]) -> (ArrayRef, Field) {
    let (arr, field) = plain_col(name, arr);
    let md: HashMap<String, String> = metadata
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    (arr, field.with_metadata(md))
}

fn try_cells<'a, T>(
    name: &str,
    rows: &'a [IndexMap<String, CypherValue>],
    row_offset: usize,
    mut convert: impl FnMut(&'a CypherValue) -> Result<T, String>,
) -> Result<Vec<Option<T>>, ArrowError> {
    rows.iter()
        .enumerate()
        .map(|(row, r)| match r.get(name) {
            None | Some(CypherValue::Null) => Ok(None),
            Some(v) => convert(v)
                .map(Some)
                .map_err(|detail| crate::row_err(name, row_offset, row, detail)),
        })
        .collect()
}

fn primitive_col<T: ArrowPrimitiveType>(
    name: &str,
    rows: &[IndexMap<String, CypherValue>],
    row_offset: usize,
    convert: impl FnMut(&CypherValue) -> Result<T::Native, String>,
) -> Result<(ArrayRef, Field), ArrowError> {
    let vals = try_cells(name, rows, row_offset, convert)?;
    Ok(plain_col(
        name,
        Arc::new(PrimitiveArray::<T>::from_iter(vals)),
    ))
}

fn duration_to_interval(v: &CypherValue) -> Result<IntervalMonthDayNano, String> {
    let CypherValue::Duration(d) = v else {
        return Err("expected Duration cell".to_string());
    };
    let months = i32::try_from(d.months)
        .map_err(|_| format!("duration months {} exceed Arrow i32 range", d.months))?;
    let days = i32::try_from(d.days)
        .map_err(|_| format!("duration days {} exceed Arrow i32 range", d.days))?;
    let nanos = d
        .seconds
        .checked_mul(NANOS_PER_SEC)
        .and_then(|s| s.checked_add(d.nanoseconds))
        .ok_or_else(|| "duration nanoseconds exceed Arrow i64 range".to_string())?;
    Ok(IntervalMonthDayNano::new(months, days, nanos))
}

fn date_to_epoch_days(d: NaiveDate) -> i32 {
    let epoch = NaiveDate::from_ymd_opt(1970, 1, 1).unwrap();
    d.signed_duration_since(epoch).num_days() as i32
}

fn time_to_nanos(t: &chrono::NaiveTime) -> i64 {
    t.num_seconds_from_midnight() as i64 * NANOS_PER_SEC + t.nanosecond() as i64
}

fn build_spatial_array(
    name: &str,
    rows: &[IndexMap<String, CypherValue>],
    row_offset: usize,
) -> Result<ArrayRef, ArrowError> {
    let vals = try_cells(name, rows, row_offset, |v| {
        native_spatial_cell(v)
            .map(|cell| cell.to_wkb())
            .map_err(str::to_owned)
    })?;
    Ok(Arc::new(BinaryArray::from_iter(vals)))
}

fn build_graph_struct<'a, E>(
    name: &str,
    rows: &'a [IndexMap<String, CypherValue>],
    row_offset: usize,
    mut extract: impl FnMut(
        &'a CypherValue,
    ) -> Result<(i64, &'a IndexMap<String, CypherValue>, E), String>,
    mut build_middle: impl FnMut(&[Option<E>]) -> Vec<(Field, ArrayRef)>,
) -> Result<ArrayRef, ArrowError> {
    let entries = try_cells(name, rows, row_offset, |v| {
        let (id, properties, extra) = extract(v)?;
        let encoded =
            typed_json::encode_props(properties).map_err(|e| format!("properties: {e}"))?;
        Ok((id, encoded, extra))
    })?;

    let mut id_b = Int64Builder::new();
    let mut prop_b = StringBuilder::new();
    let mut extras = Vec::with_capacity(entries.len());

    for entry in entries {
        match entry {
            Some((id, encoded, extra)) => {
                id_b.append_value(id);
                prop_b.append_value(encoded);
                extras.push(Some(extra));
            }
            None => {
                id_b.append_value(0);
                prop_b.append_null();
                extras.push(None);
            }
        }
    }

    let id_arr = Arc::new(id_b.finish()) as ArrayRef;
    let prop_arr = Arc::new(prop_b.finish()) as ArrayRef;
    let nulls = NullBuffer::from(extras.iter().map(Option::is_some).collect::<Vec<_>>());
    let middle = build_middle(&extras);

    let mut fields = Vec::with_capacity(middle.len() + 2);
    let mut arrays = Vec::with_capacity(middle.len() + 2);
    fields.push(Arc::new(field_of("id", &id_arr, false)));
    arrays.push(id_arr);
    for (field, arr) in middle {
        fields.push(Arc::new(field));
        arrays.push(arr);
    }
    fields.push(Arc::new(field_of("properties", &prop_arr, true)));
    arrays.push(prop_arr);

    Ok(Arc::new(StructArray::new(
        Fields::from(fields),
        arrays,
        Some(nulls),
    )))
}

fn build_node_array(
    name: &str,
    rows: &[IndexMap<String, CypherValue>],
    row_offset: usize,
) -> Result<ArrayRef, ArrowError> {
    build_graph_struct(
        name,
        rows,
        row_offset,
        |v| match v {
            CypherValue::Node {
                id,
                labels,
                properties,
            } => Ok((*id, properties, labels.as_slice())),
            _ => Err("expected Node cell".to_string()),
        },
        |extras| {
            let mut label_b = ListBuilder::new(StringBuilder::new());
            for labels in extras {
                match labels {
                    Some(labels) => {
                        for label in *labels {
                            label_b.values().append_value(label);
                        }
                        label_b.append(true);
                    }
                    None => label_b.append(false),
                }
            }
            let arr = Arc::new(label_b.finish()) as ArrayRef;
            vec![(field_of("labels", &arr, true), arr)]
        },
    )
}

fn build_relationship_array(
    name: &str,
    rows: &[IndexMap<String, CypherValue>],
    row_offset: usize,
) -> Result<ArrayRef, ArrowError> {
    build_graph_struct(
        name,
        rows,
        row_offset,
        |v| match v {
            CypherValue::Relationship {
                id,
                start_id,
                end_id,
                rel_type,
                properties,
            } => Ok((*id, properties, (rel_type.as_str(), *start_id, *end_id))),
            _ => Err("expected Relationship cell".to_string()),
        },
        |extras| {
            let mut type_b = StringBuilder::new();
            let mut start_b = Int64Builder::new();
            let mut end_b = Int64Builder::new();
            for entry in extras {
                match entry {
                    Some((rel_type, start_id, end_id)) => {
                        type_b.append_value(rel_type);
                        start_b.append_value(*start_id);
                        end_b.append_value(*end_id);
                    }
                    None => {
                        type_b.append_null();
                        start_b.append_value(0);
                        end_b.append_value(0);
                    }
                }
            }
            let type_arr = Arc::new(type_b.finish()) as ArrayRef;
            let start_arr = Arc::new(start_b.finish()) as ArrayRef;
            let end_arr = Arc::new(end_b.finish()) as ArrayRef;
            vec![
                (field_of("type", &type_arr, true), type_arr),
                (field_of("start_node", &start_arr, false), start_arr),
                (field_of("end_node", &end_arr, false), end_arr),
            ]
        },
    )
}
