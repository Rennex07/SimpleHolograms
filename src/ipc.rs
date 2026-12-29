//! JSON IPC handler for managing holograms from other plugins (for example SimpleNPC).
//!
//! Messages are UTF-8 JSON objects so callers do not need a shared Rust dependency.

use std::collections::BTreeMap;

use crate::bridge::{self, State};
use crate::data::{Billboard, HologramData, Location, TextAlignment};
use crate::text;
use pumpkin_plugin_api::Server;

#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<Json>),
    Object(BTreeMap<String, Json>),
}

impl Json {
    fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s),
            _ => None,
        }
    }

    fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Number(n) if n.is_finite() => Some(*n),
            _ => None,
        }
    }

    fn as_f32(&self) -> Option<f32> {
        self.as_f64().map(|n| n as f32).filter(|n| n.is_finite())
    }

    fn as_i32(&self) -> Option<i32> {
        self.as_f64()
            .filter(|n| n.fract() == 0.0 && *n >= f64::from(i32::MIN) && *n <= f64::from(i32::MAX))
            .map(|n| n as i32)
    }

    fn as_array(&self) -> Option<&[Json]> {
        match self {
            Self::Array(a) => Some(a),
            _ => None,
        }
    }

    fn as_object(&self) -> Option<&BTreeMap<String, Json>> {
        match self {
            Self::Object(m) => Some(m),
            _ => None,
        }
    }
}

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self
            .bytes
            .get(self.pos)
            .is_some_and(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
        {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse(mut self) -> Result<Json, String> {
        let value = self.parse_value(0)?;
        self.skip_ws();
        if self.pos != self.bytes.len() {
            return Err("unexpected trailing data in JSON".to_string());
        }
        Ok(value)
    }

    fn parse_value(&mut self, depth: usize) -> Result<Json, String> {
        if depth > 32 {
            return Err("JSON nesting too deep".to_string());
        }
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.parse_object(depth + 1),
            Some(b'[') => self.parse_array(depth + 1),
            Some(b'"') => self.parse_string().map(Json::String),
            Some(b't') => self.parse_literal(b"true", Json::Bool(true)),
            Some(b'f') => self.parse_literal(b"false", Json::Bool(false)),
            Some(b'n') => self.parse_literal(b"null", Json::Null),
            Some(b'-' | b'0'..=b'9') => self.parse_number().map(Json::Number),
            Some(b) => Err(format!("unexpected byte 0x{b:02x} in JSON")),
            None => Err("unexpected end of JSON".to_string()),
        }
    }

    fn parse_literal(&mut self, lit: &[u8], val: Json) -> Result<Json, String> {
        if self.bytes[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            Ok(val)
        } else {
            Err("invalid JSON literal".to_string())
        }
    }

    fn parse_number(&mut self) -> Result<f64, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.pos += 1;
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        if self.peek().is_some_and(|b| matches!(b, b'e' | b'E')) {
            self.pos += 1;
            if self.peek().is_some_and(|b| matches!(b, b'+' | b'-')) {
                self.pos += 1;
            }
            while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| "invalid UTF-8 in number".to_string())?;
        s.parse::<f64>()
            .map_err(|_| format!("invalid JSON number '{s}'"))
    }

    fn parse_string(&mut self) -> Result<String, String> {
        if self.peek() != Some(b'"') {
            return Err("expected '\"'".to_string());
        }
        self.pos += 1;
        let mut out = String::new();
        while let Some(b) = self.peek() {
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    let esc = self
                        .peek()
                        .ok_or_else(|| "unterminated escape sequence".to_string())?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let code = self.parse_hex4()?;
                            if (0xD800..=0xDBFF).contains(&code) {
                                if !self.bytes[self.pos..].starts_with(b"\\u") {
                                    return Err("missing low surrogate in JSON string".to_string());
                                }
                                self.pos += 2;
                                let low = self.parse_hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&low) {
                                    return Err("invalid low surrogate in JSON string".to_string());
                                }
                                let combined = 0x10000
                                    + (((u32::from(code) - 0xD800) << 10)
                                        | (u32::from(low) - 0xDC00));
                                let ch = char::from_u32(combined)
                                    .ok_or_else(|| "invalid unicode scalar".to_string())?;
                                out.push(ch);
                            } else {
                                let ch = char::from_u32(u32::from(code))
                                    .ok_or_else(|| "invalid unicode escape".to_string())?;
                                out.push(ch);
                            }
                        }
                        other => return Err(format!("invalid escape '\\{}'", other as char)),
                    }
                }
                b if b < 0x20 => return Err("control character in JSON string".to_string()),
                b if b < 0x80 => out.push(b as char),
                _ => {
                    let start = self.pos - 1;
                    let rest = std::str::from_utf8(&self.bytes[start..])
                        .map_err(|e| format!("invalid UTF-8 in JSON string: {e}"))?;
                    let ch = rest
                        .chars()
                        .next()
                        .ok_or_else(|| "invalid UTF-8 char".to_string())?;
                    self.pos = start + ch.len_utf8();
                    out.push(ch);
                }
            }
        }
        Err("unterminated JSON string".to_string())
    }

    fn parse_hex4(&mut self) -> Result<u16, String> {
        let slice = self
            .bytes
            .get(self.pos..self.pos + 4)
            .ok_or_else(|| "truncated unicode escape".to_string())?;
        let s = std::str::from_utf8(slice).map_err(|_| "invalid unicode escape".to_string())?;
        self.pos += 4;
        u16::from_str_radix(s, 16).map_err(|_| format!("invalid unicode escape '\\u{s}'"))
    }

    fn parse_array(&mut self, depth: usize) -> Result<Json, String> {
        self.pos += 1;
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(Json::Array(items));
        }
        loop {
            items.push(self.parse_value(depth)?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(Json::Array(items));
                }
                _ => return Err("expected ',' or ']' in JSON array".to_string()),
            }
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<Json, String> {
        self.pos += 1;
        let mut map = BTreeMap::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(Json::Object(map));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err("expected ':' in JSON object".to_string());
            }
            self.pos += 1;
            let value = self.parse_value(depth)?;
            map.insert(key, value);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(Json::Object(map));
                }
                _ => return Err("expected ',' or '}' in JSON object".to_string()),
            }
        }
    }
}

