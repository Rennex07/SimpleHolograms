//! Pumpkin entity and persistence integration.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use crate::config::Config;
use crate::data::{Billboard, HologramData, LINE_WIDTH};
use crate::rows::{self, BlockRow, Part, PartKind};
use pumpkin_plugin_api::display::TextAlignment as WitTextAlignment;
use pumpkin_plugin_api::text::TextComponent;
use pumpkin_plugin_api::{
    BillboardMode, DisplayTransformation, Entity, EntityDisplayExt, EntityType, ItemDisplayMode,
    ItemStack, Quaternionf, Server, Vector3f, World,
};

/// Ticks between two runs of the refresh task.
pub const REFRESH_TICKS: u64 = 2;
/// Ticks between checks of who is in range, and the default text refresh.
const SWEEP_TICKS: u64 = 20;
/// Ticks between checks of the shared entities.
const RECONCILE_TICKS: u64 = 100;
/// Ticks before a coalesced dirty save flushes to disk (1 second at 20 TPS).
pub const SAVE_DEBOUNCE_TICKS: u64 = 20;

/// Hidden, persistent entity marker used to remove leftovers after an unclean shutdown.
const MARKER: &str = "[pumpkin-holograms]";

/// The whole mutable plugin state, behind one lock.
pub struct State {
    pub config: Config,
    pub data_folder: PathBuf,
    /// Keyed by lowercased name, matching `HologramManagerImpl` (`:87`, `:96`).
    pub holograms: BTreeMap<String, HologramData>,
    /// The live entities of each shared hologram with their type IDs.
    pub entities: BTreeMap<String, Vec<(i32, Entity)>>,
    /// Ticks counted by the refresh task.
    clock: u64,
    next_sweep: u64,
    /// When the text of each personalized hologram is resolved again.
    pub next_text: BTreeMap<String, u64>,
    pub server: Option<Server>,
    pub save_blocked: bool,
    pub dirty: bool,
    save_due: Option<u64>,
}

impl State {
    pub fn new(config: Config, data_folder: PathBuf) -> Self {
        Self {
            config,
            data_folder,
            holograms: BTreeMap::new(),
            entities: BTreeMap::new(),
            clock: 0,
            next_sweep: 0,
            next_text: BTreeMap::new(),
            server: None,
            save_blocked: false,
            dirty: false,
            save_due: None,
        }
    }

    /// Marks the state dirty and schedules a coalesced disk flush when `save_on_changed`
    /// is enabled (or always when `force` is true, e.g. for IPC mutations).
    pub fn mark_dirty_for_save(&mut self, force: bool) {
        self.dirty = true;
        if force || self.config.save_on_changed {
            self.save_due
                .get_or_insert(self.clock + SAVE_DEBOUNCE_TICKS);
        }
    }

    /// Whether a coalesced disk save is currently queued.
    pub fn has_pending_save(&self) -> bool {
        self.dirty && self.save_due.is_some()
    }

    /// Clears and returns `true` when a queued coalesced save is due at the current tick.
    pub fn take_due_save(&mut self) -> bool {
        if self.dirty && self.save_due.is_some_and(|due| self.clock >= due) {
            self.save_due = None;
            true
        } else {
            false
        }
    }

    /// The key a name is stored under — lowercased (`HologramManagerImpl:87`).
    pub fn key(name: &str) -> String {
        name.to_lowercase()
    }

    pub fn get(&self, name: &str) -> Option<&HologramData> {
        self.holograms.get(&Self::key(name))
    }

    /// Path of `holograms.yml` in the data folder.
    pub fn holograms_file(&self) -> PathBuf {
        self.data_folder.join(crate::store::FILE_NAME)
    }
}

/// Serializes world changes across async host calls. The tick skips updates while a command is active.
pub struct Operation;

static BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

impl Operation {
    pub fn try_start() -> Option<Self> {
        use std::sync::atomic::Ordering;
        BUSY.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .ok()
            .map(|_| Self)
    }
}

impl Drop for Operation {
    fn drop(&mut self) {
        BUSY.store(false, std::sync::atomic::Ordering::Release);
    }
}

static STATE: OnceLock<Mutex<State>> = OnceLock::new();

/// Installs the state on load. Called once per load.
pub fn init(config: Config, data_folder: PathBuf) {
    let _ = STATE.set(Mutex::new(State::new(config, data_folder)));
}

/// Runs `f` with the state lock, recovering from poisoning. The lock is not reentrant.
pub fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let cell = STATE.get_or_init(|| Mutex::new(State::new(Config::default(), PathBuf::from("."))));
    let mut guard = cell.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut guard)
}

