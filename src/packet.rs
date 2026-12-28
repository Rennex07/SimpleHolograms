//! Holograms drawn separately for each Java viewer.
//!
//! The display entities exist only on the client, so every viewer has their own text and page.

use crate::bridge;
use crate::data::{Billboard, HologramData, LINE_WIDTH, TextAlignment};
use crate::rows::{self, Animations, ItemRow, PartKind};
use pumpkin_pie::PieClient;
use pumpkin_plugin_api::{
    JavaMinecraftVersion, JavaPlayer, Player, Server,
    java_packets::{CRemoveEntities, CSetEntityMetadata, CSpawnEntity, ClientboundPacket},
};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{
    Mutex, MutexGuard,
    atomic::{AtomicBool, AtomicI32, Ordering},
};

/// Entity type ID of the invisible click target on Java 26.4.
const INTERACTION: i32 = 72;
/// Item components on Java 26.4.
const ITEM_MODEL: i32 = 10;
const GLINT_OVERRIDE: i32 = 21;

#[derive(Clone, PartialEq)]
struct Place {
    entity_type: i32,
    position: (f64, f64, f64),
}

struct Sent {
    id: i32,
    place: Place,
    metadata: Vec<u8>,
}

struct Rendered {
    data: HologramData,
    page: usize,
    distance: i32,
    dimension: String,
    world: String,
    texts: Vec<String>,
    entities: Vec<Sent>,
}

type Views = BTreeMap<u64, BTreeMap<String, Rendered>>;
static VIEWS: Mutex<Views> = Mutex::new(BTreeMap::new());
/// Click targets by connection and entity ID, with the key of their hologram.
static CLICKS: Mutex<BTreeMap<(u64, i32), String>> = Mutex::new(BTreeMap::new());
/// The page each viewer turned to. Absent means the first page.
static PAGES: Mutex<BTreeMap<(u64, String), usize>> = Mutex::new(BTreeMap::new());
/// Set when something other than the clock asks for a redraw.
static CHANGED: AtomicBool = AtomicBool::new(false);
static NEXT_ID: AtomicI32 = AtomicI32::new(-1_000_000_000);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether viewers can see different things, which a shared entity cannot show.
pub fn personalized(data: &HologramData) -> bool {
    !data.actions.is_empty()
        || !data.more_pages.is_empty()
        || data.view_permission.is_some()
        || data.text.iter().any(|line| line.contains('%'))
}

pub fn request_refresh() {
    CHANGED.store(true, Ordering::Relaxed);
}

pub fn take_request() -> bool {
    CHANGED.swap(false, Ordering::Relaxed)
}

pub fn clicked(connection: u64, entity: i32) -> Option<String> {
    lock(&CLICKS).get(&(connection, entity)).cloned()
}

/// Moves one viewer to the page `choose` picks from the current page and the page count.
pub fn turn(connection: u64, data: &HologramData, choose: impl FnOnce(usize, usize) -> usize) {
    let pages = data.page_count();
    let mut turned = lock(&PAGES);
    let page = turned
        .entry((connection, data.name.to_lowercase()))
        .or_default();
    *page = choose((*page).min(pages - 1), pages);
    drop(turned);
    request_refresh();
}

/// Sends every viewer of a hologram to one page.
pub fn turn_all(server: &Server, data: &HologramData, page: usize) {
    for player in server.get_all_players() {
        if let Some(java) = player.as_java() {
            turn(java.get_connection_id(), data, |_, _| page);
        }
    }
}

/// Fills in PumpkinPIE placeholders for `player`, then the few this plugin knows itself.
pub async fn resolve(server: &Server, player: &Player, text: &str) -> String {
    if !text.contains('%') {
        return text.to_string();
    }
    let name = player.get_name();
    let mut out = PieClient::new()
        .set_placeholders(Some(&name), text)
        .await
        .map_or_else(|_| text.to_string(), |resolved| resolved.text);
    if out.contains('%') {
        for token in ["%player_name%", "%player%"] {
            out = out.replace(token, &name);
        }
        if out.contains("%online%") {
            out = out.replace("%online%", &server.get_all_players().len().to_string());
        }
        if out.contains("%world%") {
            out = out.replace("%world%", &player.get_world().get_id());
        }
    }
    out
}

fn varint(out: &mut Vec<u8>, value: i32) {
    let mut n = value as u32;
    while n >= 128 {
        out.push((n as u8 & 127) | 128);
        n >>= 7;
    }
    out.push(n as u8);
}

