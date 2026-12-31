//! Hologram rows, their placement, animations and click actions.

use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

/// Item names of Minecraft 26.4, where the line number is the network ID.
const ITEMS: &str = include_str!("items.txt");

/// The height of one text line at normal size: ten font pixels of 1/40 block.
const LINE_HEIGHT: f32 = 0.25;
const DEFAULT_SIZE: f32 = 0.5;
const MAX_SIZE: f32 = 16.0;

#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    Text(String),
    Item(ItemRow),
    Block(BlockRow),
    Space(f32),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ItemRow {
    /// Without the `minecraft:` namespace.
    pub name: String,
    pub id: i32,
    pub model: Option<String>,
    pub glint: bool,
    pub size: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BlockRow {
    pub name: String,
    pub properties: Vec<(String, String)>,
    pub size: f32,
}

pub fn item_names() -> impl Iterator<Item = &'static str> {
    ITEMS.lines()
}

fn item_ids() -> &'static HashMap<&'static str, i32> {
    static INDEX: OnceLock<HashMap<&'static str, i32>> = OnceLock::new();
    INDEX.get_or_init(|| {
        ITEMS
            .lines()
            .enumerate()
            .filter_map(|(id, name)| i32::try_from(id).ok().map(|id| (name, id)))
            .collect()
    })
}

fn item_id(name: &str) -> Option<i32> {
    item_ids().get(name).copied()
}

fn tagged<'a>(line: &'a str, tag: &str) -> Option<&'a str> {
    let head = line.get(..tag.len())?;
    head.eq_ignore_ascii_case(tag).then(|| &line[tag.len()..])
}

/// Reads one stored line. `Err` explains a display row that cannot be shown.
pub fn parse(line: &str) -> Result<Row, String> {
    let trimmed = line.trim();
    if let Some(rest) = tagged(trimmed, "#ITEM:") {
        return parse_item(rest).map(Row::Item);
    }
    if let Some(rest) = tagged(trimmed, "#BLOCK:") {
        return parse_block(rest).map(Row::Block);
    }
    if let Some(rest) = tagged(trimmed, "#SPACE") {
        let height = match rest.strip_prefix(':') {
            Some(height) => size(height)?,
            None if rest.is_empty() => LINE_HEIGHT,
            None => return Ok(Row::Text(line.to_string())),
        };
        return Ok(Row::Space(height));
    }
    Ok(Row::Text(line.to_string()))
}

fn size(raw: &str) -> Result<f32, String> {
    raw.trim()
        .parse::<f32>()
        .ok()
        .filter(|size| (0.01..=MAX_SIZE).contains(size))
        .ok_or_else(|| format!("'{raw}' is not a size from 0.01 to {MAX_SIZE}"))
}

fn parse_item(rest: &str) -> Result<ItemRow, String> {
    let mut words = rest.split_whitespace();
    let name = words.next().unwrap_or_default().to_lowercase();
    let name = name.strip_prefix("minecraft:").unwrap_or(&name).to_string();
    let id = item_id(&name)
        .filter(|id| *id != 0)
        .ok_or_else(|| format!("Unknown item '{name}'"))?;
    let mut row = ItemRow {
        name,
        id,
        model: None,
        glint: false,
        size: DEFAULT_SIZE,
    };
    for word in words {
        if let Some(model) = word.strip_prefix("model=") {
            row.model = Some(model.to_string());
        } else if word.eq_ignore_ascii_case("glint") {
            row.glint = true;
        } else {
            row.size = size(word)?;
        }
    }
    Ok(row)
}

fn parse_block(rest: &str) -> Result<BlockRow, String> {
    let rest = rest.trim();
    let (block, tail) = match rest.find(']') {
        Some(end) => rest.split_at(end + 1),
        None => rest.split_at(rest.find(char::is_whitespace).unwrap_or(rest.len())),
    };
    let (name, properties) = match block.split_once('[') {
        Some((name, properties)) => (
            name,
            properties
                .strip_suffix(']')
                .ok_or("The block properties need a closing ]")?
                .split(',')
                .filter(|pair| !pair.trim().is_empty())
                .map(|pair| {
                    pair.split_once('=')
                        .map(|(key, value)| (key.trim().to_string(), value.trim().to_string()))
                        .ok_or_else(|| format!("'{pair}' is not a property=value pair"))
                })
                .collect::<Result<Vec<_>, _>>()?,
        ),
        None => (block, Vec::new()),
    };
    if name.is_empty() {
        return Err("A block name is needed".to_string());
    }
    Ok(BlockRow {
        name: name.to_lowercase(),
        properties,
        size: match tail.trim() {
            "" => DEFAULT_SIZE,
            tail => size(tail)?,
        },
    })
}

