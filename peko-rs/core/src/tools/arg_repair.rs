//! Repair of built-in tool arguments that have only one reading.
//!
//! Models sometimes fill every optional field with `null`, send a list or
//! object as a string of JSON, a number in quotes, or one string where a
//! list of strings is wanted. [`repair_args`] rewrites those by the tool's
//! schema. The dispatcher calls it only for arguments the schema refuses,
//! and keeps the result only when the schema accepts it.

use serde_json::{Map, Value};

/// Actions that change something that exists. A `null` there may be meant
/// to clear the field, so it is refused rather than dropped.
const UPDATE_ACTIONS: &[&str] = &[
    "update",
    "set",
    "mark_step",
    "move",
    "wake",
    "role",
    "board",
];

/// `params` with every value that does not fit `schema` rewritten where only
/// one reading of it does.
pub(crate) fn repair_args(schema: &Value, params: &Value) -> Value {
    let mut params = params.clone();
    let action = params["action"].as_str().unwrap_or_default();
    let drop_nulls = !UPDATE_ACTIONS.contains(&action);
    let chosen = schema["oneOf"].as_array().and_then(|variants| {
        variants
            .iter()
            .find(|variant| variant["properties"]["action"]["const"] == action)
    });
    if let Some(object) = params.as_object_mut() {
        // A field the action does not take, sent as null, is left out too.
        if let (true, Some(_), Some(known)) = (drop_nulls, chosen, schema["properties"].as_object())
        {
            let taken = chosen.and_then(|variant| variant["properties"].as_object());
            object.retain(|name, value| {
                !value.is_null()
                    || !known.contains_key(name)
                    || taken.is_some_and(|taken| taken.contains_key(name))
            });
        }
        repair_fields(chosen.unwrap_or(schema), object, drop_nulls);
    }
    params
}

fn repair_fields(schema: &Value, object: &mut Map<String, Value>, drop_nulls: bool) {
    let Some(fields) = schema["properties"].as_object() else {
        return;
    };
    let required = |name: &str| {
        schema["required"]
            .as_array()
            .is_some_and(|required| required.iter().any(|field| field == name))
    };
    object.retain(|name, value| {
        let Some(field) = fields.get(name) else {
            return true;
        };
        if value.is_null() && drop_nulls && !required(name) && !fits(field, value) {
            return false;
        }
        repair_value(field, value, drop_nulls);
        true
    });
}

fn repair_value(schema: &Value, value: &mut Value, drop_nulls: bool) {
    if fits(schema, value) {
        return;
    }
    if let Some(text) = value.as_str() {
        // A field that takes a string is never rewritten.
        if !wants(schema, "string") {
            if let Some(read) = read_string(schema, text) {
                *value = read;
            }
        }
    }
    match value {
        Value::Object(object) => repair_fields(schema, object, drop_nulls),
        Value::Array(items) => {
            for item in items {
                repair_value(&schema["items"], item, drop_nulls);
            }
        }
        _ => {}
    }
}

/// What `text` stands for where `schema` wants something other than a
/// string.
fn read_string(schema: &Value, text: &str) -> Option<Value> {
    let parsed = serde_json::from_str::<Value>(text).ok();
    let kind = match &parsed {
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(number)) if number.as_f64().is_some_and(|n| n.fract() == 0.0) => {
            "integer"
        }
        Some(Value::Number(_)) => "number",
        _ => "",
    };
    if wants(schema, kind) || (kind == "integer" && wants(schema, "number")) {
        return parsed;
    }
    (wants(schema, "array") && wants(&schema["items"], "string") && !text.trim().is_empty())
        .then(|| Value::Array(vec![text.into()]))
}

/// Whether `schema` names `kind` as (one of) its type.
fn wants(schema: &Value, kind: &str) -> bool {
    match &schema["type"] {
        Value::String(only) => only == kind,
        Value::Array(any) => any.iter().any(|one| one == kind),
        _ => false,
    }
}

fn fits(schema: &Value, value: &Value) -> bool {
    schema.is_null()
        || jsonschema::validator_for(schema).map_or(true, |validator| validator.is_valid(value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn schema() -> Value {
        json!({
            "type": "object",
            "properties": {
                "text": {"type": "string"},
                "paths": {"type": "array", "items": {"type": "string"}},
                "limit": {"type": "integer", "minimum": 1},
                "ratio": {"type": "number"},
                "all": {"type": "boolean"},
                "wait_secs": {"type": ["integer", "null"]},
                "body": {"type": "object"},
                "nodes": {"type": "array", "items": {
                    "type": "object",
                    "properties": {
                        "step": {"type": "string"},
                        "checkAt": {"type": "string"},
                        "dependsOn": {"type": "array", "items": {"type": "string"}}
                    },
                    "required": ["step"]
                }}
            },
            "required": ["text"]
        })
    }

    #[test]
    fn values_with_one_reading_are_rewritten() {
        for (sent, read) in [
            (json!({"limit": null}), json!({})),
            (json!({"limit": "20"}), json!({"limit": 20})),
            (json!({"ratio": "2"}), json!({"ratio": 2})),
            (json!({"ratio": "0.5"}), json!({"ratio": 0.5})),
            (json!({"all": "true"}), json!({"all": true})),
            (json!({"paths": "a.png"}), json!({"paths": ["a.png"]})),
            (
                json!({"paths": "[\"a\",\"b\"]"}),
                json!({"paths": ["a", "b"]}),
            ),
            (
                json!({"body": "{\"a\":null}"}),
                json!({"body": {"a": null}}),
            ),
            (
                json!({"nodes": "[{\"step\":\"x\",\"checkAt\":null,\"dependsOn\":\"y\"}]"}),
                json!({"nodes": [{"step": "x", "dependsOn": ["y"]}]}),
            ),
        ] {
            let mut sent = sent;
            let mut read = read;
            sent["text"] = json!("[1]");
            read["text"] = json!("[1]");
            assert_eq!(repair_args(&schema(), &sent), read, "{sent}");
        }
    }

    #[test]
    fn everything_else_is_left_for_the_schema_to_refuse() {
        for sent in [
            json!({"text": null}),
            json!({"text": 5}),
            json!({"text": "t", "limit": "many"}),
            json!({"text": "t", "limit": "1.5"}),
            json!({"text": "t", "body": "[1]"}),
            json!({"text": "t", "paths": ""}),
            json!({"text": "t", "wait_secs": null}),
            json!({"text": "t", "stray": null}),
        ] {
            assert_eq!(repair_args(&schema(), &sent), sent);
        }
    }

    #[test]
    fn a_null_is_dropped_except_where_it_may_mean_clear() {
        let schema = peko_tools_core::schema::action_schema(&[
            (
                "list",
                json!({"properties": {"limit": {"type": "integer"}}}),
            ),
            (
                "update",
                json!({"properties": {"id": {"type": "string"}, "owner": {"type": "string"}}}),
            ),
        ]);
        assert_eq!(
            repair_args(
                &schema,
                &json!({"action": "list", "limit": null, "id": null})
            ),
            json!({"action": "list"})
        );
        let clear = json!({"action": "update", "id": "a", "owner": null});
        assert_eq!(repair_args(&schema, &clear), clear);
    }
}
