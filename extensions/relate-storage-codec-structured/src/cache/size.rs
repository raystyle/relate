use std::mem::size_of;
use std::ops::Range;

use relate_model::value::Coord2D;
use relate_model::{CypherValue, GeometryValue, VectorCoords};

use crate::csv::{Csv, Field, Record};
use crate::declared::Raw;
use crate::keys::KeyValue;
use crate::lines::Line;
use crate::path::Seg;
use crate::rows::{
    CachedCsvLayout, CachedElement, CachedFile, CachedKind, CachedTable, Cells, Props,
};
use crate::table::{Column, RecordField, TextCol};

pub(super) fn cached_file(file: &CachedFile) -> usize {
    size_of::<CachedFile>()
        + file.path.len()
        + file.text.len()
        + line_index_bytes(&file.text)
        + file.tables.iter().map(cached_table).sum::<usize>()
}

fn line_index_bytes(text: &str) -> usize {
    text.bytes().filter(|&b| b == b'\n').count() * size_of::<usize>()
}

fn cached_table(table: &CachedTable) -> usize {
    size_of::<CachedTable>()
        + cached_kind(&table.kind)
        + table.cells.iter().map(cells_bytes).sum::<usize>()
        + table.elements.iter().map(cached_element).sum::<usize>()
}

fn cached_kind(kind: &CachedKind) -> usize {
    match kind {
        CachedKind::Csv(layout) => csv_layout(layout),
        CachedKind::Lines { lines, .. } => lines.iter().map(line_bytes).sum(),
        CachedKind::Doc { segs, .. } => segs
            .iter()
            .map(|row| size_of::<Vec<Seg>>() + row.iter().map(seg_bytes).sum::<usize>())
            .sum(),
    }
}

fn csv_layout(layout: &CachedCsvLayout) -> usize {
    layout
        .columns
        .iter()
        .map(|col| size_of::<Column<TextCol<RecordField>>>() + col.name.len())
        .sum::<usize>()
        + csv_bytes(layout.csv())
}

fn csv_bytes(csv: &Csv) -> usize {
    match csv {
        Csv::Empty => size_of::<Csv>(),
        Csv::Table { header, records } => {
            size_of::<Csv>()
                + record_bytes(header)
                + records.iter().map(record_bytes).sum::<usize>()
        }
    }
}

fn record_bytes(record: &Record) -> usize {
    size_of::<Record>()
        + record.fields.len() * size_of::<Field>()
        + record.fields.iter().map(|f| f.value.len()).sum::<usize>()
}

fn line_bytes(line: &Line) -> usize {
    size_of::<Line>() + line.holes.len() * size_of::<Range<usize>>()
}

fn seg_bytes(seg: &Seg) -> usize {
    size_of::<Seg>()
        + match seg {
            Seg::Member(name) => name.len(),
            Seg::Item(_) => 0,
        }
}

fn cells_bytes(row: &Cells) -> usize {
    size_of::<Cells>()
        + row.len() * size_of::<Option<Raw>>()
        + row.iter().flatten().map(raw_bytes).sum::<usize>()
}

fn raw_bytes(raw: &Raw) -> usize {
    match raw {
        Raw::Text(s) => s.len(),
        Raw::Value(v) => cypher_value_bytes(v),
    }
}

fn cached_element(elem: &CachedElement) -> usize {
    size_of::<CachedElement>()
        + elem.key.len()
        + elem.values.iter().map(key_value_bytes).sum::<usize>()
        + props_bytes(&elem.props)
}

fn key_value_bytes(value: &KeyValue) -> usize {
    size_of::<KeyValue>()
        + match value {
            KeyValue::Str(s) => s.len(),
            KeyValue::Int(_) => 0,
        }
}

fn props_bytes(props: &Props) -> usize {
    props
        .iter()
        .map(|(k, v)| size_of::<String>() + k.len() + cypher_value_bytes(v))
        .sum()
}

