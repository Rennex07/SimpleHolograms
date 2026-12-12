use crate::data::{Billboard, HologramData, LINE_WIDTH, TextAlignment};
use pumpkin_pie::PieClient;
use pumpkin_plugin_api::{
    JavaMinecraftVersion, JavaPlayer, Server,
    java_packets::{CRemoveEntities, CSetEntityMetadata, CSpawnEntity, ClientboundPacket},
};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{
    Mutex,
    atomic::{AtomicI32, Ordering},
};

#[derive(Clone)]
struct Rendered {
    id: i32,
    data: HologramData,
    text: String,
    distance: i32,
    dimension: String,
    world: String,
}
type Views = BTreeMap<u64, BTreeMap<String, Rendered>>;
static VIEWS: Mutex<Views> = Mutex::new(BTreeMap::new());
static NEXT_ID: AtomicI32 = AtomicI32::new(-1_000_000_000);

pub fn personalized(data: &HologramData) -> bool {
    data.text.iter().any(|line| line.contains('%'))
}

fn varint(out: &mut Vec<u8>, value: i32) {
    let mut n = value as u32;
    while n >= 128 {
        out.push((n as u8 & 127) | 128);
        n >>= 7;
    }
    out.push(n as u8);
}

fn string(out: &mut Vec<u8>, text: &str) {
    let mut encoded = Vec::new();
    for unit in text.encode_utf16() {
        match unit {
            1..=127 => encoded.push(unit as u8),
            0..=2047 => {
                encoded.push((0xc0 | (unit >> 6)) as u8);
                encoded.push((0x80 | (unit & 63)) as u8);
            }
            _ => {
                encoded.push((0xe0 | (unit >> 12)) as u8);
                encoded.push((0x80 | ((unit >> 6) & 63)) as u8);
                encoded.push((0x80 | (unit & 63)) as u8);
            }
        }
        if encoded.len() > 65532 {
            break;
        }
    }
    out.extend_from_slice(&(encoded.len() as u16).to_be_bytes());
    out.extend_from_slice(&encoded);
}
fn field(out: &mut Vec<u8>, name: &str, value: &str) {
    out.push(8);
    string(out, name);
    string(out, value);
}

#[derive(Clone, Default)]
struct Style {
    color: Option<&'static str>,
    flags: u8,
}
fn component(out: &mut Vec<u8>, text: &str) {
    let colors = [
        "black",
        "dark_blue",
        "dark_green",
        "dark_aqua",
        "dark_red",
        "dark_purple",
        "gold",
        "gray",
        "dark_gray",
        "blue",
        "green",
        "aqua",
        "red",
        "light_purple",
        "yellow",
        "white",
    ];
    let mut parts = Vec::new();
    let mut style = Style::default();
    let mut segment = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{a7}'
            && let Some(code) = chars.peek().copied()
        {
            let code = code.to_ascii_lowercase();
            if code.is_ascii_hexdigit() || matches!(code, 'k' | 'l' | 'm' | 'n' | 'o' | 'r') {
                chars.next();
                if !segment.is_empty() {
                    parts.push((std::mem::take(&mut segment), style.clone()));
                }
                if let Some(index) = code.to_digit(16) {
                    style = Style {
                        color: Some(colors[index as usize]),
                        flags: 0,
                    };
                } else if code == 'r' {
                    style = Style::default();
                } else {
                    style.flags |= 1 << (code as u8 - b'k');
                }
                continue;
            }
        }
        segment.push(c);
    }
    if !segment.is_empty() {
        parts.push((segment, style));
    }
    out.push(10);
    field(out, "text", "");
    if !parts.is_empty() {
        out.push(9);
        string(out, "extra");
        out.push(10);
        out.extend_from_slice(&(parts.len() as i32).to_be_bytes());
        for (text, style) in parts {
            field(out, "text", &text);
            if let Some(color) = style.color {
                field(out, "color", color);
            }
            for (i, flag) in [
                "obfuscated",
                "bold",
                "strikethrough",
                "underlined",
                "italic",
            ]
            .iter()
            .enumerate()
            {
                if style.flags & (1 << i) != 0 {
                    out.push(1);
                    string(out, flag);
                    out.push(1);
                }
            }
            out.push(0);
        }
    }
    out.push(0);
}

fn metadata(data: &HologramData, text: &str, distance: i32) -> Vec<u8> {
    // Tracked-data indices and serializer IDs are pinned to Java 26.4.
    let mut out = vec![5, 8, 1];
    for (index, vector) in [(11, data.translation), (12, data.scale)] {
        out.extend_from_slice(&[index, 39]);
        for value in [vector.0, vector.1, vector.2] {
            out.extend_from_slice(&value.to_be_bytes());
        }
    }
    out.extend_from_slice(&[
        15,
        0,
        match data.billboard {
            Billboard::Fixed => 0,
            Billboard::Vertical => 1,
            Billboard::Horizontal => 2,
            Billboard::Center => 3,
        },
    ]);
    for (index, value) in [
        (16, data.brightness_argb().unwrap_or(-1)),
        (24, LINE_WIDTH),
        (25, data.background_argb() as i32),
    ] {
        out.extend_from_slice(&[index, 1]);
        varint(&mut out, value);
    }
    for (index, value) in [
        (17, (distance as f32 / 64.0).max(1.0)),
        (18, data.shadow_radius),
        (19, data.shadow_strength),
    ] {
        out.extend_from_slice(&[index, 3]);
        out.extend_from_slice(&value.to_be_bytes());
    }
    out.extend_from_slice(&[23, 5]);
    component(&mut out, text);
    let flags = u8::from(data.text_shadow)
        | (u8::from(data.see_through) << 1)
        | match data.text_alignment {
            TextAlignment::Center => 0,
            TextAlignment::Left => 8,
            TextAlignment::Right => 16,
        };
    out.extend_from_slice(&[26, 0, 255, 27, 0, flags, 255]);
    out
}

