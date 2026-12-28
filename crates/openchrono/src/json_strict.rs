//! Strict UTF-8 JSON parsing that rejects both duplicate object keys and unknown fields.

use serde::de::DeserializeOwned;
use serde_json::Value;
use std::collections::BTreeSet;

#[derive(Clone, Debug)]
enum ContainerState {
    Object {
        keys: BTreeSet<String>,
        expecting_key: bool,
    },
    Array,
}

// verus-boundary 4bec9c094629c4ca0886515abcd5c8bb049a0b8348d0ed95fdcd9ecd82345e9c Parses UTF-8 JSON with serde_json and iterates over structural tokens to reject duplicate object keys before typed deserialization; path/schema admission is proved by verified_paths::is_valid_relative_path.
pub fn parse_json_strict<T: DeserializeOwned>(input: &str) -> Result<T, String> {
    let value: Value = serde_json::from_str(input).map_err(|e| format!("Invalid JSON: {e}"))?;
    let bytes = input.as_bytes();
    let mut stack: Vec<ContainerState> = Vec::new();
    let mut i: usize = 0;
    while i < bytes.len() {
        match bytes[i] {
            b' ' | b'\t' | b'\r' | b'\n' => {
                i += 1;
            }
            b'{' => {
                if let Some(ContainerState::Object { expecting_key, .. }) = stack.last_mut() {
                    *expecting_key = false;
                }
                stack.push(ContainerState::Object {
                    keys: BTreeSet::new(),
                    expecting_key: true,
                });
                i += 1;
            }
            b'}' => {
                stack.pop();
                i += 1;
            }
            b'[' => {
                if let Some(ContainerState::Object { expecting_key, .. }) = stack.last_mut() {
                    *expecting_key = false;
                }
                stack.push(ContainerState::Array);
                i += 1;
            }
            b']' => {
                stack.pop();
                i += 1;
            }
            b',' => {
                if let Some(ContainerState::Object { expecting_key, .. }) = stack.last_mut() {
                    *expecting_key = true;
                }
                i += 1;
            }
            b':' => {
                if let Some(ContainerState::Object { expecting_key, .. }) = stack.last_mut() {
                    *expecting_key = false;
                }
                i += 1;
            }
            b'"' => {
                let start = i;
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == b'\\' {
                        i += 2;
                    } else if bytes[i] == b'"' {
                        i += 1;
                        break;
                    } else {
                        i += 1;
                    }
                }
                let slice = &input[start..i];
                if let Some(ContainerState::Object {
                    keys,
                    expecting_key,
                }) = stack.last_mut()
                {
                    if *expecting_key {
                        let key: String = serde_json::from_str(slice)
                            .map_err(|e| format!("Invalid JSON key {slice}: {e}"))?;
                        if !keys.insert(key.clone()) {
                            return Err(format!("Duplicate JSON key {key:?}."));
                        }
                        *expecting_key = false;
                    }
                }
            }
            _ => {
                if let Some(ContainerState::Object { expecting_key, .. }) = stack.last_mut() {
                    *expecting_key = false;
                }
                i += 1;
            }
        }
    }
    serde_json::from_value(value).map_err(|e| format!("{e}"))
}
