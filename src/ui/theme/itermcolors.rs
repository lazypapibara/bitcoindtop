//! The `.itermcolors` reader: the format of iTerm2 and of the iTerm2-Color-Schemes collection.
//!
//! A file is an Apple XML property list: a top-level `dict` whose keys name colours (`Ansi 0 Color`
//! to `Ansi 15 Color`, `Foreground Color`, `Background Color`, and others bitcoindtop doesn't use),
//! each a `dict` of `Red Component`, `Green Component` and `Blue Component` from 0 to 1, plus keys
//! such as `Alpha Component` and `Color Space`.
//!
//! The reader streams through the file and keeps only those 18 colours; every other key and its value
//! is skipped whatever it holds, up to [`limits::THEME_XML_DEPTH`] levels deep. Entities are never
//! expanded and nothing a DOCTYPE names is fetched. Components are read as sRGB: files from the
//! collection say so (`Color Space` `sRGB`), and the colours of the few older files that don't come
//! out slightly off rather than wrong.

// Code reading outside input: no unchecked arithmetic.
#![deny(clippy::arithmetic_side_effects)]

use std::fmt;

use quick_xml::events::Event;

use super::Scheme;
use crate::limits;
use crate::ui::term::color::Rgb;

/// Why a file isn't a usable `.itermcolors` scheme.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParseError {
    /// The XML itself is broken, at this byte offset.
    Xml {
        /// Where in the file.
        offset: u64,
        /// What the XML reader reported.
        reason: String,
    },
    /// The XML is fine, but it isn't shaped like a colour scheme.
    Shape(&'static str),
    /// Elements nest deeper than [`limits::THEME_XML_DEPTH`].
    TooDeep,
    /// A colour has no usable red, green or blue component.
    BadColor(&'static str),
    /// One of the 18 colours is missing.
    Missing(&'static str),
}

impl fmt::Display for ParseError {
    /// A message that says what to look at in the file.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Xml { offset, reason } => {
                write!(f, "not valid XML at byte {offset}: {}", crate::sanitize::for_message(reason))
            }
            Self::Shape(what) => write!(f, "not an .itermcolors file: {what}"),
            Self::TooDeep => write!(f, "elements nest more than {} deep", limits::THEME_XML_DEPTH),
            Self::BadColor(key) => write!(f, "'{key}' needs red, green and blue components from 0 to 1"),
            Self::Missing(key) => write!(f, "'{key}' is missing"),
        }
    }
}

impl std::error::Error for ParseError {}

/// The keys of the 18 colours, in the order of [`COLORS`]' slots: ANSI 0–15, foreground, background.
const KEYS: [&str; 18] = [
    "Ansi 0 Color",
    "Ansi 1 Color",
    "Ansi 2 Color",
    "Ansi 3 Color",
    "Ansi 4 Color",
    "Ansi 5 Color",
    "Ansi 6 Color",
    "Ansi 7 Color",
    "Ansi 8 Color",
    "Ansi 9 Color",
    "Ansi 10 Color",
    "Ansi 11 Color",
    "Ansi 12 Color",
    "Ansi 13 Color",
    "Ansi 14 Color",
    "Ansi 15 Color",
    "Foreground Color",
    "Background Color",
];

/// How many colours a scheme has: [`KEYS`].
const COLORS: usize = 18;

/// Reads a scheme from the bytes of a `.itermcolors` file.
pub fn parse(bytes: &[u8]) -> Result<Scheme, ParseError> {
    let mut xml = Xml::new(bytes);
    if xml.next()? != Item::Start("plist".into()) {
        return Err(ParseError::Shape("it doesn't start with <plist>"));
    }
    if xml.next()? != Item::Start("dict".into()) {
        return Err(ParseError::Shape("the property list doesn't hold a <dict>"));
    }
    let mut colors: [Option<Rgb>; COLORS] = [None; COLORS];
    loop {
        match xml.next()? {
            Item::End => break,
            Item::Start(name) if name == "key" => {
                let key = xml.text()?;
                match KEYS.iter().position(|k| *k == key) {
                    Some(slot) => {
                        let name = KEYS.get(slot).copied().unwrap_or("colour");
                        let color = read_color(&mut xml, name)?;
                        if let Some(entry) = colors.get_mut(slot) {
                            *entry = Some(color);
                        }
                    }
                    None => xml.skip_value()?,
                }
            }
            _ => return Err(ParseError::Shape("the top-level <dict> holds something other than keys")),
        }
    }
    let get = |slot: usize| -> Result<Rgb, ParseError> {
        colors.get(slot).copied().flatten().ok_or(ParseError::Missing(KEYS.get(slot).copied().unwrap_or("colour")))
    };
    let mut ansi = [Rgb(0, 0, 0); 16];
    for (slot, color) in ansi.iter_mut().enumerate() {
        *color = get(slot)?;
    }
    Ok(Scheme { ansi, foreground: get(16)?, background: get(17)? })
}