/// One display entity of a page, placed `offset` blocks above the hologram's position.
#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    pub offset: f32,
    pub kind: PartKind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PartKind {
    /// Consecutive text rows share one text display.
    Text(String),
    Item(ItemRow),
    Block(BlockRow),
}

impl PartKind {
    /// The entity type ID on Java 26.4.
    pub const fn entity_type(&self) -> i32 {
        match self {
            Self::Block(_) => 15,
            Self::Item(_) => 75,
            Self::Text(_) => 137,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Layout {
    pub parts: Vec<Part>,
    pub height: f32,
    pub width: f32,
}

/// Stacks rows upwards from the hologram's position, so the last row is the lowest.
/// A row that cannot be read is shown as text, which makes the mistake visible.
pub fn layout(lines: &[String], scale: (f32, f32, f32)) -> Layout {
    let mut layout = Layout::default();
    let mut text: Vec<&str> = Vec::new();
    let flush = |layout: &mut Layout, text: &mut Vec<&str>| {
        if text.is_empty() {
            return;
        }
        text.reverse();
        layout.parts.push(Part {
            offset: layout.height,
            kind: PartKind::Text(text.join("\n")),
        });
        layout.height += LINE_HEIGHT * scale.1 * text.len() as f32;
        text.clear();
    };
    for line in lines.iter().rev() {
        let (kind, size) = match parse(line) {
            Ok(Row::Item(item)) => {
                let size = item.size;
                (Some(PartKind::Item(item)), size)
            }
            Ok(Row::Block(block)) => {
                let size = block.size;
                (Some(PartKind::Block(block)), size)
            }
            Ok(Row::Space(size)) => (None, size),
            Ok(Row::Text(_)) | Err(_) => {
                let glyphs: usize = crate::text::spans(line)
                    .iter()
                    .map(|span| span.text.chars().count())
                    .sum();
                layout.width = layout.width.max(glyphs as f32 * 0.14 * scale.0);
                text.push(line);
                continue;
            }
        };
        flush(&mut layout, &mut text);
        let height = size * scale.1;
        if let Some(kind) = kind {
            layout.parts.push(Part {
                offset: layout.height + height / 2.0,
                kind,
            });
            layout.width = layout.width.max(size * scale.0);
        }
        layout.height += height;
    }
    flush(&mut layout, &mut text);
    layout
}

/// Named frames, shown through `%animation:<name>%`.
#[derive(Debug, Clone, PartialEq)]
pub struct Animation {
    pub interval: u64,
    pub frames: Vec<String>,
}

pub type Animations = BTreeMap<String, Animation>;

const ANIMATION: &str = "%animation:";

/// Replaces every known animation token with its frame at `clock` ticks.
pub fn animate(text: &str, animations: &Animations, clock: u64) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(ANIMATION) {
        let after = &rest[start + ANIMATION.len()..];
        let frame = after.find('%').and_then(|end| {
            let animation = animations.get(&after[..end].to_lowercase())?;
            let index = (clock / animation.interval) as usize % animation.frames.len();
            Some((&animation.frames[index], end))
        });
        if let Some((frame, end)) = frame {
            out.push_str(&rest[..start]);
            out.push_str(frame);
            rest = &after[end + 1..];
        } else {
            out.push_str(&rest[..start + ANIMATION.len()]);
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// The shortest interval among the animations `text` uses.
pub fn animation_interval(text: &str, animations: &Animations) -> Option<u64> {
    text.split(ANIMATION)
        .skip(1)
        .filter_map(|after| animations.get(&after[..after.find('%')?].to_lowercase()))
        .map(|animation| animation.interval)
        .min()
}

/// What a right-click does. Actions run in order.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Message(String),
    /// Runs as the player, with the player's permissions.
    Command(String),
    Console(String),
    Teleport {
        position: (f64, f64, f64),
        rotation: Option<(f32, f32)>,
        world: Option<String>,
    },
    Sound {
        name: String,
        volume: f32,
        pitch: f32,
    },
    /// Stops the remaining actions for players without the permission.
    Permission {
        node: String,
        denied: Option<String>,
    },
    NextPage,
    PreviousPage,
    Page(usize),
}

pub const ACTIONS: [&str; 9] = [
    "MESSAGE:",
    "COMMAND:",
    "CONSOLE:",
    "TELEPORT:",
    "SOUND:",
    "PERMISSION:",
    "NEXT_PAGE",
    "PREV_PAGE",
    "PAGE:",
];

pub fn parse_action(raw: &str) -> Result<Action, String> {
    let raw = raw.trim();
    let (kind, value) = raw.split_once(':').unwrap_or((raw, ""));
    let value = value.trim();
    let needed = |what: &str| {
        if value.is_empty() {
            Err(format!("{} needs {what}", kind.to_uppercase()))
        } else {
            Ok(value.to_string())
        }
    };
    let command = || Ok::<_, String>(needed("a command")?.trim_start_matches('/').to_string());
    Ok(match kind.to_ascii_uppercase().as_str() {
        "MESSAGE" => Action::Message(needed("a text")?),
        "COMMAND" => Action::Command(command()?),
        "CONSOLE" => Action::Console(command()?),
        "TELEPORT" => parse_teleport(&needed("coordinates")?)?,
        "SOUND" => {
            let value = needed("a sound name")?;
            let mut words = value.split_whitespace();
            let name = words.next().unwrap_or_default().to_string();
            let mut number = || match words.next() {
                Some(word) => word
                    .parse::<f32>()
                    .ok()
                    .filter(|number| (0.0..=10.0).contains(number))
                    .ok_or_else(|| format!("'{word}' is not a number from 0 to 10")),
                None => Ok(1.0),
            };
            Action::Sound {
                name,
                volume: number()?,
                pitch: number()?,
            }
        }
        "PERMISSION" => {
            let value = needed("a permission node")?;
            let (node, denied) = crate::data::split_first(&value);
            Action::Permission {
                node: node.unwrap_or_default(),
                denied: (!denied.is_empty()).then_some(denied),
            }
        }
        "NEXT_PAGE" => Action::NextPage,
        "PREV_PAGE" => Action::PreviousPage,
        "PAGE" => match value.parse::<usize>() {
            Ok(page) if page > 0 => Action::Page(page - 1),
            _ => return Err("PAGE needs a page number".to_string()),
        },
        _ => return Err(format!("Unknown action '{kind}'")),
    })
}

fn parse_teleport(value: &str) -> Result<Action, String> {
    let words: Vec<&str> = value.split_whitespace().collect();
    let numbers: Vec<f64> = words
        .iter()
        .map_while(|word| word.parse::<f64>().ok().filter(|n| n.is_finite()))
        .collect();
    let world = match &words[numbers.len()..] {
        [] => None,
        [world] => Some((*world).to_string()),
        _ => return Err("TELEPORT takes x y z [yaw pitch] [world]".to_string()),
    };
    let (position, rotation) = match numbers.as_slice() {
        [x, y, z] => ((*x, *y, *z), None),
        [x, y, z, yaw, pitch] => ((*x, *y, *z), Some((*yaw as f32, *pitch as f32))),
        _ => return Err("TELEPORT takes x y z [yaw pitch] [world]".to_string()),
    };
    Ok(Action::Teleport {
        position,
        rotation,
        world,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NORMAL: (f32, f32, f32) = (1.0, 1.0, 1.0);

    fn lines(lines: &[&str]) -> Vec<String> {
        lines.iter().map(|line| (*line).to_string()).collect()
    }

    #[test]
    fn item_ids_follow_the_registry() {
        assert_eq!(item_id("air"), Some(0));
        assert_eq!(item_id("stone"), Some(1));
        assert_eq!(item_names().count(), 1686);
        assert!(parse("#ITEM:air").is_err());
    }

    #[test]
    fn item_id_index_matches_every_registry_line() {
        let mut count = 0;
        for (idx, name) in ITEMS.lines().enumerate() {
            assert_eq!(
                item_id(name),
                i32::try_from(idx).ok(),
                "mismatch for {name}"
            );
            count += 1;
        }
        assert_eq!(count, item_ids().len());
        assert_eq!(item_id("Stone"), None);
        assert_eq!(item_id("does_not_exist"), None);
    }

    #[test]
    fn reads_item_rows() {
        let Ok(Row::Item(item)) = parse("#item:minecraft:Diamond_Sword 1.5 glint model=my:sword")
        else {
            panic!("not an item");
        };
        assert_eq!(item.name, "diamond_sword");
        assert_eq!(item.size, 1.5);
        assert!(item.glint);
        assert_eq!(item.model.as_deref(), Some("my:sword"));
        assert!(parse("#ITEM:not_an_item").is_err());
        assert!(parse("#ITEM:stone 99").is_err());
        assert!(parse("#ITEM:stone NaN").is_err());
    }

    #[test]
    fn reads_block_rows() {
        let Ok(Row::Block(block)) = parse("#BLOCK:oak_stairs[facing=east, half=top] 2") else {
            panic!("not a block");
        };
        assert_eq!(block.name, "oak_stairs");
        assert_eq!(block.properties[1], ("half".into(), "top".into()));
        assert_eq!(block.size, 2.0);
        assert!(parse("#BLOCK:").is_err());
        assert!(parse("#BLOCK:oak_stairs[facing").is_err());
        assert!(parse("#BLOCK:oak_stairs[facing]").is_err());
    }

    #[test]
    fn other_lines_stay_text() {
        for line in [
            "Hello",
            "#1 player",
            "#SPACESHIP",
            "",
            "\u{e9}\u{e9}\u{e9}\u{e9}",
        ] {
            assert_eq!(parse(line), Ok(Row::Text(line.into())));
        }
        assert_eq!(parse("#SPACE"), Ok(Row::Space(0.25)));
        assert_eq!(parse("#SPACE:1"), Ok(Row::Space(1.0)));
    }

    #[test]
    fn a_text_hologram_stays_one_entity_at_its_position() {
        let layout = layout(&lines(&["a", "b", "c"]), NORMAL);
        assert_eq!(layout.parts.len(), 1);
        assert_eq!(layout.parts[0].offset, 0.0);
        assert_eq!(layout.parts[0].kind, PartKind::Text("a\nb\nc".into()));
        assert_eq!(layout.height, 0.75);
    }

    #[test]
    fn rows_stack_from_the_bottom() {
        let layout = layout(
            &lines(&["Top", "#ITEM:diamond 1", "#SPACE:0.5", "Low", "Lowest"]),
            (1.0, 2.0, 1.0),
        );
        assert_eq!(layout.parts.len(), 3);
        assert_eq!(layout.parts[0].kind, PartKind::Text("Low\nLowest".into()));
        assert_eq!(layout.parts[0].offset, 0.0);
        // Two lines of 0.5, a gap of 1, then the middle of an item of height 2.
        assert_eq!(layout.parts[1].offset, 3.0);
        assert_eq!(layout.parts[2].offset, 4.0);
        assert_eq!(layout.height, 4.5);
    }

    #[test]
    fn a_broken_row_is_shown_as_text() {
        let layout = layout(&lines(&["#ITEM:nope"]), NORMAL);
        assert_eq!(layout.parts[0].kind, PartKind::Text("#ITEM:nope".into()));
    }

    #[test]
    fn animations_pick_their_frame() {
        let animations = Animations::from([(
            "logo".to_string(),
            Animation {
                interval: 10,
                frames: lines(&["one", "two"]),
            },
        )]);
        let at = |clock| animate("<%animation:Logo%> 5% %animation:nope%", &animations, clock);
        assert_eq!(at(0), "<one> 5% %animation:nope%");
        assert_eq!(at(10), "<two> 5% %animation:nope%");
        assert_eq!(at(25), "<one> 5% %animation:nope%");
        assert_eq!(
            animation_interval("%animation:logo%", &animations),
            Some(10)
        );
        assert_eq!(animation_interval("%animation:nope%", &animations), None);
        assert_eq!(
            animate("%animation:logo", &animations, 0),
            "%animation:logo"
        );
    }

    #[test]
    fn reads_actions() {
        assert_eq!(
            parse_action("message: Hi: there"),
            Ok(Action::Message("Hi: there".into()))
        );
        assert_eq!(
            parse_action("COMMAND:/spawn"),
            Ok(Action::Command("spawn".into()))
        );
        assert_eq!(parse_action("next_page"), Ok(Action::NextPage));
        assert_eq!(parse_action("PAGE:2"), Ok(Action::Page(1)));
        assert_eq!(
            parse_action("PERMISSION:vip.board &cVIP only"),
            Ok(Action::Permission {
                node: "vip.board".into(),
                denied: Some("&cVIP only".into())
            })
        );
        assert_eq!(
            parse_action("TELEPORT:1 2.5 -3 90 0 world_nether"),
            Ok(Action::Teleport {
                position: (1.0, 2.5, -3.0),
                rotation: Some((90.0, 0.0)),
                world: Some("world_nether".into())
            })
        );
        for bad in [
            "",
            "MESSAGE:",
            "PAGE:0",
            "TELEPORT:1 2",
            "TELEPORT:1 2 3 4",
            "TELEPORT:1 2 NaN",
            "SOUND:x y",
            "EXPLODE:1",
        ] {
            assert!(parse_action(bad).is_err(), "{bad}");
        }
    }
}