/// Resolves a world by name. Returns `None` when it is not loaded, which the
/// original treats as "cannot be created" (`Hologram1_20_4.create:61-63`).
pub fn world(server: &Server, name: &str) -> Option<World> {
    server.get_world_by_name(name)
}

/// Removes every entity this plugin owns.
///
/// Called on unload and before a reload replays `holograms.yml`, so the world
/// is not left with duplicates.
pub fn remove_all_entities() {
    let owned = with_state(|s| {
        std::mem::take(&mut s.entities)
            .into_values()
            .flatten()
            .collect::<Vec<_>>()
    });
    for (_, entity) in owned {
        entity.remove();
    }
}

/// Removes any entity carrying this plugin's marker, in every world.
///
/// Catches entities left behind by a crash or an unclean shutdown, which
/// [`remove_all_entities`] cannot see because it only knows about entities it
/// created in this session.
pub fn sweep_marked_entities(server: &Server) -> usize {
    let mut removed = 0;
    for world in server.get_all_worlds() {
        for entity in world.get_entities() {
            if entity
                .get_custom_name()
                .is_some_and(|name| name.get_text() == MARKER)
            {
                entity.remove();
                removed += 1;
            }
        }
    }
    removed
}

fn uuid_key(uuid: pumpkin_plugin_api::uuid::Uuid) -> (u64, u64) {
    (uuid.high, uuid.low)
}

/// Checks tracked shared entities via `get_entity_by_uuid` and takes over any handle that came
/// back with its chunk. Full `world.get_entities()` sweeps are reserved for load/reload.
async fn adopt_tracked(server: &Server, only_invalid: bool) {
    if with_state(|s| s.entities.is_empty()) {
        return;
    }
    let returned = with_state(|s| {
        let mut returned = BTreeSet::new();
        let mut world_cache: BTreeMap<(String, Option<String>), Option<World>> = BTreeMap::new();
        for (key, owned) in &mut s.entities {
            if only_invalid && owned.iter().all(|(_, entity)| entity.is_valid()) {
                continue;
            }
            let Some(location) = s.holograms.get(key).map(|data| &data.location) else {
                continue;
            };
            let cache_key = (location.world.clone(), location.dimension.clone());
            let Some(world) = world_cache
                .entry(cache_key)
                .or_insert_with(|| location_world(server, location))
                .as_ref()
            else {
                continue;
            };
            for (_, entity) in owned.iter_mut() {
                let valid = entity.is_valid();
                if only_invalid && valid {
                    continue;
                }
                let known_uuid = entity.get_uuid();
                let known_key = uuid_key(known_uuid);
                let known_id = entity.get_id();
                if let Some(current) = world.get_entity_by_uuid(known_uuid)
                    && uuid_key(current.get_uuid()) == known_key
                    && (!valid || current.get_id() != known_id)
                {
                    *entity = current;
                    returned.insert(key.clone());
                }
            }
        }
        returned
    });
    resync(server, returned).await;
}

/// Reconciles tracked shared entities against their worlds without scanning every entity.
async fn reconcile(server: &Server) {
    adopt_tracked(server, false).await;
}

/// Takes over the known shared entities that came back with their chunk. Pumpkin does not save the
/// item of an item display, so this runs more often than [`reconcile`].
async fn adopt_returned(server: &Server) {
    adopt_tracked(server, true).await;
}

/// Applies the current data again, which may have changed while the chunk was unloaded.
async fn resync(server: &Server, keys: BTreeSet<String>) {
    for key in keys {
        if let Some(data) = with_state(|s| s.holograms.get(&key).cloned()) {
            sync(server, &data).await;
        }
    }
}

pub fn component(text: &str) -> TextComponent {
    TextComponent::from_json(&crate::text::component_json(text))
        .unwrap_or_else(|_| TextComponent::text(text))
}

/// Looks a block up in the server's registry.
pub fn block_state(block: &BlockRow) -> Option<u16> {
    pumpkin_plugin_api::host::world::resolve_block_state(&block.name, &block.properties)
}

/// The parts of a shared hologram, without blocks the server does not know.
fn shared_parts(data: &HologramData) -> Vec<Part> {
    let mut parts = rows::layout(&data.text, data.scale).parts;
    parts.retain(|part| match &part.kind {
        PartKind::Block(block) => block_state(block).is_some(),
        _ => true,
    });
    parts
}