fn float(out: &mut Vec<u8>, index: u8, value: f32) {
    out.extend_from_slice(&[index, 3]);
    out.extend_from_slice(&value.to_be_bytes());
}

fn vector(out: &mut Vec<u8>, index: u8, value: (f32, f32, f32)) {
    out.extend_from_slice(&[index, 39]);
    for value in [value.0, value.1, value.2] {
        out.extend_from_slice(&value.to_be_bytes());
    }
}

/// What makes one display different from the others of its hologram.
enum Content<'a> {
    /// An encoded text component.
    Text(&'a [u8]),
    Item(&'a ItemRow),
    /// A block state ID with the size of the block.
    Block(u16, f32),
}

/// Tracked-data indices and serializer IDs are pinned to Java 26.4.
fn metadata(data: &HologramData, content: &Content, distance: i32) -> Vec<u8> {
    let (translation, scale) = match content {
        Content::Text(_) => (data.translation, data.scale),
        Content::Item(item) => (data.translation, data.sized(item.size)),
        Content::Block(_, size) => data.block_transform(*size),
    };
    let billboard = if matches!(content, Content::Block(..)) {
        Billboard::Fixed
    } else {
        data.billboard
    };
    let mut out = vec![5, 8, 1];
    vector(&mut out, 11, translation);
    vector(&mut out, 12, scale);
    out.extend_from_slice(&[
        15,
        0,
        match billboard {
            Billboard::Fixed => 0,
            Billboard::Vertical => 1,
            Billboard::Horizontal => 2,
            Billboard::Center => 3,
        },
        16,
        1,
    ]);
    varint(&mut out, data.brightness_argb().unwrap_or(-1));
    float(&mut out, 17, (distance as f32 / 64.0).max(1.0));
    float(&mut out, 18, data.shadow_radius);
    float(&mut out, 19, data.shadow_strength);
    match content {
        Content::Text(component) => {
            out.extend_from_slice(&[23, 5]);
            out.extend_from_slice(component);
            for (index, value) in [(24, LINE_WIDTH), (25, data.background_argb() as i32)] {
                out.extend_from_slice(&[index, 1]);
                varint(&mut out, value);
            }
            let flags = u8::from(data.text_shadow)
                | (u8::from(data.see_through) << 1)
                | match data.text_alignment {
                    TextAlignment::Center => 0,
                    TextAlignment::Left => 8,
                    TextAlignment::Right => 16,
                };
            out.extend_from_slice(&[26, 0, 255, 27, 0, flags]);
        }
        Content::Item(item) => {
            out.extend_from_slice(&[23, 7, 1]);
            varint(&mut out, item.id);
            out.push(u8::from(item.model.is_some()) + u8::from(item.glint));
            out.push(0);
            if let Some(model) = &item.model {
                varint(&mut out, ITEM_MODEL);
                varint(&mut out, model.len() as i32);
                out.extend_from_slice(model.as_bytes());
            }
            if item.glint {
                varint(&mut out, GLINT_OVERRIDE);
                out.push(1);
            }
            out.extend_from_slice(&[24, 0, data.item_display as u8]);
        }
        Content::Block(state, _) => {
            out.extend_from_slice(&[23, 14]);
            varint(&mut out, i32::from(*state));
        }
    }
    out.push(255);
    out
}

fn click_metadata(width: f32, height: f32) -> Vec<u8> {
    let mut out = Vec::new();
    float(&mut out, 8, width);
    float(&mut out, 9, height);
    out.extend_from_slice(&[10, 8, 1, 255]);
    out
}

async fn remove(java: &JavaPlayer, ids: Vec<i32>) {
    if ids.is_empty() {
        return;
    }
    {
        let connection = java.get_connection_id();
        let mut clicks = lock(&CLICKS);
        for id in &ids {
            clicks.remove(&(connection, *id));
        }
    }
    java.send_packet(ClientboundPacket::CRemoveEntities(CRemoveEntities {
        entity_ids: ids,
    }))
    .await;
}

fn ids(rendered: &Rendered) -> impl Iterator<Item = i32> + '_ {
    rendered.entities.iter().map(|entity| entity.id)
}

pub async fn clear(server: &Server) {
    let views = std::mem::take(&mut *lock(&VIEWS));
    for player in server.get_all_players() {
        if let Some(java) = player.as_java()
            && let Some(view) = views.get(&java.get_connection_id())
        {
            remove(&java, view.values().flat_map(ids).collect()).await;
        }
    }
    lock(&CLICKS).clear();
}

