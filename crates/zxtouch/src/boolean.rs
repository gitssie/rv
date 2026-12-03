use serde_json::Value;

/// Decode a native protocol boolean, including NSNumber's integer 0/1 encoding.
/// Call only for schema-defined boolean fields. Missing or malformed values stay unknown.
pub fn native_bool(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(value) => Some(*value),
        Value::Number(value) => match value.as_i64() {
            Some(0) => Some(false),
            Some(1) => Some(true),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn native_booleans_preserve_false_and_unknown() {
        for value in [json!(true), json!(1)] {
            assert_eq!(native_bool(&value), Some(true));
        }
        for value in [json!(false), json!(0)] {
            assert_eq!(native_bool(&value), Some(false));
        }
        for value in [
            json!(null),
            json!("true"),
            json!("1"),
            json!(2),
            json!(-1),
            json!(1.0),
            json!([]),
            json!({}),
        ] {
            assert_eq!(native_bool(&value), None);
        }
    }
}