/// Spawns the entities for `data` and applies every descriptor.
pub async fn spawn(
    server: &Server,
    data: &HologramData,
    default_visibility: i32,
) -> Option<Vec<(i32, Entity)>> {
    let world = location_world(server, &data.location)?;
    let mut entities = Vec::new();
    for part in shared_parts(data) {
        let entity = world
            .spawn_entity(
                match part.kind {
                    PartKind::Text(_) => EntityType::TextDisplay,
                    PartKind::Item(_) => EntityType::ItemDisplay,
                    PartKind::Block(_) => EntityType::BlockDisplay,
                },
                part_position(data, &part),
            )
            .await;
        // Real entities tick, unlike upstream's packet-only displays.
        entity.set_has_gravity(false);
        entity.set_custom_name(TextComponent::text(MARKER));
        entity.set_custom_name_visible(false);
        apply(
            server,
            data,
            &part,
            &entity,
            Some(&world),
            false,
            default_visibility,
        )
        .await;
        entities.push((part.kind.entity_type(), entity));
    }
    Some(entities)
}

fn part_position(data: &HologramData, part: &Part) -> (f64, f64, f64) {
    let (x, y, z) = data.location.position();
    (x, y + f64::from(part.offset), z)
}

pub fn location_world(server: &Server, location: &crate::data::Location) -> Option<World> {
    match &location.dimension {
        Some(dimension) => server
            .get_all_worlds()
            .into_iter()
            .find(|world| world.get_id() == location.world && world.get_dimension() == *dimension),
        None => world(server, &location.world),
    }
}

/// Pushes every descriptor value from `data` onto the entity of one part.
///
/// Mirrors `Hologram1_20_4.update` (`:89-188`).
async fn apply(
    server: &Server,
    data: &HologramData,
    part: &Part,
    entity: &Entity,
    target_world: Option<&World>,
    ensure_position: bool,
    default_visibility: i32,
) {
    let Some(display) = entity.as_display() else {
        tracing::warn!("hologram '{}' is not a display; skipping update", data.name);
        return;
    };
    let (translation, scale) = match &part.kind {
        PartKind::Text(_) => (data.translation, data.scale),
        PartKind::Item(item) => (data.translation, data.sized(item.size)),
        PartKind::Block(block) => data.block_transform(block.size),
    };
    // A block that turned with the viewer would always show the same face.
    let billboard = if matches!(part.kind, PartKind::Block(_)) {
        Billboard::Fixed
    } else {
        data.billboard
    };

    // The original always sends an identity interpolation start and its own
    // duration (`Hologram1_20_4.java:74-78`). A duration of 0 means no
    // interpolation, so a moved hologram snaps rather than sliding.
    display.set_interpolation_duration(0);
    display.set_interpolation_start(0);

    display.set_billboard(match billboard {
        Billboard::Fixed => BillboardMode::Fixed,
        Billboard::Vertical => BillboardMode::Vertical,
        Billboard::Horizontal => BillboardMode::Horizontal,
        Billboard::Center => BillboardMode::Center,
    });

    display.set_transformation(DisplayTransformation {
        translation: Vector3f {
            x: translation.0,
            y: translation.1,
            z: translation.2,
        },
        scale: Vector3f {
            x: scale.0,
            y: scale.1,
            z: scale.2,
        },
        // Two identity quaternions, as the original passes
        // (`Hologram1_20_4.java:174-179`) — i.e. no display rotation.
        left_rotation: Quaternionf {
            x: 0.0,
            y: 0.0,
            z: 0.0,
            w: 1.0,
        },
        right_rotation: Quaternionf {
            x: 0.0,
            y: 0.0,
            z: 0.0,
            w: 1.0,
        },
    });

    display.set_shadow_radius(data.shadow_radius);
    display.set_shadow_strength(data.shadow_strength);

    // View range is a client multiplier, not a per-player distance gate.
    display.set_view_range(data.effective_visibility_distance(default_visibility) as f32);

    display.set_brightness(data.brightness_argb().unwrap_or(-1));

    // Position and rotation. Upstream uses `setPosRaw`/`setYRot`/`setXRot`
    // (`Hologram1_20_4:101-103`); on a real entity that is `teleport`.
    if ensure_position && let Some(target_world) = target_world {
        let target_pos = part_position(data, part);
        let entity_world = entity.get_world();
        let same_world = entity_world.get_id() == target_world.get_id()
            && entity_world.get_dimension() == target_world.get_dimension();
        if !same_world {
            if let Some(world) = location_world(server, &data.location) {
                entity.teleport(target_pos, world).await;
            }
        } else if entity.get_position() != target_pos {
            entity.teleport(target_pos, entity_world).await;
        }
    }
    entity.set_rotation(data.location.yaw, data.location.pitch);

    match &part.kind {
        PartKind::Text(text) => {
            let Some(display) = entity.as_text_display() else {
                return;
            };
            // Text (`Hologram1_20_4.update:106-148`, `Hologram.getShownText:350-358`).
            display.set_line_width(LINE_WIDTH);
            display.set_background(data.background_argb() as i32);
            display.set_shadow(data.text_shadow);
            display.set_see_through(data.see_through);
            display.set_alignment(match data.text_alignment {
                crate::data::TextAlignment::Left => WitTextAlignment::Left,
                crate::data::TextAlignment::Right => WitTextAlignment::Right,
                crate::data::TextAlignment::Center => WitTextAlignment::Center,
            });
            display.set_text(component(text));
        }
        PartKind::Item(item) => {
            let Some(display) = entity.as_item_display() else {
                return;
            };
            let stack = ItemStack::new(&item.name, 1);
            if item.model.is_some() {
                stack.set_item_model(item.model.clone()).await;
            }
            if item.glint {
                stack.set_enchantment_glint_override(Some(true)).await;
            }
            display.set_item(Some(stack)).await;
            display.set_item_display_mode(item_mode(data.item_display));
        }
        PartKind::Block(block) => {
            if let (Some(display), Some(state)) = (entity.as_block_display(), block_state(block)) {
                display.set_block_state_id(state);
            }
        }
    }
}

