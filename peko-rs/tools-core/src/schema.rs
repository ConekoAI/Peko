//! JSON Schema composition for tools with an explicit action discriminator.

use serde_json::{json, Map, Value};

/// Compose strict action variants while retaining a top-level property inventory
/// for providers that project schemas without combinators. Execution validates
/// the complete schema, including each action's allowed and required fields.
///
/// A field several actions take appears once in the inventory, with the first
/// action's description (or a later one's when the first has none). Give it
/// one text that is true for all of them.
pub fn action_schema(variants: &[(&str, Value)]) -> Value {
    let mut properties = Map::new();
    let mut branches = Vec::new();
    let actions: Vec<_> = variants.iter().map(|(action, _)| *action).collect();
    for (action, schema) in variants {
        let mut branch = schema.clone();
        let fields = branch["properties"]
            .as_object_mut()
            .expect("action properties");
        for (name, field) in fields.iter() {
            match properties.get_mut(name) {
                Some(shared) => merge_field(shared, field),
                None => {
                    properties.insert(name.clone(), field.clone());
                }
            }
        }
        fields.insert("action".into(), json!({"type": "string", "const": action}));
        let mut required = branch["required"].as_array().cloned().unwrap_or_default();
        required.push(json!("action"));
        branch["required"] = json!(required);
        branch["additionalProperties"] = json!(false);
        branches.push(branch);
    }
    properties.insert("action".into(), json!({"type": "string", "enum": actions}));
    json!({
        "type": "object",
        "properties": properties,
        "required": ["action"],
        "additionalProperties": false,
        "oneOf": branches
    })
}

/// Fold another action's definition of a field into the shared one. A bound
/// or default the two do not agree on stays with the action that sets it, so
/// the shared field accepts whatever any action accepts.
fn merge_field(shared: &mut Value, other: &Value) {
    let (Some(shared), Some(other)) = (shared.as_object_mut(), other.as_object()) else {
        return;
    };
    shared.retain(|key, value| key == "description" || other.get(key) == Some(value));
    if let Some(description) = other.get("description") {
        shared
            .entry("description")
            .or_insert_with(|| description.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shared_field_keeps_the_first_description_and_no_actions_own_bounds() {
        let schema = action_schema(&[
            (
                "create",
                json!({"properties": {
                    "label": {"type": "string", "description": "The job's name."},
                    "model": {"type": "string", "minLength": 1},
                    "limit": {"type": "integer", "minimum": 0, "default": 50}
                }}),
            ),
            (
                "update",
                json!({"properties": {
                    "label": {"type": "string", "description": "Job label (instead of id)"},
                    "model": {"type": "string", "description": "A model id."},
                    "limit": {"type": "integer", "minimum": 0, "default": 200}
                }}),
            ),
        ]);
        assert_eq!(
            schema["properties"]["label"],
            json!({"type": "string", "description": "The job's name."})
        );
        assert_eq!(
            schema["properties"]["model"],
            json!({"type": "string", "description": "A model id."}),
            "`update` takes an empty model, so the shared field must too"
        );
        assert_eq!(
            schema["properties"]["limit"],
            json!({"type": "integer", "minimum": 0})
        );
        assert_eq!(schema["oneOf"][0]["properties"]["model"]["minLength"], 1);
    }
}
