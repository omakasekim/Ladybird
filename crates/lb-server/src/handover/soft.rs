//! Parts of the document that can be done without: whatever does not fit is left out, with a line in the
//! log, instead of refusing all the rest.

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

pub fn give<T: Serialize>(v: &T) -> Value {
    match serde_json::to_value(v) {
        Ok(v) => v,
        Err(e) => {
            crate::log(&format!("hand-over: a part is left out: {e}"));
            Value::Null
        }
    }
}

/// `None` if there is nothing, or nothing that this version understands. `what`: for the log.
pub fn take<T: DeserializeOwned>(what: &str, v: &Value) -> Option<T> {
    if v.is_null() {
        return None;
    }
    match T::deserialize(v) {
        Ok(v) => Some(v),
        Err(e) => {
            crate::log(&format!("hand-over: {what} starts anew: {e}"));
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn what_does_not_fit_is_left_out() {
        assert_eq!(
            take::<Vec<u32>>("numbers", &give(&[1, 2])),
            Some(vec![1, 2])
        );
        assert_eq!(take::<Vec<u32>>("numbers", &json!({ "a": 1 })), None);
        assert_eq!(take::<Vec<u32>>("numbers", &Value::Null), None);
    }
}