fn item_mode(mode: crate::data::ItemDisplay) -> ItemDisplayMode {
    use crate::data::ItemDisplay as Mode;
    match mode {
        Mode::None => ItemDisplayMode::None,
        Mode::ThirdPersonLeft => ItemDisplayMode::ThirdpersonLefthand,
        Mode::ThirdPersonRight => ItemDisplayMode::ThirdpersonRighthand,
        Mode::FirstPersonLeft => ItemDisplayMode::FirstpersonLefthand,
        Mode::FirstPersonRight => ItemDisplayMode::FirstpersonRighthand,
        Mode::Head => ItemDisplayMode::Head,
        Mode::Gui => ItemDisplayMode::Gui,
        Mode::Ground => ItemDisplayMode::Ground,
        Mode::Fixed => ItemDisplayMode::Fixed,
    }
}

/// Brings the world in line with `data`: spawns the entities if there are none or the rows need
/// other ones, otherwise re-applies every descriptor.
///
/// The single entry point every command path uses after mutating data.
pub async fn sync(server: &Server, data: &HologramData) {
    // Also for shared holograms, which may have been personalized before.
    crate::packet::request_refresh();
    if crate::packet::personalized(data) {
        despawn(&data.name);
        return;
    }
    let key = State::key(&data.name);
    let default_visibility = with_state(|s| s.config.visibility_distance);

    let parts = shared_parts(data);
    let mut entities = with_state(|s| s.entities.remove(&key));
    if let Some(current) = &entities
        && !current
            .iter()
            .map(|(kind, _)| *kind)
            .eq(parts.iter().map(|part| part.kind.entity_type()))
    {
        for (_, entity) in entities.take().unwrap_or_default() {
            entity.remove();
        }
    }
    let entities = match entities {
        Some(entities) => {
            let target_world = location_world(server, &data.location);
            for ((_, entity), part) in entities.iter().zip(&parts) {
                apply(
                    server,
                    data,
                    part,
                    entity,
                    target_world.as_ref(),
                    true,
                    default_visibility,
                )
                .await;
            }
            entities
        }
        None => match spawn(server, data, default_visibility).await {
            Some(entities) => entities,
            None => {
                tracing::warn!(
                    "Could not create hologram '{}': world '{}' is not loaded",
                    data.name,
                    data.location.world
                );
                return;
            }
        },
    };
    with_state(|s| s.entities.insert(key, entities));
}

/// Ticks between two text refreshes, or `None` when nothing in the hologram can change by itself.
fn text_interval(data: &HologramData, config: &Config) -> Option<u64> {
    let mut interval = None;
    for row in data.rows().filter(|row| row.contains('%')) {
        let own = u64::try_from(data.update_text_interval)
            .ok()
            .filter(|ticks| *ticks > 0)
            .unwrap_or(SWEEP_TICKS);
        let row = rows::animation_interval(row, &config.animations).map_or(own, |a| a.min(own));
        interval = Some(interval.map_or(row, |known: u64| known.min(row)));
    }
    interval.or_else(|| data.view_permission.is_some().then_some(SWEEP_TICKS))
}