/// One pass over the viewers.
pub struct Pass<'a> {
    pub holograms: &'a [HologramData],
    /// Keys whose text may have changed since the last pass.
    pub due: &'a BTreeSet<String>,
    pub default_distance: i32,
    pub animations: &'a Animations,
    pub clock: u64,
}

fn in_range(
    data: &HologramData,
    world: &str,
    dimension: &str,
    at: (f64, f64, f64),
    far: i32,
) -> bool {
    let loc = &data.location;
    loc.world == world
        && loc.dimension.as_ref().is_none_or(|d| d == dimension)
        && (loc.x - at.0).powi(2) + (loc.y - at.1).powi(2) + (loc.z - at.2).powi(2)
            <= f64::from(far).powi(2)
}

pub async fn refresh(server: &Server, pass: Pass<'_>) {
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
        let mut view = lock(&VIEWS).remove(&connection).unwrap_or_default();
        let world = player.get_world();
        let world_id = world.get_id();
        let dimension = world.get_dimension();
        let position = player.get_position();
        let mut visible = BTreeSet::new();
        for data in pass.holograms {
            let distance = data
                .effective_visibility_distance(pass.default_distance)
                .max(1);
            if !in_range(data, &world_id, &dimension, position, distance) {
                continue;
            }
            let key = data.name.to_lowercase();
            let page = lock(&PAGES)
                .get(&(connection, key.clone()))
                .copied()
                .unwrap_or_default()
                .min(data.page_count() - 1);
            let old = view.get(&key).filter(|old| {
                old.data == *data
                    && old.page == page
                    && old.distance == distance
                    && old.dimension == dimension
                    && old.world == world_id
            });
            if old.is_some() && !pass.due.contains(&key) {
                visible.insert(key);
                continue;
            }
            if !crate::click::may_see(&player, data).await {
                continue;
            }
            visible.insert(key.clone());

            let layout = rows::layout(data.page(page), data.scale);
            let mut texts = Vec::new();
            for part in &layout.parts {
                if let PartKind::Text(text) = &part.kind {
                    let text = rows::animate(text, pass.animations, pass.clock)
                        .replace("%page%", &(page + 1).to_string())
                        .replace("%pages%", &data.page_count().to_string());
                    texts.push(resolve(server, &player, &text).await);
                }
            }
            if old.is_some_and(|old| old.texts == texts) {
                continue;
            }

            let base = data.location.position();
            let mut next = Vec::new();
            let mut text = texts.iter();
            for part in &layout.parts {
                let metadata = match &part.kind {
                    PartKind::Text(_) => {
                        let component = bridge::component(text.next().map_or("", String::as_str));
                        metadata(data, &Content::Text(&component.encode()), distance)
                    }
                    PartKind::Item(item) => metadata(data, &Content::Item(item), distance),
                    PartKind::Block(block) => match bridge::block_state(block) {
                        Some(state) => metadata(data, &Content::Block(state, block.size), distance),
                        None => continue,
                    },
                };
                next.push((
                    Place {
                        entity_type: part.kind.entity_type(),
                        position: (base.0, base.1 + f64::from(part.offset), base.2),
                    },
                    metadata,
                ));
            }
            if !data.actions.is_empty() {
                next.push((
                    Place {
                        entity_type: INTERACTION,
                        position: base,
                    },
                    click_metadata(layout.width.clamp(0.75, 3.0), layout.height.max(0.25)),
                ));
            }

            let previous = view.remove(&key);
            let entities = match previous {
                Some(previous) if same_places(&previous, &next, data, &world_id, &dimension) => {
                    let mut entities = previous.entities;
                    for (entity, (_, metadata)) in entities.iter_mut().zip(next) {
                        if entity.metadata != metadata {
                            send_metadata(&java, entity.id, &metadata).await;
                            entity.metadata = metadata;
                        }
                    }
                    entities
                }
                previous => {
                    if let Some(previous) = &previous {
                        remove(&java, ids(previous).collect()).await;
                    }
                    let mut entities = Vec::with_capacity(next.len());
                    for (place, metadata) in next {
                        let id = NEXT_ID.fetch_sub(1, Ordering::Relaxed);
                        if place.entity_type == INTERACTION {
                            lock(&CLICKS).insert((connection, id), key.clone());
                        }
                        spawn(&java, id, &place, data).await;
                        send_metadata(&java, id, &metadata).await;
                        entities.push(Sent {
                            id,
                            place,
                            metadata,
                        });
                    }
                    entities
                }
            };
            view.insert(
                key,
                Rendered {
                    data: data.clone(),
                    page,
                    distance,
                    dimension: dimension.clone(),
                    world: world_id.clone(),
                    texts,
                    entities,
                },
            );
        }
        let gone = view
            .iter()
            .filter(|(key, _)| !visible.contains(*key))
            .flat_map(|(_, rendered)| ids(rendered))
            .collect();
        remove(&java, gone).await;
        view.retain(|key, _| visible.contains(key));
        lock(&VIEWS).insert(connection, view);
    }
    lock(&VIEWS).retain(|connection, _| connected.contains(connection));
    lock(&CLICKS).retain(|(connection, _), _| connected.contains(connection));
    lock(&PAGES).retain(|(connection, _), _| connected.contains(connection));
}