pub fn parse_json(input: &str) -> Result<Json, String> {
    Parser::new(input).parse()
}

pub fn json_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 2);
    out.push('"');
    for ch in input.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn json_string_array(items: &[String]) -> String {
    let mut out = String::from("[");
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&json_escape(item));
    }
    out.push(']');
    out
}

fn parse_vec3(value: &Json) -> Option<(f32, f32, f32)> {
    let arr = value.as_array()?;
    if arr.len() != 3 {
        return None;
    }
    Some((arr[0].as_f32()?, arr[1].as_f32()?, arr[2].as_f32()?))
}

struct ServerLease(Option<Server>);

impl ServerLease {
    fn take() -> Result<Self, String> {
        bridge::with_state(|s| s.server.take())
            .map(|srv| Self(Some(srv)))
            .ok_or_else(|| "SimpleHolograms is not ready".to_string())
    }

    fn get(&self) -> &Server {
        self.0.as_ref().expect("leased server must be present")
    }
}

impl Drop for ServerLease {
    fn drop(&mut self) {
        if let Some(srv) = self.0.take() {
            bridge::with_state(|s| s.server = Some(srv));
        }
    }
}

/// Applies an `upsert` JSON payload onto an existing or newly created [`HologramData`].
pub fn apply_upsert(
    existing: Option<HologramData>,
    obj: &BTreeMap<String, Json>,
) -> Result<HologramData, String> {
    let name = obj
        .get("name")
        .and_then(Json::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "missing or empty 'name'".to_string())?;

    let mut data = match existing {
        Some(data) => data,
        None => {
            let world = obj
                .get("world")
                .and_then(Json::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "missing 'world' for new hologram".to_string())?;
            let x = obj
                .get("x")
                .and_then(Json::as_f64)
                .ok_or_else(|| "missing 'x' for new hologram".to_string())?;
            let y = obj
                .get("y")
                .and_then(Json::as_f64)
                .ok_or_else(|| "missing 'y' for new hologram".to_string())?;
            let z = obj
                .get("z")
                .and_then(Json::as_f64)
                .ok_or_else(|| "missing 'z' for new hologram".to_string())?;
            let yaw = obj.get("yaw").and_then(Json::as_f32).unwrap_or(0.0);
            let pitch = obj.get("pitch").and_then(Json::as_f32).unwrap_or(0.0);
            let mut location = Location::new(world, x, y, z, yaw, pitch);
            location.dimension = obj
                .get("dimension")
                .and_then(Json::as_str)
                .map(str::to_string);
            HologramData::new(name, location)
        }
    };

    if let Some(world) = obj.get("world").and_then(Json::as_str)
        && !world.is_empty()
    {
        data.location.world = world.to_string();
    }
    if let Some(dim) = obj.get("dimension") {
        data.location.dimension = match dim {
            Json::Null => None,
            Json::String(s) if !s.is_empty() => Some(s.clone()),
            _ => None,
        };
    }
    if let Some(x) = obj.get("x").and_then(Json::as_f64) {
        data.location.x = x;
    }
    if let Some(y) = obj.get("y").and_then(Json::as_f64) {
        data.location.y = y;
    }
    if let Some(z) = obj.get("z").and_then(Json::as_f64) {
        data.location.z = z;
    }
    if let Some(yaw) = obj.get("yaw").and_then(Json::as_f32) {
        data.location.yaw = yaw;
    }
    if let Some(pitch) = obj.get("pitch").and_then(Json::as_f32) {
        data.location.pitch = pitch;
    }
    if let Some(lines) = obj.get("lines").and_then(Json::as_array) {
        let mut parsed = Vec::with_capacity(lines.len());
        for line in lines {
            let s = line
                .as_str()
                .ok_or_else(|| "'lines' must contain only strings".to_string())?;
            parsed.push(s.to_string());
        }
        data.text = parsed;
    }
    if let Some(linked) = obj.get("linked_npc") {
        data.linked_npc = match linked {
            Json::Null => None,
            Json::String(s) if !s.is_empty() => Some(s.clone()),
            _ => None,
        };
    }
    if let Some(scale) = obj.get("scale").and_then(parse_vec3) {
        data.scale = scale;
    }
    if let Some(translation) = obj.get("translation").and_then(parse_vec3) {
        data.translation = translation;
    }
    if let Some(billboard) = obj.get("billboard").and_then(Json::as_str) {
        data.billboard = Billboard::parse(billboard);
    }
    if let Some(alignment) = obj.get("alignment").and_then(Json::as_str) {
        data.text_alignment = TextAlignment::parse(alignment);
    }
    if let Some(background) = obj.get("background") {
        data.background = match background {
            Json::Null => None,
            Json::String(s) if s.is_empty() => None,
            Json::String(s) => Some(
                text::parse_background(Some(s))
                    .ok_or_else(|| format!("invalid 'background' color '{s}'"))?,
            ),
            _ => return Err("invalid 'background' value".to_string()),
        };
    }
    if let Some(shadow) = obj.get("shadow").and_then(Json::as_bool) {
        data.text_shadow = shadow;
    }
    if let Some(see_through) = obj.get("see_through").and_then(Json::as_bool) {
        data.see_through = see_through;
    }
    if let Some(radius) = obj.get("shadow_radius").and_then(Json::as_f32) {
        data.shadow_radius = radius;
    }
    if let Some(strength) = obj.get("shadow_strength").and_then(Json::as_f32) {
        data.shadow_strength = strength;
    }
    if let Some(distance) = obj.get("visibility_distance").and_then(Json::as_i32) {
        data.visibility_distance = distance;
    }
    Ok(data)
}

