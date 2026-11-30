//! Strict top-level tool fields: every accepted field belongs to the chosen action.
use serde_json::{Map, Value};

pub(super) struct Fields(Map<String, Value>);

impl Fields {
    pub(super) fn new(arguments: Value) -> Result<Self, String> {
        match arguments {
            Value::Object(map) => Ok(Self(map)),
            _ => Err("tool arguments must be a JSON object".into()),
        }
    }
    pub(super) fn take(&mut self, name: &str) -> Option<Value> {
        self.0.remove(name)
    }
    pub(super) fn string(&mut self, name: &str) -> Result<Option<String>, String> {
        match self.0.remove(name) {
            None => Ok(None),
            Some(Value::String(value)) => Ok(Some(value)),
            Some(_) => Err(format!("{name} must be a string")),
        }
    }
    pub(super) fn required_string(&mut self, name: &str) -> Result<String, String> {
        self.string(name)?
            .ok_or_else(|| format!("{name} is required"))
    }
    pub(super) fn boolean(&mut self, name: &str) -> Result<Option<bool>, String> {
        match self.0.remove(name) {
            None => Ok(None),
            Some(Value::Bool(value)) => Ok(Some(value)),
            Some(_) => Err(format!("{name} must be a boolean")),
        }
    }
    pub(super) fn take_into(&mut self, params: &mut Map<String, Value>, names: &[&str]) {
        for name in names {
            if let Some(value) = self.0.remove(*name) {
                params.insert((*name).into(), value);
            }
        }
    }
    pub(super) fn finish(&mut self) -> Result<(), String> {
        if self.0.is_empty() {
            return Ok(());
        }
        let mut names = self.0.keys().cloned().collect::<Vec<_>>();
        names.sort();
        Err(format!("unexpected field: {}", names.join(", ")))
    }
}