/// Redraws the holograms whose text is due, flushes coalesced saves, and checks who is in range
/// once per second.
pub async fn refresh(server: &Server) {
    let tick = with_state(|s| s.clock);
    if tick.is_multiple_of(RECONCILE_TICKS) {
        reconcile(server).await;
    } else if tick.is_multiple_of(SWEEP_TICKS) {
        adopt_returned(server).await;
    }
    let requested = crate::packet::take_request();
    let (flush_save, work) = with_state(|s| {
        s.clock += REFRESH_TICKS;
        let clock = s.clock;
        let flush_save = s.take_due_save();
        let mut due = BTreeSet::new();
        for (key, data) in &s.holograms {
            if crate::packet::personalized(data)
                && s.next_text.get(key).is_none_or(|next| *next <= clock)
                && let Some(interval) = text_interval(data, &s.config)
            {
                s.next_text.insert(key.clone(), clock + interval);
                due.insert(key.clone());
            }
        }
        let full_pass = requested || clock >= s.next_sweep;
        if !full_pass && due.is_empty() {
            return (flush_save, None);
        }
        if full_pass {
            s.next_sweep = clock + SWEEP_TICKS;
        }
        let holograms: Vec<_> = if full_pass {
            s.holograms
                .iter()
                .filter(|(_, data)| crate::packet::personalized(data))
                .map(|(key, data)| crate::packet::Entry {
                    key: key.clone(),
                    data: data.clone(),
                })
                .collect()
        } else {
            due.iter()
                .filter_map(|key| {
                    s.holograms
                        .get(key)
                        .filter(|data| crate::packet::personalized(data))
                        .map(|data| crate::packet::Entry {
                            key: key.clone(),
                            data: data.clone(),
                        })
                })
                .collect()
        };
        (
            flush_save,
            Some((
                holograms,
                due,
                full_pass,
                s.config.visibility_distance,
                s.config.animations.clone(),
                clock,
            )),
        )
    });
    if flush_save {
        save_to_disk();
    }
    let Some((holograms, due, full_pass, default_distance, animations, clock)) = work else {
        return;
    };
    if holograms.is_empty() && !crate::packet::has_active_state() {
        return;
    }
    crate::packet::refresh(
        server,
        crate::packet::Pass {
            holograms: &holograms,
            due: &due,
            full_pass,
            default_distance,
            animations: &animations,
            clock,
        },
    )
    .await;
}

/// Marks state dirty and schedules a coalesced disk save.
pub fn mark_dirty_for_save(force: bool) {
    with_state(|s| s.mark_dirty_for_save(force));
}

/// Despawns a hologram's entities and forgets them.
pub fn despawn(name: &str) {
    let entities = with_state(|s| s.entities.remove(&State::key(name)));
    for (_, entity) in entities.into_iter().flatten() {
        entity.remove();
    }
}

/// Re-reads `holograms.yml`, spawning an entity for each hologram.
///
/// Reload validates the complete file before removing existing entities.
pub async fn load_from_disk(server: &Server, initial: bool) -> bool {
    let (mut report, path) = with_state(|s| {
        let path = s.holograms_file();
        let world_names = server
            .get_all_worlds()
            .iter()
            .map(|w| w.get_id())
            .collect::<Vec<_>>();
        (
            crate::store::load(&path, move |w| world_names.iter().any(|n| n == w)),
            path,
        )
    });

    for data in &report.holograms {
        if location_world(server, &data.location).is_none() {
            report.warnings.push(format!(
                "Could not load hologram '{}': world or dimension is not loaded",
                data.name
            ));
            report.save_blocked = true;
        }
    }

    for warning in &report.warnings {
        tracing::warn!("{warning}");
    }
    if report.save_blocked && !initial {
        with_state(|s| s.save_blocked = true);
        tracing::warn!(
            "Reload refused: holograms.yml was not fully loaded; existing state was retained"
        );
        return false;
    }
    if report.holograms.is_empty() && report.warnings.is_empty() {
        tracing::debug!("No holograms to load from {}", path.display());
    }

    if !initial {
        crate::packet::clear(server).await;
        remove_all_entities();
        sweep_marked_entities(server);
    }
    crate::packet::request_refresh();
    with_state(|s| {
        s.holograms.clear();
        s.next_text.clear();
        s.save_blocked = report.save_blocked;
        s.dirty = false;
        s.save_due = None;
    });
    let default_visibility = with_state(|s| s.config.visibility_distance);
    for data in report.holograms {
        let key = State::key(&data.name);
        if crate::packet::personalized(&data) {
            with_state(|s| s.holograms.insert(key, data));
            continue;
        }
        match spawn(server, &data, default_visibility).await {
            Some(entities) => with_state(|s| {
                s.entities.insert(key.clone(), entities);
                s.holograms.insert(key, data);
            }),
            None => {
                tracing::warn!(
                    "Could not create hologram '{}': world '{}' is not loaded",
                    data.name,
                    data.location.world
                );
                with_state(|s| s.save_blocked = true);
            }
        }
    }
    let count = with_state(|s| s.holograms.len());
    tracing::info!("Loaded {count} holograms");
    if with_state(|s| s.save_blocked) {
        tracing::warn!(
            "Hologram changes and saving are disabled until the storage problem is corrected and reloaded"
        );
    }
    true
}

