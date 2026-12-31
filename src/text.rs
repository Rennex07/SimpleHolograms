//! Legacy text formatting and hologram background colours.

/// The 16 Minecraft named text colours and their RGB values.
///
/// Adventure's `NamedTextColor.NAMES`, which the original looks colours up in
/// (`TextHologramData.java:158`). Both the `_gray` and `_grey` spellings are
/// present upstream, so both are accepted here.
const NAMED_COLOURS: &[(&str, u32)] = &[
    ("black", 0x00_00_00),
    ("dark_blue", 0x00_00_AA),
    ("dark_green", 0x00_AA_00),
    ("dark_aqua", 0x00_AA_AA),
    ("dark_red", 0xAA_00_00),
    ("dark_purple", 0xAA_00_AA),
    ("gold", 0xFF_AA_00),
    ("gray", 0xAA_AA_AA),
    ("grey", 0xAA_AA_AA),
    ("dark_gray", 0x55_55_55),
    ("dark_grey", 0x55_55_55),
    ("blue", 0x55_55_FF),
    ("green", 0x55_FF_55),
    ("aqua", 0x55_FF_FF),
    ("red", 0xFF_55_55),
    ("light_purple", 0xFF_55_FF),
    ("yellow", 0xFF_FF_55),
    ("white", 0xFF_FF_FF),
];

/// Colour and formatting codes the legacy parser understands.
const LEGACY_CODES: &[char] = &[
    '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', 'a', 'b', 'c', 'd', 'e', 'f', 'k', 'l', 'm',
    'n', 'o', 'r',
];

