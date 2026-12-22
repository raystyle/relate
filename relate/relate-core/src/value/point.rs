//! The point vocabulary of the value layer: the component accessor
//! (`p.x`, `p.crs`, …) and the point text shape with its two coordinate
//! renderers — the display form's `float_text` and `toString()`'s Java
//! form (ADR-0759). Extracted from `value/mod.rs` for the file-size rule
//! (the `pretty.rs`/`props.rs` precedent).

use relate_model::point::{is_geographic, point_axis, PointAxis, PointFrame};

use super::{PointValue, Value};
use crate::temporal::lookup;
use crate::Error;

/// One component a point accessor can read: the two pseudo-components
/// and the three axes. Private to this module: the name resolution and
/// the reader are its only users.
#[derive(Clone, Copy)]
enum Component {
    Srid,
    Crs,
    Axis(PointAxis),
}

impl Component {
    /// The pseudo-component spellings, lower-case; the axis spellings come
    /// from the shared axis vocabulary (`POINT_AXES`), so this and
    /// [`point_axis`] together are the one name table.
    const PSEUDO: &'static [(&'static str, Component)] =
        &[("srid", Component::Srid), ("crs", Component::Crs)];

    /// The component `name` (lower-case) spells, or `None` for a key no
    /// component names.
    fn from_name(name: &str) -> Option<Component> {
        lookup(Self::PSEUDO, name).or_else(|| point_axis(name).map(Component::Axis))
    }
}

/// The one reader: `component` of `p` under the spelling `name`, or `None`
/// when this point does not have it — a geographic spelling on a cartesian
/// point, the third axis of a 2D point, or the CRS of a srid/dimensionality
/// pair no CRS names ([`PointValue::frame`]: the value never claims a CRS
/// its text form would not print).
fn read(p: &PointValue, component: Component, name: &str) -> Option<Value> {
    match component {
        Component::Srid => Some(Value::Int(i64::from(p.srid))),
        Component::Crs => match p.frame() {
            PointFrame::Crs(crs) => Some(Value::String(crs.into())),
            PointFrame::Srid(_) => None,
        },
        Component::Axis(axis) => {
            let geographic_spelling_on_cartesian = !is_geographic(p.srid) && axis.key(true) == name;
            if geographic_spelling_on_cartesian {
                return None;
            }
            p.coordinate(axis).map(Value::Float)
        }
    }
}

/// One component accessor of a point (`p.x`, `p.longitude`, `p.crs`, …) —
/// the one point-accessor vocabulary, the data-model sibling of the
/// temporal accessor ([`crate::temporal::Temporal::component`]): a key no
/// component names is the same typed rejection the temporal reader answers,
/// never a silently null read. The coordinate aliases (`x` is `longitude`)
/// are the shared axis vocabulary beside [`PointValue`].
///
/// Which axis spellings a point exposes is live Neo4j 2026.10.1's rule
/// (probed 2026-11-11): a cartesian point has only the cartesian
/// spellings (`x`/`y`/`z`), a geographic point accepts both (`x` and
/// `longitude`, …), and the third axis exists only on a 3D point. An
/// unavailable component is `ArgumentError` "Field: <key> is not
/// available", not a null read.
pub fn point_component(p: &PointValue, key: &str) -> Result<Value, Error> {
    let name = key.to_ascii_lowercase();
    // 22G03 invalid argument, not a runtime TypeError.
    let Some(component) = Component::from_name(&name) else {
        return Err(Error::argument_error(format!(
            "no such component '{key}' on a point value"
        )));
    };
    read(p, component, &name).ok_or_else(|| {
        Error::argument_error(format!("Field: {key} is not available on a point value"))
    })
}

/// The Neo4j text form of a point (the CIP-271 display policy string
/// concatenation and a nested point use): `point({x: 1.0, y: 2.0, crs:
/// 'cartesian'})`. Coordinates render through the float-literal policy (so
/// an integral coordinate keeps its `.0`); the shape is
/// [`point_text_with`]'s.
pub(super) fn point_display(p: &PointValue) -> String {
    point_text_with(p, relate_model::value::float_text)
}

/// `toString()`'s text of a point (ADR-0759): [`point_display`]'s shape with
/// every coordinate in the Java `Double.toString` form `toString()` gives a
/// float (`point({x: 1.0E10, y: 3.0, crs: 'cartesian'})`).
pub fn point_to_string_text(p: &PointValue) -> String {
    point_text_with(p, relate_model::value::java_double_text)
}

/// The one point text shape, each coordinate rendered by `coord`: a 3D
/// point adds `z`, and the CRS name comes from [`PointValue::frame`]. A
/// srid/dimensionality pair outside the four `point()` codes — only
/// reachable from a decoder, never from `point()` — renders the srid
/// spelling rather than claiming a CRS the value does not have.
fn point_text_with(p: &PointValue, coord: fn(f64) -> String) -> String {
    let mut axes = format!("x: {}, y: {}", coord(p.x), coord(p.y));
    if let Some(z) = p.z {
        axes.push_str(&format!(", z: {}", coord(z)));
    }
    match p.frame() {
        PointFrame::Crs(crs) => format!("point({{{axes}, crs: '{crs}'}})"),
        PointFrame::Srid(srid) => format!("point({{srid: {srid}, {axes}}})"),
    }
}
