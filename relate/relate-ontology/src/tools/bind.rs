//! Parameter schema projection and strict JSON-to-Cypher argument binding
//! across all eight Ontology Graph Spec 2.0.0 `ToolParameterType` variants.

use std::collections::BTreeMap;
use std::sync::Arc;

use indexmap::IndexMap;
use ontology_graph_spec::model::tool::ToolParameter;
use ontology_graph_spec::model::types::ToolParameterType;
use relate_core::Value as CoreValue;
use serde_json::{Map as JsonMap, Value as JsonValue};
use thiserror::Error;

/// Parameter validation error returned by [`super::ResolvedTool::input_schema`]
/// and [`super::ResolvedTool::validate_and_bind_args`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ToolArgError {
    #[error("tool '{tool}' received unknown parameter '{parameter}'")]
    UnknownParameter { tool: String, parameter: String },
    #[error("tool '{tool}' is missing required parameter '{parameter}'")]
    MissingParameter { tool: String, parameter: String },
    #[error("tool '{tool}' parameter '{parameter}' expects {expected}")]
    TypeMismatch {
        tool: String,
        parameter: String,
        expected: &'static str,
    },
    #[error("tool '{tool}' parameter '{parameter}' must be a finite number")]
    NonFiniteFloat { tool: String, parameter: String },
    #[error("tool '{tool}' parameter '{parameter}' uses unsupported parameter type '{kind}'")]
    UnsupportedParameterType {
        tool: String,
        parameter: String,
        kind: String,
    },
}

#[derive(Clone, Copy)]
enum ScalarKind {
    String,
    Integer,
    Float,
    Boolean,
}

impl ScalarKind {
    fn json_type(self) -> &'static str {
        match self {
            Self::String => "string",
            Self::Integer => "integer",
            Self::Float => "number",
            Self::Boolean => "boolean",
        }
    }

    fn bind_scalar(
        self,
        tool: &str,
        parameter: &str,
        raw: &JsonValue,
        expected: &'static str,
    ) -> Result<CoreValue, ToolArgError> {
        match self {
            Self::String => match raw {
                JsonValue::String(s) => Ok(CoreValue::String(Arc::from(s.as_str()))),
                _ => Err(type_mismatch(tool, parameter, expected)),
            },
            Self::Integer => match raw {
                JsonValue::Number(n) => n
                    .as_i64()
                    .map(CoreValue::Int)
                    .ok_or_else(|| type_mismatch(tool, parameter, expected)),
                _ => Err(type_mismatch(tool, parameter, expected)),
            },
            Self::Float => {
                let JsonValue::Number(n) = raw else {
                    return Err(type_mismatch(tool, parameter, expected));
                };
                let Some(f) = n.as_f64().filter(|f| f.is_finite()) else {
                    return Err(ToolArgError::NonFiniteFloat {
                        tool: tool.to_owned(),
                        parameter: parameter.to_owned(),
                    });
                };
                Ok(CoreValue::Float(f))
            }
            Self::Boolean => match raw {
                JsonValue::Bool(b) => Ok(CoreValue::Bool(*b)),
                _ => Err(type_mismatch(tool, parameter, expected)),
            },
        }
    }
}

#[derive(Clone, Copy)]
enum ParamTypeSpec {
    Scalar(ScalarKind),
    List(ScalarKind),
}

impl ParamTypeSpec {
    fn classify(
        tool: &str,
        parameter: &str,
        param_type: ToolParameterType,
    ) -> Result<Self, ToolArgError> {
        match param_type {
            ToolParameterType::String => Ok(Self::Scalar(ScalarKind::String)),
            ToolParameterType::Integer => Ok(Self::Scalar(ScalarKind::Integer)),
            ToolParameterType::Float => Ok(Self::Scalar(ScalarKind::Float)),
            ToolParameterType::Boolean => Ok(Self::Scalar(ScalarKind::Boolean)),
            ToolParameterType::ListString => Ok(Self::List(ScalarKind::String)),
            ToolParameterType::ListInteger => Ok(Self::List(ScalarKind::Integer)),
            ToolParameterType::ListFloat => Ok(Self::List(ScalarKind::Float)),
            ToolParameterType::ListBoolean => Ok(Self::List(ScalarKind::Boolean)),
            other => Err(ToolArgError::UnsupportedParameterType {
                tool: tool.to_owned(),
                parameter: parameter.to_owned(),
                kind: other.to_string(),
            }),
        }
    }

