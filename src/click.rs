//! Right-clicks on holograms with actions.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use pumpkin_plugin_api::events::PlayerInteractUnknownEntityEvent;
use pumpkin_plugin_api::host::event::EntityInteractionAction;
use pumpkin_plugin_api::{EventHandler, EventRef, Player, Server};

use crate::data::HologramData;
use crate::rows::{Action, parse_action};
use crate::{bridge, packet};

/// Clients report a click once per hand, so a second one this soon is the same click.
const REPEAT: Duration = Duration::from_millis(250);
/// The client reaches 3 to 5 blocks. The hologram's size is added to this.
const REACH: f64 = 6.0;

static LAST: Mutex<BTreeMap<u64, Instant>> = Mutex::new(BTreeMap::new());

pub struct ClickHandler;

impl EventHandler<PlayerInteractUnknownEntityEvent> for ClickHandler {
    async fn handle(
        &self,
        server: Server,
        event_ref: EventRef<'_, PlayerInteractUnknownEntityEvent>,
    ) {
        let Ok(mut event) = event_ref.get() else {
            return;
        };
        let Some(java) = event.player.as_java() else {
            return;
        };
        let connection = java.get_connection_id();
        let Some(key) = packet::clicked(connection, event.entity_id) else {
            return;
        };
        if event.action == EntityInteractionAction::Attack {
            // Cancel attacks on client-side hologram hitboxes so Pumpkin does not kick the player
            // for attacking an unknown entity, and do not fire right-click actions.
            event.cancelled = true;
            let _ = event_ref.set(event);
            return;
        }
        {
            let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
            let now = Instant::now();
            last.retain(|_, at| now.duration_since(*at) < REPEAT);
            if last.contains_key(&connection) {
                return;
            }
            last.insert(connection, now);
        }
        let Some(data) = bridge::with_state(|s| s.holograms.get(&key).cloned()) else {
            return;
        };
        if !in_reach(&event.player, &data) || !may_see(&event.player, &data).await {
            return;
        }
        run(&server, &event.player, connection, &data).await;
    }
}

fn in_reach(player: &Player, data: &HologramData) -> bool {
    let world = player.get_world();
    let location = &data.location;
    let (x, y, z) = player.get_position();
    let height = f64::from(data.tallest_page());
    let above = (y - location.y).clamp(0.0, height);
    let distance =
        (x - location.x).powi(2) + (y - location.y - above).powi(2) + (z - location.z).powi(2);
    world.get_id() == location.world
        && location
            .dimension
            .as_ref()
            .is_none_or(|dimension| *dimension == world.get_dimension())
        && distance <= REACH.powi(2)
}

pub async fn may_see(player: &Player, data: &HologramData) -> bool {
    match &data.view_permission {
        Some(node) => player.has_permission(node.clone()).await,
        None => true,
    }
}

async fn run(server: &Server, player: &Player, connection: u64, data: &HologramData) {
    for raw in &data.actions {
        let action = match parse_action(raw) {
            Ok(action) => action,
            Err(error) => {
                tracing::warn!("Hologram '{}': {error}", data.name);
                continue;
            }
        };
        match action {
            Action::Message(text) => {
                let text = packet::resolve(server, player, &text).await;
                player.send_system_message(bridge::component(&text), false);
            }
            Action::Command(command) => {
                let command = packet::resolve(server, player, &command).await;
                if let Some(player) = server.get_player_by_name(&player.get_name()) {
                    server
                        .execute_command(
                            command,
                            pumpkin_plugin_api::server::CommandSender::Player(player),
                        )
                        .await;
                }
            }
            Action::Console(command) => {
                let command = packet::resolve(server, player, &command).await;
                server
                    .execute_command(command, pumpkin_plugin_api::server::CommandSender::Console)
                    .await;
            }
            Action::Teleport {
                position,
                rotation,
                world,
            } => {
                let target = match &world {
                    Some(name) => server.get_world_by_name(name),
                    None => Some(player.get_world()),
                };
                let Some(target) = target else {
                    tracing::warn!(
                        "Hologram '{}' teleports to world '{}', which is not loaded",
                        data.name,
                        world.unwrap_or_default()
                    );
                    continue;
                };
                player
                    .teleport(
                        position,
                        rotation.map(|(yaw, _)| yaw),
                        rotation.map(|(_, pitch)| pitch),
                        target,
                    )
                    .await;
            }
            Action::Sound {
                name,
                volume,
                pitch,
            } => player.play_custom_sound(
                &name,
                pumpkin_plugin_api::host::player::SoundCategory::Master,
                volume,
                pitch,
            ),
            Action::Permission { node, denied } => {
                if !player.has_permission(node).await {
                    if let Some(denied) = denied {
                        let denied = packet::resolve(server, player, &denied).await;
                        player.send_system_message(bridge::component(&denied), false);
                    }
                    return;
                }
            }
            Action::NextPage => packet::turn(connection, data, |page, pages| (page + 1) % pages),
            Action::PreviousPage => {
                packet::turn(connection, data, |page, pages| (page + pages - 1) % pages);
            }
            Action::Page(target) => {
                packet::turn(connection, data, |_, pages| target.min(pages - 1));
            }
        }
    }
}