fn same_places(
    old: &Rendered,
    next: &[(Place, Vec<u8>)],
    data: &HologramData,
    world: &str,
    dimension: &str,
) -> bool {
    old.world == world
        && old.dimension == dimension
        && old.data.location == data.location
        && old.entities.len() == next.len()
        && old
            .entities
            .iter()
            .zip(next)
            .all(|(entity, (place, _))| entity.place == *place)
}

async fn spawn(java: &JavaPlayer, id: i32, place: &Place, data: &HologramData) {
    let angle = |degrees: f32| ((degrees.rem_euclid(360.0) * 256.0 / 360.0) as u16 & 255) as u8;
    let location = &data.location;
    java.send_packet(ClientboundPacket::CSpawnEntity(CSpawnEntity {
        entity_id: id,
        entity_uuid: pumpkin_plugin_api::uuid::generate(),
        r_type: place.entity_type,
        position: place.position,
        velocity: "[0.0,0.0,0.0]".into(),
        pitch: angle(location.pitch),
        yaw: angle(location.yaw),
        head_yaw: angle(location.yaw),
        data: 0,
    }))
    .await;
}

async fn send_metadata(java: &JavaPlayer, id: i32, metadata: &[u8]) {
    java.send_packet(ClientboundPacket::CSetEntityMetadata(CSetEntityMetadata {
        entity_id: id,
        metadata: metadata.to_vec(),
    }))
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rows::Row;

    fn hologram() -> HologramData {
        HologramData::new(
            "test",
            crate::data::Location::new("world", 0., 64., 0., 0., 0.),
        )
    }

    #[test]
    fn text_metadata_carries_the_component() {
        let bytes = metadata(&hologram(), &Content::Text(b"\x08\x00\x01x"), 20);
        assert!(bytes.windows(6).any(|x| x == b"\x17\x05\x08\x00\x01x"));
        assert_eq!(bytes.last(), Some(&255));
    }

    #[test]
    fn item_metadata_follows_the_slot_format() {
        let Ok(Row::Item(item)) = rows::parse("#ITEM:stone glint model=a:b") else {
            panic!("not an item");
        };
        let bytes = metadata(&hologram(), &Content::Item(&item), 20);
        // Index, serializer, count, item 1, two components added, none removed.
        let slot = [
            23, 7, 1, 1, 2, 0, 10, 3, b'a', b':', b'b', 21, 1, 24, 0, 8, 255,
        ];
        assert!(bytes.ends_with(&slot), "{bytes:?}");
    }

    #[test]
    fn block_metadata_has_the_state_and_does_not_turn() {
        let bytes = metadata(&hologram(), &Content::Block(300, 0.5), 20);
        assert!(bytes.ends_with(&[23, 14, 0xac, 0x02, 255]));
        assert!(bytes.windows(3).any(|x| x == [15, 0, 0]));
    }

    #[test]
    fn only_static_holograms_are_shared() {
        assert!(!personalized(&hologram()));
        let mut data = hologram();
        data.text = vec!["#ITEM:stone".into()];
        assert!(!personalized(&data));
        data.text.push("%online%".into());
        assert!(personalized(&data));
        let mut data = hologram();
        data.actions.push("NEXT_PAGE".into());
        assert!(personalized(&data));
        let mut data = hologram();
        data.view_permission = Some("vip".into());
        assert!(personalized(&data));
        let mut data = hologram();
        data.more_pages.push(vec!["two".into()]);
        assert!(personalized(&data));
    }
}