/// Reads a colour's `dict`, whose key was `name`.
fn read_color(xml: &mut Xml<'_>, name: &'static str) -> Result<Rgb, ParseError> {
    match xml.next()? {
        Item::Start(tag) if tag == "dict" => {}
        Item::Start(_) | Item::Empty(_) | Item::Text(_) => return Err(ParseError::BadColor(name)),
        Item::End | Item::Eof => return Err(ParseError::Shape("a key has no value")),
    }
    let (mut red, mut green, mut blue) = (None, None, None);
    loop {
        match xml.next()? {
            Item::End => break,
            Item::Start(tag) if tag == "key" => {
                let key = xml.text()?;
                let slot = match key.as_str() {
                    "Red Component" => &mut red,
                    "Green Component" => &mut green,
                    "Blue Component" => &mut blue,
                    _ => {
                        xml.skip_value()?;
                        continue;
                    }
                };
                *slot = Some(read_component(xml).ok_or(ParseError::BadColor(name))?);
            }
            _ => return Err(ParseError::BadColor(name)),
        }
    }
    match (red, green, blue) {
        (Some(r), Some(g), Some(b)) => Ok(Rgb(r, g, b)),
        _ => Err(ParseError::BadColor(name)),
    }
}

/// Reads a component's `<real>` (or `<integer>`), from 0 to 1, as 0–255; `None` if it isn't one.
fn read_component(xml: &mut Xml<'_>) -> Option<u8> {
    match xml.next().ok()? {
        Item::Start(tag) if tag == "real" || tag == "integer" => {}
        _ => return None,
    }
    let value: f64 = xml.text().ok()?.parse().ok()?;
    if !value.is_finite() {
        return None;
    }
    let scaled = (value.clamp(0.0, 1.0) * 255.0).round();
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped to 0–1 and scaled, so it is a whole number from 0 to 255"
    )]
    Some(scaled as u8)
}

/// What [`Xml::next`] found, with comments, declarations and whitespace between elements left out.
#[derive(Debug, PartialEq, Eq)]
enum Item {
    /// An opening tag, by name.
    Start(String),
    /// An empty element, such as `<true/>`, by name.
    Empty(String),
    /// The closing tag of the innermost open element.
    End,
    /// Text that isn't only whitespace.
    Text(String),
    /// The end of the file.
    Eof,
}

/// The XML reader with the nesting depth tracked.
struct Xml<'a> {
    /// quick-xml's reader over the file's bytes.
    reader: quick_xml::Reader<&'a [u8]>,
    /// How many elements are open.
    depth: usize,
}

impl<'a> Xml<'a> {
    /// A reader over `bytes`.
    fn new(bytes: &'a [u8]) -> Self {
        let mut reader = quick_xml::Reader::from_reader(bytes);
        reader.config_mut().check_end_names = true;
        Self { reader, depth: 0 }
    }

    /// The next item.
    fn next(&mut self) -> Result<Item, ParseError> {
        loop {
            let event = self
                .reader
                .read_event()
                .map_err(|error| ParseError::Xml { offset: self.reader.error_position(), reason: error.to_string() })?;
            return Ok(match event {
                Event::Start(start) => {
                    self.depth = self.depth.saturating_add(1);
                    if self.depth > limits::THEME_XML_DEPTH {
                        return Err(ParseError::TooDeep);
                    }
                    Item::Start(start.name().into_inner().to_owned())
                }
                Event::Empty(empty) => Item::Empty(empty.name().into_inner().to_owned()),
                Event::End(_) => {
                    self.depth = self.depth.saturating_sub(1);
                    Item::End
                }
                Event::Text(text) => {
                    let text = (*text).to_owned();
                    if text.trim().is_empty() {
                        continue;
                    }
                    Item::Text(text)
                }
                Event::CData(data) => Item::Text((*data).to_owned()),
                // An entity such as `&amp;` stands for text no expected key or number contains.
                Event::GeneralRef(_) => Item::Text("\u{fffd}".to_owned()),
                Event::Eof => Item::Eof,
                Event::Decl(_) | Event::PI(_) | Event::DocType(_) | Event::Comment(_) => continue,
            });
        }
    }