fn cypher_value_bytes(value: &CypherValue) -> usize {
    let heap = match value {
        CypherValue::Null
        | CypherValue::Bool(_)
        | CypherValue::Int(_)
        | CypherValue::Float(_)
        | CypherValue::Uuid(_)
        | CypherValue::Date(_)
        | CypherValue::Time(_, _)
        | CypherValue::LocalDateTime(_)
        | CypherValue::Duration(_)
        | CypherValue::Point(_) => 0,
        CypherValue::Str(s) => s.len(),
        CypherValue::Bytes(bytes) => bytes.len(),
        CypherValue::List(items) => items.iter().map(cypher_value_bytes).sum(),
        CypherValue::Map(map) => props_bytes(map),
        CypherValue::Node {
            labels, properties, ..
        } => {
            labels
                .iter()
                .map(|l| size_of::<String>() + l.len())
                .sum::<usize>()
                + props_bytes(properties)
        }
        CypherValue::Relationship {
            rel_type,
            properties,
            ..
        } => rel_type.len() + props_bytes(properties),
        CypherValue::Path {
            nodes,
            relationships,
        } => {
            nodes.iter().map(cypher_value_bytes).sum::<usize>()
                + relationships.iter().map(cypher_value_bytes).sum::<usize>()
        }
        CypherValue::DateTime(_, tz) => tz.as_ref().map_or(0, String::len),
        CypherValue::Geometry(geom) => geometry_bytes(geom),
        CypherValue::Vector { coords, .. } => vector_coords_bytes(coords),
    };
    size_of::<CypherValue>() + heap
}

fn geometry_bytes(geom: &GeometryValue) -> usize {
    match geom {
        GeometryValue::LineString { coordinates, .. } => coordinates.len() * size_of::<Coord2D>(),
        GeometryValue::Polygon { rings, .. } => rings
            .iter()
            .map(|r| size_of::<Vec<Coord2D>>() + r.len() * size_of::<Coord2D>())
            .sum(),
        GeometryValue::MultiPoint { points, .. } => points.len() * size_of::<Coord2D>(),
        GeometryValue::MultiLineString { lines, .. } => lines
            .iter()
            .map(|l| size_of::<Vec<Coord2D>>() + l.len() * size_of::<Coord2D>())
            .sum(),
        GeometryValue::MultiPolygon { polygons, .. } => polygons
            .iter()
            .map(|p| {
                size_of::<Vec<Vec<Coord2D>>>()
                    + p.iter()
                        .map(|r| size_of::<Vec<Coord2D>>() + r.len() * size_of::<Coord2D>())
                        .sum::<usize>()
            })
            .sum(),
        GeometryValue::GeometryCollection { geometries, .. } => geometries
            .iter()
            .map(|g| size_of::<GeometryValue>() + geometry_bytes(g))
            .sum(),
    }
}

fn vector_coords_bytes(coords: &VectorCoords) -> usize {
    match coords {
        VectorCoords::F32(xs) => xs.len() * size_of::<f32>(),
        VectorCoords::F64(xs) => xs.len() * size_of::<f64>(),
        VectorCoords::Int(xs) => xs.len() * size_of::<i64>(),
        VectorCoords::F16(xs) | VectorCoords::Bf16(xs) => xs.len() * size_of::<u16>(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use indexmap::IndexMap;

    use super::*;

    #[test]
    fn cypher_value_bytes_accounts_for_bytes_and_map_payloads() {
        let scalar = cypher_value_bytes(&CypherValue::Int(42));
        assert_eq!(scalar, size_of::<CypherValue>());

        let bytes = CypherValue::Bytes(Arc::from(vec![0u8; 64]));
        assert_eq!(cypher_value_bytes(&bytes), size_of::<CypherValue>() + 64);

        let mut map = IndexMap::new();
        map.insert("payload".to_string(), CypherValue::Str("abcdef".into()));
        let map_val = CypherValue::Map(map);
        assert_eq!(
            cypher_value_bytes(&map_val),
            size_of::<CypherValue>()
                + size_of::<String>()
                + "payload".len()
                + size_of::<CypherValue>()
                + "abcdef".len()
        );
    }

    #[test]
    fn line_index_bytes_counts_newlines_deterministically() {
        assert_eq!(line_index_bytes(""), 0);
        assert_eq!(line_index_bytes("no newline"), 0);
        assert_eq!(line_index_bytes("a\nb\nc\n"), 3 * size_of::<usize>());
    }
}
