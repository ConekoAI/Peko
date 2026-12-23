//! Schema Filter Utilities
//!
//! Hides reserved parameters from the schema the LLM sees.

use serde_json::Value;
use std::collections::HashSet;

/// Filter reserved parameters from a JSON schema
///
/// This creates a modified schema that hides reserved parameters from the LLM,
/// preventing them from being provided by the user while allowing them to be
/// injected at runtime.
///
/// # Arguments
/// * `schema` - The original JSON schema (should be object type)
/// * `reserved` - Set of parameter names to filter out
///
/// # Returns
/// A new schema with reserved parameters removed from both `properties` and `required`
///
/// # Example
/// ```
/// use serde_json::json;
/// use std::collections::HashSet;
/// use peko_core::extensions::framework::protocols::shared::schema_filter::filter_reserved_params;
///
/// let schema = json!({
///     "type": "object",
///     "properties": {
///         "query": {"type": "string"},
///         "agent_id": {"type": "string"}
///     },
///     "required": ["query", "agent_id"]
/// });
///
/// let mut reserved = HashSet::new();
/// reserved.insert("agent_id".to_string());
///
/// let filtered = filter_reserved_params(&schema, &reserved);
/// assert!(filtered["properties"].get("agent_id").is_none());
/// ```
#[must_use]
pub fn filter_reserved_params(schema: &Value, reserved: &HashSet<String>) -> Value {
    if reserved.is_empty() {
        return schema.clone();
    }

    let mut filtered = schema.clone();

    // Remove reserved params from properties
    if let Some(properties) = filtered.get_mut("properties") {
        if let Some(props_obj) = properties.as_object_mut() {
            for key in reserved {
                props_obj.remove(key);
            }
        }
    }

    // Remove reserved params from required array
    if let Some(required) = filtered.get_mut("required") {
        if let Some(req_array) = required.as_array_mut() {
            req_array.retain(|v| v.as_str().is_none_or(|s| !reserved.contains(s)));
        }
    }

    filtered
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn test_reserved_set() -> HashSet<String> {
        let mut set = HashSet::new();
        set.insert("agent_id".to_string());
        set.insert("session_id".to_string());
        set
    }

    #[test]
    fn test_filter_removes_from_properties() {
        let schema = json!({
            "type": "object",
            "properties": {
                "query": {"type": "string"},
                "agent_id": {"type": "string"},
                "session_id": {"type": "string"},
                "count": {"type": "integer"}
            }
        });

        let reserved = test_reserved_set();
        let filtered = filter_reserved_params(&schema, &reserved);

        let props = filtered["properties"].as_object().unwrap();
        assert!(props.contains_key("query"));
        assert!(props.contains_key("count"));
        assert!(!props.contains_key("agent_id"));
        assert!(!props.contains_key("session_id"));
    }

    #[test]
    fn test_filter_removes_from_required() {
        let schema = json!({
            "type": "object",
            "properties": {
                "query": {"type": "string"},
                "agent_id": {"type": "string"}
            },
            "required": ["query", "agent_id"]
        });

        let reserved = test_reserved_set();
        let filtered = filter_reserved_params(&schema, &reserved);

        let required = filtered["required"].as_array().unwrap();
        assert!(required.contains(&json!("query")));
        assert!(!required.contains(&json!("agent_id")));
    }

    #[test]
    fn test_filter_empty_reserved() {
        let schema = json!({
            "type": "object",
            "properties": {
                "query": {"type": "string"}
            }
        });

        let reserved: HashSet<String> = HashSet::new();
        let filtered = filter_reserved_params(&schema, &reserved);

        assert_eq!(filtered, schema);
    }
}