/// Handles one incoming IPC request message.
pub async fn handle(message: &[u8]) -> Result<Vec<u8>, String> {
    let raw = std::str::from_utf8(message).map_err(|_| "IPC payload must be UTF-8".to_string())?;
    let parsed = parse_json(raw)?;
    let obj = parsed
        .as_object()
        .ok_or_else(|| "IPC payload must be a JSON object".to_string())?;
    let op = obj
        .get("op")
        .and_then(Json::as_str)
        .ok_or_else(|| "missing 'op' field".to_string())?;

    match op {
        "ping" => Ok(format!(
            "{{\"ok\":true,\"plugin\":{},\"version\":{}}}",
            json_escape("SimpleHolograms"),
            json_escape(env!("CARGO_PKG_VERSION"))
        )
        .into_bytes()),

        "get" => {
            let name = obj
                .get("name")
                .and_then(Json::as_str)
                .ok_or_else(|| "missing 'name'".to_string())?;
            let found = bridge::with_state(|s| s.get(name).cloned());
            let body = match found {
                Some(data) => {
                    let linked = data
                        .linked_npc
                        .as_deref()
                        .map_or_else(|| "null".to_string(), json_escape);
                    format!(
                        "{{\"ok\":true,\"exists\":true,\"name\":{},\"lines\":{},\"linked_npc\":{linked}}}",
                        json_escape(&data.name),
                        json_string_array(&data.text)
                    )
                }
                None => "{\"ok\":true,\"exists\":false}".to_string(),
            };
            Ok(body.into_bytes())
        }

        "upsert" => {
            let name = obj
                .get("name")
                .and_then(Json::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "missing or empty 'name'".to_string())?;
            let _operation = bridge::Operation::try_start()
                .ok_or_else(|| "SimpleHolograms is busy; try again".to_string())?;
            let existing = bridge::with_state(|s| s.get(name).cloned());
            let data = apply_upsert(existing.clone(), obj)?;
            let world_changed = existing.as_ref().is_some_and(|old| {
                old.location.world != data.location.world
                    || old.location.dimension != data.location.dimension
            });
            let lease = ServerLease::take()?;
            if world_changed {
                bridge::despawn(&data.name);
            }
            bridge::with_state(|s| {
                s.holograms.insert(State::key(&data.name), data.clone());
                s.dirty = true;
            });
            bridge::sync(lease.get(), &data).await;
            drop(lease);
            bridge::save_to_disk();
            Ok(format!("{{\"ok\":true,\"name\":{}}}", json_escape(&data.name)).into_bytes())
        }

        "remove" => {
            let name = obj
                .get("name")
                .and_then(Json::as_str)
                .ok_or_else(|| "missing 'name'".to_string())?;
            let _operation = bridge::Operation::try_start()
                .ok_or_else(|| "SimpleHolograms is busy; try again".to_string())?;
            let removed = bridge::with_state(|s| {
                let key = State::key(name);
                s.next_text.remove(&key);
                let existed = s.holograms.remove(&key).is_some();
                if existed {
                    s.dirty = true;
                }
                existed
            });
            if removed {
                bridge::despawn(name);
                crate::packet::request_refresh();
                bridge::save_to_disk();
            }
            Ok(format!("{{\"ok\":true,\"removed\":{removed}}}").into_bytes())
        }

        "remove_by_npc" => {
            let npc = obj
                .get("npc")
                .and_then(Json::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "missing 'npc'".to_string())?;
            let _operation = bridge::Operation::try_start()
                .ok_or_else(|| "SimpleHolograms is busy; try again".to_string())?;
            let removed_names = bridge::with_state(|s| {
                let keys: Vec<String> = s
                    .holograms
                    .iter()
                    .filter(|(_, d)| {
                        d.linked_npc
                            .as_deref()
                            .is_some_and(|id| id.eq_ignore_ascii_case(npc))
                    })
                    .map(|(k, _)| k.clone())
                    .collect();
                let mut names = Vec::with_capacity(keys.len());
                for key in keys {
                    s.next_text.remove(&key);
                    if let Some(data) = s.holograms.remove(&key) {
                        names.push(data.name);
                    }
                }
                if !names.is_empty() {
                    s.dirty = true;
                }
                names
            });
            let count = removed_names.len();
            for name in &removed_names {
                bridge::despawn(name);
            }
            if count > 0 {
                crate::packet::request_refresh();
                bridge::save_to_disk();
            }
            Ok(format!("{{\"ok\":true,\"removed\":{count}}}").into_bytes())
        }

        other => Err(format!("unknown IPC op '{other}'")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_roundtrips_strings_numbers_and_arrays() {
        let raw = r#"{"op":"upsert","name":"npc_1","x":12.5,"y":-4,"z":0.25,"lines":["§aHi","Line \"2\"\nNext","★"],"scale":[1.5,1.5,1.5],"shadow":true,"background":null}"#;
        let parsed = parse_json(raw).expect("valid json");
        let obj = parsed.as_object().expect("object");
        let data = apply_upsert(None, &{
            let mut m = obj.clone();
            m.insert("world".to_string(), Json::String("world".to_string()));
            m
        })
        .expect("upsert");

        assert_eq!(data.name, "npc_1");
        assert_eq!(data.location.x, 12.5);
        assert_eq!(data.location.y, -4.0);
        assert_eq!(data.location.z, 0.25);
        assert_eq!(data.text, vec!["§aHi", "Line \"2\"\nNext", "★"]);
        assert_eq!(data.scale, (1.5, 1.5, 1.5));
        assert!(data.text_shadow);
        assert_eq!(data.background, None);
    }

    #[test]
    fn upsert_preserves_unspecified_fields_on_existing_hologram() {
        let initial = apply_upsert(
            None,
            parse_json(
                r#"{"name":"npc_shop","world":"world","x":1,"y":64,"z":2,"lines":["Old"],"scale":[2,2,2],"linked_npc":"shop","billboard":"vertical"}"#,
            )
            .unwrap()
            .as_object()
            .unwrap(),
        )
        .unwrap();

        let updated = apply_upsert(
            Some(initial),
            parse_json(r#"{"name":"npc_shop","y":66.5,"lines":["New 1","New 2"]}"#)
                .unwrap()
                .as_object()
                .unwrap(),
        )
        .unwrap();

        assert_eq!(updated.location.world, "world");
        assert_eq!(updated.location.x, 1.0);
        assert_eq!(updated.location.y, 66.5);
        assert_eq!(updated.location.z, 2.0);
        assert_eq!(updated.scale, (2.0, 2.0, 2.0));
        assert_eq!(updated.billboard, Billboard::Vertical);
        assert_eq!(updated.linked_npc.as_deref(), Some("shop"));
        assert_eq!(updated.text, vec!["New 1", "New 2"]);
    }

    #[test]
    fn escape_handles_control_and_quote_chars() {
        assert_eq!(json_escape("a\"b\\c\n\t"), "\"a\\\"b\\\\c\\n\\t\"");
    }

    #[test]
    fn background_accepts_empty_and_null_and_rejects_unknown_colors() {
        let mut initial = apply_upsert(
            None,
            parse_json(
                r##"{"name":"bg","world":"world","x":0,"y":64,"z":0,"background":"#ff0000"}"##,
            )
            .unwrap()
            .as_object()
            .unwrap(),
        )
        .unwrap();
        assert_eq!(initial.background, Some(0xFFFF_0000));

        initial = apply_upsert(
            Some(initial),
            parse_json(r#"{"name":"bg","background":""}"#)
                .unwrap()
                .as_object()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(initial.background, None);

        assert!(
            apply_upsert(
                Some(initial),
                parse_json(r#"{"name":"bg","background":"not_a_color"}"#)
                    .unwrap()
                    .as_object()
                    .unwrap(),
            )
            .is_err()
        );
    }
}