    /// The text of the element just opened, up to its closing tag; it must hold nothing else.
    fn text(&mut self) -> Result<String, ParseError> {
        let mut text = String::new();
        loop {
            match self.next()? {
                Item::Text(part) => text.push_str(&part),
                Item::End => return Ok(text.trim().to_owned()),
                _ => return Err(ParseError::Shape("a key or number holds something other than text")),
            }
        }
    }

    /// Skips the value after a key, whatever it holds.
    fn skip_value(&mut self) -> Result<(), ParseError> {
        match self.next()? {
            Item::Start(_) => {}
            Item::Empty(_) => return Ok(()),
            _ => return Err(ParseError::Shape("a key has no value")),
        }
        let depth = self.depth;
        while self.depth >= depth {
            if self.next()? == Item::Eof {
                return Err(ParseError::Shape("the file ends inside a value"));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file with `body` inside the top-level dict.
    fn file(body: &str) -> String {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
             \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n<dict>\n{body}</dict>\n</plist>\n"
        )
    }

    /// A colour entry.
    fn color(key: &str, r: &str, g: &str, b: &str) -> String {
        format!(
            "<key>{key}</key><dict><key>Alpha Component</key><real>1</real><key>Blue Component</key>\
             <real>{b}</real><key>Color Space</key><string>sRGB</string><key>Green Component</key>\
             <real>{g}</real><key>Red Component</key><real>{r}</real></dict>\n"
        )
    }

    /// All 18 colours, each grey at `i / 20`, plus `extra`.
    fn complete(extra: &str) -> String {
        let mut body: String = KEYS
            .iter()
            .enumerate()
            .map(|(i, key)| {
                let v = format!("{}", f64::from(u8::try_from(i).unwrap_or(0)) / 20.0);
                color(key, &v, &v, &v)
            })
            .collect();
        body.push_str(extra);
        file(&body)
    }

    /// A complete file parses, whatever else it holds and in any key order.
    #[test]
    fn complete_file() {
        let extra = "<key>Selection Color</key><dict><key>Red Component</key><real>0.5</real></dict>\n\
                     <key>Name &amp; more</key><string>x</string><key>Flag</key><true/>\n\
                     <key>Nested</key><array><dict><key>a</key><array><integer>1</integer></array></dict></array>\n\
                     <!-- a comment -->\n";
        let scheme = parse(complete(extra).as_bytes()).unwrap();
        assert_eq!(scheme.ansi[0], Rgb(0, 0, 0));
        assert_eq!(scheme.ansi[10], Rgb(128, 128, 128));
        assert_eq!(scheme.foreground, Rgb(204, 204, 204));
        assert_eq!(scheme.background, Rgb(217, 217, 217));
    }

    /// What's wrong is named.
    #[test]
    fn errors() {
        let without_bg = file(&KEYS.iter().take(17).map(|key| color(key, "0", "0", "0")).collect::<String>());
        assert_eq!(parse(without_bg.as_bytes()), Err(ParseError::Missing("Background Color")));
        let bad = file(&color("Ansi 3 Color", "x", "0", "0"));
        assert_eq!(parse(bad.as_bytes()), Err(ParseError::BadColor("Ansi 3 Color")));
        let nan = file(&color("Ansi 3 Color", "NaN", "0", "0"));
        assert_eq!(parse(nan.as_bytes()), Err(ParseError::BadColor("Ansi 3 Color")));
        assert_eq!(parse(b"<html></html>"), Err(ParseError::Shape("it doesn't start with <plist>")));
        assert!(matches!(parse(b"<plist><dict><key>a</b></dict></plist>"), Err(ParseError::Xml { .. })));
        assert!(matches!(parse(b""), Err(ParseError::Shape(_))));
        let deep = format!("<key>a</key>{}{}", "<array>".repeat(20), "</array>".repeat(20));
        assert_eq!(parse(file(&deep).as_bytes()), Err(ParseError::TooDeep));
        let open = "<plist><dict><key>a</key><array><dict>";
        assert!(parse(open.as_bytes()).is_err());
    }

    /// Out-of-range components are clamped; the same key twice keeps the last.
    #[test]
    fn components() {
        let extra = color("Ansi 1 Color", "1.0000001", "-0.0", "0.5");
        let scheme = parse(complete(&extra).as_bytes()).unwrap();
        assert_eq!(scheme.ansi[1], Rgb(255, 0, 128));
    }

    /// Messages show what came from the file as text.
    #[test]
    fn messages() {
        assert_eq!(ParseError::Missing("Ansi 7 Color").to_string(), "'Ansi 7 Color' is missing");
        let error = ParseError::Xml { offset: 3, reason: "bad \x1b[2J".into() };
        assert!(!error.to_string().contains('\x1b'));
    }
}