/// Rewrites `&`-prefixed colour codes to the section sign the host parser wants.
///
/// Only recognised codes are rewritten: the host parser otherwise consumes
/// the character following a code symbol even when it is not a valid code.
///
/// A code and the text it colours stay in one string: the host parser emits
/// nothing at all for a bare code, so splitting them would drop the styling.
pub fn legacy_ampersand_to_section(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '&'
            && i + 1 < chars.len()
            && LEGACY_CODES.contains(&chars[i + 1].to_ascii_lowercase())
        {
            out.push('\u{a7}');
            out.push(chars[i + 1]);
            i += 2;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

/// The default text-display background, `TextDisplay.INITIAL_BACKGROUND`.
///
/// 0x40000000 = 1073741824 (`HologramImpl.java:78`, `Hologram1_20_4.java:116`).
pub const INITIAL_BACKGROUND: u32 = 1_073_741_824;

/// Fully transparent, `Color.fromARGB(0)` (`Hologram.java:34`).
pub const TRANSPARENT: u32 = 0;

/// Reads a stored background colour into a packed ARGB value.
///
/// `None` means "no override", which is distinct from [`TRANSPARENT`].
///
/// Reproduces the upstream alpha quirk: a colour named in the config is ORed
/// with `0xC8000000` (`TextHologramData.java:158`), so it comes back with
/// alpha 200 rather than 255. This is why the original cannot round-trip a
/// named background — see [`format_background`].
pub fn parse_background(raw: Option<&str>) -> Option<u32> {
    let raw = raw?;
    if raw.eq_ignore_ascii_case("transparent") {
        return Some(TRANSPARENT);
    }

    if let Some(hex) = raw.strip_prefix('#') {
        // `Long.parseLong(hex, 16)` upstream: up to 16 hex digits, no `0x`.
        let value = u32::from_str_radix(hex, 16).ok()?;
        let argb = if hex.len() > 6 {
            value
        } else {
            // Backwards compatibility, quoted from the original: a bare #RRGGBB
            // has alpha 0 by default, so make it solid
            // (`TextHologramData.java:156`).
            value | 0xFF00_0000
        };
        return Some(argb);
    }

    // `.toLowerCase().trim().replace(' ', '_')` upstream.
    let key = raw.to_lowercase().trim().replace(' ', "_");
    let rgb = NAMED_COLOURS.iter().find(|(name, _)| *name == key)?.1;
    // The alpha 0xC8 is upstream's, not a choice made here.
    Some(rgb | 0xC800_0000)
}

/// Renders a background colour back to its stored form.
///
/// Mirrors `TextHologramData.write` (`:174-184`). A colour with alpha 255 that
/// happens to be a named colour is written as that name; everything else is
/// written as `#aarrggbb`.
///
/// Named colours acquire alpha 0xC8, so they are written as `#c8...` and an
/// unquoted YAML value then reads back as null, matching upstream.
pub fn format_background(argb: Option<u32>) -> Option<String> {
    let argb = argb?;
    if argb == TRANSPARENT {
        return Some("transparent".to_string());
    }
    if (argb >> 24) == 0xFF {
        let rgb = argb & 0x00FF_FFFF;
        if let Some((name, _)) = NAMED_COLOURS.iter().find(|(_, v)| *v == rgb) {
            // Normalise the `_grey` aliases back to the canonical spelling.
            let canonical = match *name {
                "grey" => "gray",
                "dark_grey" => "dark_gray",
                other => other,
            };
            return Some(canonical.to_string());
        }
    }
    Some(format!("#{argb:08x}"))
}

/// Looks up a named colour's RGB value, for tests and command parsing.
pub fn named_rgb(name: &str) -> Option<u32> {
    let key = name.to_lowercase().trim().replace(' ', "_");
    NAMED_COLOURS
        .iter()
        .find(|(n, _)| *n == key)
        .map(|(_, v)| *v)
}

/// Joins a hologram's lines the way `Hologram.getShownText` does
/// (`Hologram.java:355`).
pub fn join_lines(lines: &[String]) -> String {
    lines.join("\n")
}

/// Parses a boolean the way the original's command handlers do, from the exact
/// set of literals the commands advertise (`true` / `false`).
pub fn parse_bool(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

/// Parses a floating-point number.
///
/// The original uses Guava's `Doubles.tryParse`, which also accepts Java-only
/// forms (`1d`, `1f`, `0x1p3`). Rust's parser is stricter; a value that Java
/// would accept and this rejects is reported as unparseable rather than
/// guessed at.
pub fn parse_double(raw: &str) -> Option<f64> {
    raw.trim().parse::<f64>().ok()
}

/// The 16 legacy colours in code order, `0` to `f`.
const CODE_COLOURS: [&str; 16] = [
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

/// Formats in code order, `k` to `o`.
const FORMATS: [&str; 5] = [
    "obfuscated",
    "bold",
    "strikethrough",
    "underlined",
    "italic",
];

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Paint {
    Named(&'static str),
    Rgb(u32),
}

/// A run of text in one style. Bit `n` of `formats` is entry `n` of [`FORMATS`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Span {
    pub text: String,
    pub paint: Option<Paint>,
    pub formats: u8,
}

/// Splits text into styled runs. Understands `&` and section-sign codes, `&#RRGGBB`, and the
/// tags `<#RRGGBB>`, `<red>`, `<bold>`, `<reset>`, `<gradient:#RRGGBB:#RRGGBB>` and `<rainbow>`.
/// Anything else stays as written.
pub fn spans(input: &str) -> Vec<Span> {
    let mut out = Vec::new();
    parse_spans(input, &mut Span::default(), &mut out);
    out
}

fn flush(style: &mut Span, out: &mut Vec<Span>) {
    if !style.text.is_empty() {
        out.push(style.clone());
        style.text.clear();
    }
}

fn parse_spans(input: &str, style: &mut Span, out: &mut Vec<Span>) {
    let mut rest = input;
    while let Some(c) = rest.chars().next() {
        let used = match c {
            '&' | '\u{a7}' => {
                legacy_code(&rest[c.len_utf8()..], style, out).map(|n| n + c.len_utf8())
            }
            '<' => tag(rest, style, out),
            _ => None,
        };
        let used = used.unwrap_or_else(|| {
            style.text.push(c);
            c.len_utf8()
        });
        rest = &rest[used..];
    }
    flush(style, out);
}

fn hex(raw: &str) -> Option<u32> {
    let digits = raw.strip_prefix('#')?;
    (digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| u32::from_str_radix(digits, 16).ok())
        .flatten()
}

/// Applies the code after a code symbol and returns its length.
fn legacy_code(rest: &str, style: &mut Span, out: &mut Vec<Span>) -> Option<usize> {
    if let Some(rgb) = rest.get(..7).and_then(hex) {
        flush(style, out);
        style.paint = Some(Paint::Rgb(rgb));
        style.formats = 0;
        return Some(7);
    }
    let code = rest.chars().next()?.to_ascii_lowercase();
    if !LEGACY_CODES.contains(&code) {
        return None;
    }
    flush(style, out);
    if let Some(index) = code.to_digit(16) {
        style.paint = Some(Paint::Named(CODE_COLOURS[index as usize]));
        style.formats = 0;
    } else if code == 'r' {
        style.paint = None;
        style.formats = 0;
    } else {
        style.formats |= 1 << (code as u8 - b'k');
    }
    Some(1)
}

fn named(name: &str) -> Option<&'static str> {
    let name = match name {
        "grey" => "gray",
        "dark_grey" => "dark_gray",
        name => name,
    };
    CODE_COLOURS.iter().copied().find(|known| *known == name)
}

fn format_bit(name: &str) -> Option<u8> {
    let name = match name {
        "b" => "bold",
        "i" | "em" => "italic",
        "u" => "underlined",
        "st" => "strikethrough",
        "obf" => "obfuscated",
        name => name,
    };
    let index = FORMATS.iter().position(|known| *known == name)?;
    Some(1 << index)
}

fn find_ascii_ci(haystack: &str, needle: &str) -> Option<usize> {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.len() > h.len() {
        return None;
    }
    h.windows(n.len())
        .position(|window| window.eq_ignore_ascii_case(n))
}

/// Applies the tag `rest` starts with and returns how much of `rest` it covers.
fn tag(rest: &str, style: &mut Span, out: &mut Vec<Span>) -> Option<usize> {
    let end = rest.find('>')?;
    let raw_name = &rest[1..end];
    let name: std::borrow::Cow<'_, str> = if raw_name.bytes().any(|b| b.is_ascii_uppercase()) {
        std::borrow::Cow::Owned(raw_name.to_ascii_lowercase())
    } else {
        std::borrow::Cow::Borrowed(raw_name)
    };
    let after = end + 1;
    if let Some(closed) = name.strip_prefix('/') {
        if let Some(bit) = format_bit(closed) {
            flush(style, out);
            style.formats &= !bit;
        } else if named(closed).is_some() || hex(closed).is_some() {
            flush(style, out);
            style.paint = None;
        } else {
            return None;
        }
        return Some(after);
    }
    if name == "reset" {
        flush(style, out);
        style.paint = None;
        style.formats = 0;
        return Some(after);
    }
    if let Some(bit) = format_bit(&name) {
        flush(style, out);
        style.formats |= bit;
        return Some(after);
    }
    if let Some(paint) = colour(&name) {
        flush(style, out);
        style.paint = Some(paint);
        return Some(after);
    }

    let (stops, close) = if name == "rainbow" {
        (Vec::new(), "</rainbow>")
    } else {
        let stops = name
            .strip_prefix("gradient:")?
            .split(':')
            .map(|stop| colour(stop).map(rgb))
            .collect::<Option<Vec<_>>>()?;
        if stops.len() < 2 {
            return None;
        }
        (stops, "</gradient>")
    };
    flush(style, out);
    let body = &rest[after..];
    let (inner, used) = match find_ascii_ci(body, close) {
        Some(at) => (&body[..at], at + close.len()),
        None => (body, body.len()),
    };
    let mut runs = Vec::new();
    let mut inside = Span {
        formats: style.formats,
        ..Span::default()
    };
    parse_spans(inner, &mut inside, &mut runs);
    let total = runs
        .iter()
        .map(|run| run.text.chars().count())
        .sum::<usize>();
    let mut index = 0;
    for run in runs {
        if run.paint.is_some() {
            index += run.text.chars().count();
            out.push(run);
            continue;
        }
        for c in run.text.chars() {
            let position = index as f32 / total.saturating_sub(1).max(1) as f32;
            index += 1;
            out.push(Span {
                text: c.to_string(),
                paint: Some(Paint::Rgb(if stops.is_empty() {
                    rainbow(position)
                } else {
                    blend(&stops, position)
                })),
                formats: run.formats,
            });
        }
    }
    Some(after + used)
}

fn colour(name: &str) -> Option<Paint> {
    hex(name)
        .map(Paint::Rgb)
        .or_else(|| named(name).map(Paint::Named))
}

fn rgb(paint: Paint) -> u32 {
    match paint {
        Paint::Rgb(rgb) => rgb,
        Paint::Named(name) => named_rgb(name).unwrap_or(0xFF_FF_FF),
    }
}

/// The colour at `position` (0 to 1) along evenly spaced stops.
fn blend(stops: &[u32], position: f32) -> u32 {
    let scaled = position * (stops.len() - 1) as f32;
    let first = (scaled as usize).min(stops.len() - 2);
    let part = scaled - first as f32;
    [16, 8, 0].iter().fold(0, |out, shift| {
        let channel = |rgb: u32| ((rgb >> shift) & 255) as f32;
        let from = channel(stops[first]);
        let value = from + (channel(stops[first + 1]) - from) * part;
        out | ((value.round() as u32) << shift)
    })
}

fn rainbow(position: f32) -> u32 {
    const STOPS: [u32; 6] = [
        0xFF_55_55, 0xFF_FF_55, 0x55_FF_55, 0x55_FF_FF, 0x55_55_FF, 0xFF_55_FF,
    ];
    blend(&STOPS, position)
}

/// Renders text as a JSON text component.
pub fn component_json(input: &str) -> String {
    use std::fmt::Write;
    let mut out = String::from("{\"text\":\"\"");
    for (index, span) in spans(input).iter().enumerate() {
        out.push_str(if index == 0 { ",\"extra\":[" } else { "," });
        out.push_str("{\"text\":\"");
        for c in span.text.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                c if c < ' ' => {
                    let _ = write!(out, "\\u{:04x}", c as u32);
                }
                c => out.push(c),
            }
        }
        out.push('"');
        match span.paint {
            Some(Paint::Named(name)) => {
                let _ = write!(out, ",\"color\":\"{name}\"");
            }
            Some(Paint::Rgb(rgb)) => {
                let _ = write!(out, ",\"color\":\"#{rgb:06x}\"");
            }
            None => {}
        }
        for (bit, format) in FORMATS.iter().enumerate() {
            if span.formats & (1 << bit) != 0 {
                let _ = write!(out, ",\"{format}\":true");
            }
        }
        out.push('}');
    }
    out.push_str(if out.ends_with('}') { "]}" } else { "}" });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_codes_make_spans() {
        assert_eq!(
            component_json("&aHi &lyou\u{a7}r \"&#FF8800x"),
            concat!(
                r#"{"text":"","extra":[{"text":"Hi ","color":"green"},"#,
                r#"{"text":"you","color":"green","bold":true},{"text":" \""},"#,
                r##"{"text":"x","color":"#ff8800"}]}"##
            )
        );
        assert_eq!(component_json(""), r#"{"text":""}"#);
        assert_eq!(
            component_json("a\nb"),
            r#"{"text":"","extra":[{"text":"a\u000ab"}]}"#
        );
    }

    #[test]
    fn unknown_codes_and_tags_stay_as_written() {
        for text in [
            "Fish & Chips",
            "&",
            "<",
            "a < b > c",
            "<gradient:red>x",
            "&#12xx45",
            "\u{e9}&\u{e9}",
        ] {
            let joined: String = spans(text).into_iter().map(|span| span.text).collect();
            assert_eq!(joined, text);
        }
    }

    #[test]
    fn tags_open_and_close() {
        let spans = spans("<red>a<b>b</b>c</red>d<#00FF00>e<reset>f");
        let styles: Vec<_> = spans
            .iter()
            .map(|s| (s.text.as_str(), s.paint, s.formats))
            .collect();
        assert_eq!(
            styles,
            [
                ("a", Some(Paint::Named("red")), 0),
                ("b", Some(Paint::Named("red")), 2),
                ("c", Some(Paint::Named("red")), 0),
                ("d", None, 0),
                ("e", Some(Paint::Rgb(0x00_FF_00)), 0),
                ("f", None, 0),
            ]
        );
    }

    #[test]
    fn gradients_run_from_the_first_to_the_last_letter() {
        let spans = spans("<gradient:#000000:#0000FF>a&lb</gradient>c");
        assert_eq!(spans[0].paint, Some(Paint::Rgb(0)));
        assert_eq!(spans[1].paint, Some(Paint::Rgb(0xFF)));
        assert_eq!(spans[1].formats, 2);
        assert_eq!((spans[2].text.as_str(), spans[2].paint), ("c", None));
        assert_eq!(blend(&[0, 0xFF, 0], 0.5), 0xFF);
        assert_eq!(
            super::spans("<rainbow>x")[0].paint,
            Some(Paint::Rgb(0xFF_55_55))
        );
    }

    #[test]
    fn tag_matching_is_ascii_case_insensitive_across_utf8() {
        assert_eq!(find_ascii_ci("café</RAINBOW>!", "</rainbow>"), Some(5));
        assert_eq!(find_ascii_ci("café", "</rainbow>"), None);
        assert_eq!(find_ascii_ci("ab", "</rainbow>"), None);

        let mixed = spans("<RED>a<B>é</B></RED><GRADIENT:#000000:#0000FF>éx</Gradient>z");
        assert_eq!(mixed[0].text, "a");
        assert_eq!(mixed[0].paint, Some(Paint::Named("red")));
        assert_eq!(mixed[1].text, "é");
        assert_eq!(mixed[1].formats, 2);
        assert_eq!(mixed[2].text, "é");
        assert_eq!(mixed[2].paint, Some(Paint::Rgb(0)));
        assert_eq!(mixed[3].text, "x");
        assert_eq!(mixed[3].paint, Some(Paint::Rgb(0xFF)));
        assert_eq!((mixed[4].text.as_str(), mixed[4].paint), ("z", None));

        let rainbow_utf8 = spans("<RAINBOW>★</Rainbow>end");
        assert_eq!(rainbow_utf8[0].text, "★");
        assert_eq!(rainbow_utf8[0].paint, Some(Paint::Rgb(0xFF_55_55)));
        assert_eq!(
            (rainbow_utf8[1].text.as_str(), rainbow_utf8[1].paint),
            ("end", None)
        );
    }

    #[test]
    fn rewrites_known_ampersand_codes() {
        assert_eq!(
            legacy_ampersand_to_section("&aRed &lBold"),
            "\u{a7}aRed \u{a7}lBold"
        );
    }

    #[test]
    fn leaves_ampersand_before_a_non_code_alone() {
        // The host parser would eat both the '&' and the space here.
        assert_eq!(legacy_ampersand_to_section("Fish & Chips"), "Fish & Chips");
        assert_eq!(legacy_ampersand_to_section("&HI"), "&HI");
    }

    #[test]
    fn accepts_uppercase_codes_like_paper_does() {
        assert_eq!(legacy_ampersand_to_section("&CRed"), "\u{a7}CRed");
    }

    #[test]
    fn leaves_a_trailing_ampersand_alone() {
        assert_eq!(legacy_ampersand_to_section("Fish &"), "Fish &");
    }

    #[test]
    fn code_stays_with_the_text_it_colours() {
        // A bare code produces nothing on the client, so the run must not be
        // split — this is the whole reason the conversion is string-wide.
        let out = legacy_ampersand_to_section("&fClick to create");
        assert_eq!(out, "\u{a7}fClick to create");
    }

    #[test]
    fn transparent_is_zero() {
        assert_eq!(parse_background(Some("transparent")), Some(TRANSPARENT));
        assert_eq!(parse_background(Some("TRANSPARENT")), Some(TRANSPARENT));
    }

    /// Upstream quirk: named colours are forced to alpha 0xC8.
    #[test]
    fn named_colours_take_alpha_c8() {
        assert_eq!(parse_background(Some("red")), Some(0xC8FF_5555));
        assert_eq!(parse_background(Some("  Dark Gray ")), Some(0xC855_5555));
    }

    #[test]
    fn hash_without_alpha_is_made_solid() {
        // `TextHologramData.java:156` — a bare #RRGGBB would otherwise have
        // alpha 0 and be invisible.
        assert_eq!(
            parse_background(Some("#ff5555")),
            Some(0xFF00_0000 | 0x00FF_5555)
        );
    }

    #[test]
    fn hash_with_alpha_is_taken_as_written() {
        assert_eq!(parse_background(Some("#c8ff5555")), Some(0xC8FF_5555));
        assert_eq!(parse_background(Some("#FF00FF00")), Some(0xFF00_FF00));
    }

    #[test]
    fn absent_and_unknown_are_distinguished_from_transparent() {
        assert_eq!(parse_background(None), None);
        assert_eq!(parse_background(Some("chartreuse")), None);
    }

    #[test]
    fn formats_solid_named_colour_as_a_name() {
        assert_eq!(
            format_background(Some(0xFF00_0000 | 0x00FF_5555)),
            Some("red".into())
        );
    }

    /// The lossy round trip, preserved deliberately.
    ///
    /// Read `red` -> 0xC8FF5555 (alpha forced to 0xC8) -> not alpha 255 ->
    /// written `#c8ff5555` -> re-read as null by YAML. A named background set
    /// at runtime does not survive a save/reload upstream, and does not here.
    #[test]
    fn named_colour_round_trip_is_lossy_upstream_and_here() {
        let parsed = parse_background(Some("red")).unwrap();
        let formatted = format_background(Some(parsed)).unwrap();
        assert_eq!(formatted, "#c8ff5555");
        // And YAML reads that unquoted value back as null.
        let reparsed = crate::yaml::parse(&format!("background: {formatted}\n")).unwrap();
        assert!(reparsed.get("background").unwrap().is_null());
    }

    #[test]
    fn formats_transparent_by_name() {
        assert_eq!(
            format_background(Some(TRANSPARENT)),
            Some("transparent".into())
        );
        assert_eq!(format_background(None), None);
    }

    #[test]
    fn joins_lines_with_newlines() {
        assert_eq!(join_lines(&["a".into(), "b".into(), "c".into()]), "a\nb\nc");
        assert_eq!(join_lines(&[]), "");
    }

    #[test]
    fn parses_bools_strictly() {
        assert_eq!(parse_bool("true"), Some(true));
        assert_eq!(parse_bool("FALSE"), Some(false));
        assert_eq!(parse_bool("yes"), None);
    }

    #[test]
    fn parses_doubles() {
        assert_eq!(parse_double("1.5"), Some(1.5));
        assert_eq!(parse_double(" -3 "), Some(-3.0));
        assert_eq!(parse_double("abc"), None);
    }
}