/// Writes every hologram to `holograms.yml`.
pub fn save_to_disk() -> bool {
    if with_state(|s| s.save_blocked) {
        tracing::warn!("Refusing to overwrite an incompletely loaded holograms.yml");
        return false;
    }
    let (holograms, path) = with_state(|s| {
        (
            s.holograms.values().cloned().collect::<Vec<_>>(),
            s.holograms_file(),
        )
    });
    match crate::store::save(&path, &holograms) {
        Ok(()) => {
            with_state(|s| {
                s.dirty = false;
                s.save_due = None;
            });
            tracing::debug!("Saved {} holograms to {}", holograms.len(), path.display());
            true
        }
        Err(error) => {
            tracing::warn!("Could not save holograms to {}: {error}", path.display());
            false
        }
    }
}

/// Replaces the config and rewrites `config.yml` when it was missing.
pub fn load_config(data_folder: &std::path::Path) -> Config {
    let path = data_folder.join("config.yml");
    let source = std::fs::read_to_string(&path)
        .unwrap_or_else(|_| crate::config::DEFAULT_CONFIG.to_string());
    let config = Config::parse(&source);
    if !path.exists() {
        let _ = std::fs::create_dir_all(data_folder);
        if let Err(error) = std::fs::write(&path, crate::config::DEFAULT_CONFIG) {
            tracing::warn!("Could not write {}: {error}", path.display());
        }
    }
    config
}

/// Writes the embedded default config. Used when a reload finds no file.
pub fn write_default_config(data_folder: &std::path::Path) {
    let path = data_folder.join("config.yml");
    if !path.exists() {
        let _ = std::fs::create_dir_all(data_folder);
        let _ = std::fs::write(&path, crate::config::DEFAULT_CONFIG);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dirty_save_coalesces_bursts_and_respects_save_on_changed() {
        let mut state = State::new(Config::default(), PathBuf::from("."));
        state.clock = 10;

        // Burst of 20 edits within the same window schedules exactly one flush.
        for _ in 0..20 {
            state.mark_dirty_for_save(false);
        }
        assert!(state.dirty);
        assert!(state.has_pending_save());
        assert_eq!(state.save_due, Some(10 + SAVE_DEBOUNCE_TICKS));

        // Later edits inside the window do not push back the deadline (no starvation).
        state.clock = 20;
        state.mark_dirty_for_save(false);
        assert_eq!(state.save_due, Some(10 + SAVE_DEBOUNCE_TICKS));
        assert!(!state.take_due_save());

        // Flush fires once when the deadline is reached.
        state.clock = 10 + SAVE_DEBOUNCE_TICKS;
        assert!(state.take_due_save());
        assert!(!state.take_due_save());
        assert!(!state.has_pending_save());

        // With save_on_changed disabled, non-forced edits stay dirty without scheduling a flush.
        state.dirty = false;
        state.config.save_on_changed = false;
        state.mark_dirty_for_save(false);
        assert!(state.dirty);
        assert!(!state.has_pending_save());
        assert!(!state.take_due_save());

        // Forced edits (IPC) still coalesce and schedule a flush even when save_on_changed is false.
        for _ in 0..10 {
            state.mark_dirty_for_save(true);
        }
        assert!(state.has_pending_save());
        assert_eq!(state.save_due, Some(state.clock + SAVE_DEBOUNCE_TICKS));
        state.clock += SAVE_DEBOUNCE_TICKS;
        assert!(state.take_due_save());
        assert!(!state.has_pending_save());
    }
}
