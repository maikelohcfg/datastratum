use super::{Assistant, CONFLICT, Entry, INVALID, KEY, MAX_FILE};
use serde::{Deserialize, Deserializer, de};
use serde_json::{json, value::RawValue};
use std::{collections::HashSet, fmt};
use toml_edit::{Array, DocumentMut, Item, Table, value};

type Result<T> = std::result::Result<T, &'static str>;

fn entry_toml(entry: &Entry) -> Item {
    let mut table = Table::new();
    table["command"] = value(entry.command.as_str());
    let args: Array = entry.args.iter().map(String::as_str).collect();
    table["args"] = value(args);
    Item::Table(table)
}

fn entry_json(assistant: Assistant, entry: &Entry) -> serde_json::Value {
    let mut object = json!({ "command": entry.command, "args": entry.args });
    if assistant == Assistant::Cursor {
        object["type"] = json!("stdio");
    }
    object
}

pub(super) fn show(assistant: Assistant, entry: &Entry) -> Result<String> {
    if assistant == Assistant::Codex {
        let mut document = DocumentMut::new();
        document["mcp_servers"][KEY] = entry_toml(entry);
        return Ok(document.to_string());
    }
    serde_json::to_string_pretty(
        &json!({"mcpServers": { "datastratum": entry_json(assistant, entry) }}),
    )
    .map_err(|_| INVALID)
}

pub(super) fn patch(
    assistant: Assistant,
    input: Option<&str>,
    entry: &Entry,
    remove: bool,
) -> Result<Option<String>> {
    if input.is_none() && remove {
        return Ok(None);
    }
    let result = if assistant == Assistant::Codex {
        edit_toml(input.unwrap_or_default(), entry, remove)?
    } else {
        edit_json(assistant, input.unwrap_or("{}"), entry, remove)?
    };
    if result
        .as_ref()
        .is_some_and(|content| content.len() > MAX_FILE)
    {
        return Err("The configuration exceeds the supported file size.");
    }
    Ok(result)
}

fn edit_toml(input: &str, entry: &Entry, remove: bool) -> Result<Option<String>> {
    let mut document: DocumentMut = input.parse().map_err(|_| INVALID)?;
    if document.get("mcp_servers").is_none() {
        if remove {
            return Ok(None);
        }
        document["mcp_servers"] = Item::Table(Table::new());
    }
    let servers = document["mcp_servers"].as_table_like_mut().ok_or(INVALID)?;
    if servers
        .iter()
        .any(|(key, _)| key != KEY && key.eq_ignore_ascii_case(KEY))
    {
        return Err(CONFLICT);
    }
    if let Some(current) = servers.get(KEY) {
        let current = current.as_table_like().ok_or(CONFLICT)?;
        let command = current.get("command").and_then(Item::as_str);
        let args = current
            .get("args")
            .and_then(Item::as_array)
            .ok_or(CONFLICT)?;
        if current.len() != 2
            || command != Some(entry.command.as_str())
            || !args
                .iter()
                .map(|arg| arg.as_str())
                .eq(entry.args.iter().map(|arg| Some(arg.as_str())))
        {
            return Err(CONFLICT);
        }
        if !remove {
            return Ok(None);
        }
        servers.remove(KEY);
    } else if remove {
        return Ok(None);
    } else {
        servers.insert(KEY, entry_toml(entry));
    }
    Ok(Some(document.to_string()))
}

/// Keep unrelated values as JSON text so numbers never pass through f64 and
/// strings, arrays and nested objects retain their original spelling.
struct Object<'a>(Vec<(String, &'a RawValue)>);

impl<'de> Deserialize<'de> for Object<'de> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct ObjectVisitor;

        impl<'de> de::Visitor<'de> for ObjectVisitor {
            type Value = Object<'de>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON object with unique keys")
            }

            fn visit_map<A: de::MapAccess<'de>>(
                self,
                mut access: A,
            ) -> std::result::Result<Self::Value, A::Error> {
                let mut names = HashSet::new();
                let mut values = Vec::new();
                while let Some((key, value)) = access.next_entry::<String, &'de RawValue>()? {
                    if !names.insert(key.clone()) {
                        return Err(de::Error::custom("duplicate JSON key"));
                    }
                    values.push((key, value));
                }
                Ok(Object(values))
            }
        }
        deserializer.deserialize_map(ObjectVisitor)
    }
}

impl<'a> Object<'a> {
    fn find(&self, name: &str) -> Option<&'a RawValue> {
        self.0
            .iter()
            .find_map(|(key, value)| (key == name).then_some(*value))
    }

    fn put(&mut self, name: &str, value: &'a RawValue) {
        if let Some((_, current)) = self.0.iter_mut().find(|(key, _)| key == name) {
            *current = value;
        } else {
            self.0.push((name.to_owned(), value));
        }
    }

    fn text(&self) -> Result<String> {
        let mut text = String::from("{");
        for (index, (key, value)) in self.0.iter().enumerate() {
            text.push_str(if index == 0 { "\n  " } else { ",\n  " });
            text.push_str(&serde_json::to_string(key).map_err(|_| INVALID)?);
            text.push_str(": ");
            text.push_str(value.get());
        }
        text.push_str(if self.0.is_empty() { "}" } else { "\n}" });
        Ok(text)
    }
}

fn validate_json(value: &RawValue, depth: usize) -> Result<()> {
    if depth > 32 {
        return Err(INVALID);
    }
    let raw = value.get().trim_start();
    if raw.starts_with('{') {
        let object: Object<'_> = serde_json::from_str(raw).map_err(|_| INVALID)?;
        for (_, child) in object.0 {
            validate_json(child, depth + 1)?;
        }
    } else if raw.starts_with('[') {
        let array: Vec<&RawValue> = serde_json::from_str(raw).map_err(|_| INVALID)?;
        for child in array {
            validate_json(child, depth + 1)?;
        }
    }
    Ok(())
}

fn edit_json(
    assistant: Assistant,
    input: &str,
    entry: &Entry,
    remove: bool,
) -> Result<Option<String>> {
    let base: &RawValue = serde_json::from_str(input).map_err(|_| INVALID)?;
    validate_json(base, 0)?;
    let mut root: Object<'_> = serde_json::from_str(base.get()).map_err(|_| INVALID)?;
    let mut servers: Object<'_> =
        serde_json::from_str(root.find("mcpServers").map_or("{}", RawValue::get))
            .map_err(|_| INVALID)?;
    if servers
        .0
        .iter()
        .any(|(key, _)| key != KEY && key.eq_ignore_ascii_case(KEY))
    {
        return Err(CONFLICT);
    }
    let desired = entry_json(assistant, entry);
    let registered = serde_json::to_string_pretty(&desired).map_err(|_| INVALID)?;
    if let Some(raw) = servers.find(KEY) {
        let current: serde_json::Value = serde_json::from_str(raw.get()).map_err(|_| CONFLICT)?;
        if current != desired && !(assistant == Assistant::Cursor && current == json!(entry)) {
            return Err(CONFLICT);
        }
        if !remove {
            return Ok(None);
        }
        servers.0.retain(|(key, _)| key != KEY);
    } else if remove {
        return Ok(None);
    } else {
        servers.put(KEY, serde_json::from_str(&registered).map_err(|_| INVALID)?);
    }
    let edited = servers.text()?;
    root.put(
        "mcpServers",
        serde_json::from_str(&edited).map_err(|_| INVALID)?,
    );
    Ok(Some(root.text()? + "\n"))
}