    fn schema_value(self, description: &str) -> JsonValue {
        let mut obj = JsonMap::new();
        match self {
            Self::Scalar(kind) => {
                obj.insert(
                    "type".to_owned(),
                    JsonValue::String(kind.json_type().to_owned()),
                );
            }
            Self::List(kind) => {
                obj.insert("type".to_owned(), JsonValue::String("array".to_owned()));
                let mut items = JsonMap::new();
                items.insert(
                    "type".to_owned(),
                    JsonValue::String(kind.json_type().to_owned()),
                );
                obj.insert("items".to_owned(), JsonValue::Object(items));
            }
        }
        if !description.is_empty() {
            obj.insert(
                "description".to_owned(),
                JsonValue::String(description.to_owned()),
            );
        }
        JsonValue::Object(obj)
    }

    fn expected_label(self) -> &'static str {
        match self {
            Self::Scalar(ScalarKind::String) => "STRING",
            Self::Scalar(ScalarKind::Integer) => "INTEGER",
            Self::Scalar(ScalarKind::Float) => "FLOAT",
            Self::Scalar(ScalarKind::Boolean) => "BOOLEAN",
            Self::List(ScalarKind::String) => "LIST<STRING>",
            Self::List(ScalarKind::Integer) => "LIST<INTEGER>",
            Self::List(ScalarKind::Float) => "LIST<FLOAT>",
            Self::List(ScalarKind::Boolean) => "LIST<BOOLEAN>",
        }
    }

    fn bind(self, tool: &str, parameter: &str, raw: &JsonValue) -> Result<CoreValue, ToolArgError> {
        let expected = self.expected_label();
        match self {
            Self::Scalar(kind) => kind.bind_scalar(tool, parameter, raw, expected),
            Self::List(kind) => {
                let JsonValue::Array(items) = raw else {
                    return Err(type_mismatch(tool, parameter, expected));
                };
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    out.push(kind.bind_scalar(tool, parameter, item, expected)?);
                }
                Ok(CoreValue::List(Arc::new(out)))
            }
        }
    }
}

pub(super) fn build_input_schema(
    tool: &str,
    parameters: &IndexMap<String, ToolParameter>,
) -> Result<JsonValue, ToolArgError> {
    let mut properties = JsonMap::with_capacity(parameters.len());
    let mut required = Vec::with_capacity(parameters.len());
    for (param_name, param) in parameters {
        let spec = ParamTypeSpec::classify(tool, param_name, param.r#type)?;
        properties.insert(param_name.clone(), spec.schema_value(&param.description));
        required.push(JsonValue::String(param_name.clone()));
    }
    let mut schema = JsonMap::new();
    schema.insert("type".to_owned(), JsonValue::String("object".to_owned()));
    schema.insert("properties".to_owned(), JsonValue::Object(properties));
    schema.insert("required".to_owned(), JsonValue::Array(required));
    schema.insert("additionalProperties".to_owned(), JsonValue::Bool(false));
    Ok(JsonValue::Object(schema))
}

pub(super) fn validate_and_bind_tool_args(
    tool: &str,
    parameters: &IndexMap<String, ToolParameter>,
    args: &JsonMap<String, JsonValue>,
) -> Result<BTreeMap<String, CoreValue>, ToolArgError> {
    for key in args.keys() {
        if !parameters.contains_key(key) {
            return Err(ToolArgError::UnknownParameter {
                tool: tool.to_owned(),
                parameter: key.clone(),
            });
        }
    }
    let mut bound = BTreeMap::new();
    for (param_name, param) in parameters {
        let Some(raw) = args.get(param_name) else {
            return Err(ToolArgError::MissingParameter {
                tool: tool.to_owned(),
                parameter: param_name.clone(),
            });
        };
        let spec = ParamTypeSpec::classify(tool, param_name, param.r#type)?;
        bound.insert(param_name.clone(), spec.bind(tool, param_name, raw)?);
    }
    Ok(bound)
}

fn type_mismatch(tool: &str, parameter: &str, expected: &'static str) -> ToolArgError {
    ToolArgError::TypeMismatch {
        tool: tool.to_owned(),
        parameter: parameter.to_owned(),
        expected,
    }
}