async fn remove(java: &JavaPlayer, ids: Vec<i32>) {
    if !ids.is_empty() {
        java.send_packet(ClientboundPacket::CRemoveEntities(CRemoveEntities {
            entity_ids: ids,
        }))
        .await;
    }
}

pub async fn clear(server: &Server) {
    let views = std::mem::take(&mut *VIEWS.lock().unwrap_or_else(|e| e.into_inner()));
    for player in server.get_all_players() {
        if let Some(java) = player.as_java()
            && let Some(view) = views.get(&java.get_connection_id())
        {
            remove(&java, view.values().map(|r| r.id).collect()).await;
        }
    }
}

pub async fn refresh(server: &Server, holograms: Vec<HologramData>, default_distance: i32) {
    let mut connected = BTreeSet::new();
    for player in server.get_all_players() {
        let Some(java) = player.as_java() else {
            continue;
        };
        if java.get_version() != JavaMinecraftVersion::V264 {
            continue;
        }
        let connection = java.get_connection_id();
        connected.insert(connection);
        let mut view = VIEWS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&connection)
            .unwrap_or_default();
        let world = player.get_world();
        let world_id = world.get_id();
        let dimension = world.get_dimension();
        let position = player.get_position();
        let viewer = player.get_name();
        let mut desired = BTreeSet::new();
        for data in &holograms {
            let loc = &data.location;
            let distance = data.effective_visibility_distance(default_distance).max(1);
            if loc.world != world_id
                || loc.dimension.as_ref().is_some_and(|d| *d != dimension)
                || (loc.x - position.0).powi(2)
                    + (loc.y - position.1).powi(2)
                    + (loc.z - position.2).powi(2)
                    > f64::from(distance).powi(2)
            {
                continue;
            }
            let key = data.name.to_lowercase();
            desired.insert(key.clone());
            let joined =
                crate::text::legacy_ampersand_to_section(&crate::text::join_lines(&data.text));
            let resolved = PieClient::new()
                .set_placeholders(Some(&viewer), &joined)
                .await
                .map(|r| r.text)
                .unwrap_or(joined);
            if let Some(old) = view.get(&key) {
                if old.data.location != data.location
                    || old.dimension != dimension
                    || old.world != world_id
                {
                    remove(&java, vec![old.id]).await;
                    view.remove(&key);
                } else if old.data == *data && old.text == resolved && old.distance == distance {
                    continue;
                }
            }
            let id = if let Some(old) = view.get(&key) {
                old.id
            } else {
                let id = NEXT_ID.fetch_sub(1, Ordering::Relaxed);
                let angle =
                    |degrees: f32| ((degrees.rem_euclid(360.0) * 256.0 / 360.0) as u16 & 255) as u8;
                java.send_packet(ClientboundPacket::CSpawnEntity(CSpawnEntity {
                    entity_id: id,
                    entity_uuid: pumpkin_plugin_api::uuid::generate(),
                    r_type: 137,
                    position: loc.position(),
                    velocity: "[0.0,0.0,0.0]".into(),
                    pitch: angle(loc.pitch),
                    yaw: angle(loc.yaw),
                    head_yaw: angle(loc.yaw),
                    data: 0,
                }))
                .await;
                id
            };
            java.send_packet(ClientboundPacket::CSetEntityMetadata(CSetEntityMetadata {
                entity_id: id,
                metadata: metadata(data, &resolved, distance),
            }))
            .await;
            view.insert(
                key,
                Rendered {
                    id,
                    data: data.clone(),
                    text: resolved,
                    distance,
                    dimension: dimension.clone(),
                    world: world_id.clone(),
                },
            );
        }
        let ids = view
            .iter()
            .filter(|(key, _)| !desired.contains(*key))
            .map(|(_, value)| value.id)
            .collect();
        remove(&java, ids).await;
        view.retain(|key, _| desired.contains(key));
        VIEWS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(connection, view);
    }
    VIEWS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|connection, _| connected.contains(connection));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn text_encodes_network_nbt_and_legacy_style() {
        let mut bytes = vec![];
        component(&mut bytes, "\u{a7}aHello \u{a7}lworld");
        assert_eq!(bytes[0], 10);
        assert_eq!(bytes.last(), Some(&0));
        assert!(bytes.windows(5).any(|x| x == b"green"));
        assert!(bytes.windows(4).any(|x| x == b"bold"));
    }
    #[test]
    fn metadata_contains_text_and_terminator() {
        let data = HologramData::new(
            "test",
            crate::data::Location::new("world", 0., 64., 0., 0., 0.),
        );
        let bytes = metadata(&data, "Viewer A", 20);
        assert!(bytes.windows(8).any(|x| x == b"Viewer A"));
        assert_eq!(bytes.last(), Some(&255));
    }
}
