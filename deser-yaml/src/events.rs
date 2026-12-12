//! Positioned YAML events before type inference, alias expansion and merges.
//!
//! The scanner counts lines and columns from zero internally. This module
//! converts both to one-based coordinates. Columns count Unicode scalar
//! values, excluding an initial byte order mark. Byte offsets stay zero-based.
//!
//! ```
//! use deser_yaml::events::{EventKind, Limits, Parser};
//!
//! for event in Parser::new("name: web\nports: [80, 443]", Limits::default()) {
//!     let event = event?;
//!     if let EventKind::Scalar { value, .. } = event.kind {
//!         println!("{}:{} {value}", event.start.line, event.start.column);
//!     }
//! }
//! # Ok::<(), deser_yaml::events::Error>(())
//! ```
use std::borrow::Cow;
use std::collections::HashSet;
use std::fmt;
use std::iter::FusedIterator;

#[doc(inline)]
pub use deser_core::de::Limits;
#[doc(inline)]
pub use deser_core::{ErrorKind, Position as Mark};

use crate::event::{self, EventKind as Raw};
use crate::parser;
use crate::style::ScalarStyle;

fn mark(pos: event::Mark) -> Mark {
    Mark {
        offset: pos.offset,
        line: pos.line + 1,
        column: pos.column + 1,
    }
}

/// A syntax or resource limit error at a source position.
#[derive(Debug)]
#[non_exhaustive]
pub struct Error {
    /// The position where parsing failed.
    pub mark: Mark,
    /// The category of the failure.
    pub kind: ErrorKind,
    /// The diagnostic without its position.
    pub message: String,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at {}", self.message, self.mark)
    }
}

impl std::error::Error for Error {}

impl Error {
    fn limit(mark: Mark, message: &str) -> Self {
        Self { mark, kind: ErrorKind::LimitExceeded, message: message.into() }
    }

    fn parse(input: &str, error: deser_core::Error) -> Self {
        let offset = error.offset().expect("YAML parser errors carry offsets");
        let (line, column) = error.line().zip(error.column()).unwrap_or_else(|| {
            let prefix = &input[..offset];
            let prefix = prefix.strip_prefix('\u{feff}').unwrap_or(prefix);
            let mut line = 1;
            let mut column = 1;
            let mut chars = prefix.chars().peekable();
            while let Some(ch) = chars.next() {
                if matches!(ch, '\r' | '\n') {
                    if ch == '\r' {
                        chars.next_if_eq(&'\n');
                    }
                    line += 1;
                    column = 1;
                } else {
                    column += 1;
                }
            }
            (line, column)
        });
        Self {
            mark: Mark { offset, line, column },
            kind: error.kind(),
            message: error.message().into(),
        }
    }
}

/// How a collection was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CollectionStyle {
    /// Indentation and block indicators.
    Block,
    /// Flow syntax, including mappings inside flow sequences.
    Flow,
}

/// Properties explicitly attached to a scalar or collection.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct Properties<'a> {
    /// Anchor name without the leading `&`.
    pub anchor: Option<Cow<'a, str>>,
    /// Tag with handles expanded. The non-specific tag stays `!`.
    pub tag: Option<Cow<'a, str>>,
}

/// A YAML event with an inclusive start and exclusive end.
///
/// Scalar spans begin at the scalar token (including quotes, `|` or `>`)
/// after any properties. Collection starts span any properties up to the
/// opening indicator. Implicit events can be zero-width. Block collections
/// end at the end of their last child.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Event<'a> {
    /// What the parser encountered.
    pub kind: EventKind<'a>,
    /// First position of this event.
    pub start: Mark,
    /// Position immediately following this event.
    pub end: Mark,
}

/// Events in source order. Mapping children alternate between keys and values.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum EventKind<'a> {
    /// Beginning of the input.
    StreamStart,
    /// End of the input.
    StreamEnd,
    /// Beginning of a document.
    DocumentStart {
        /// Whether `---` was present.
        explicit: bool,
        /// Major and minor version from a `%YAML` directive.
        version: Option<(u32, u32)>,
    },
    /// End of a document.
    DocumentEnd {
        /// Whether `...` was present.
        explicit: bool,
    },
    /// Beginning of a sequence.
    SequenceStart {
        /// Node properties.
        props: Properties<'a>,
        /// Presentation of this sequence.
        style: CollectionStyle,
    },
    /// End of a sequence in the indicated style.
    SequenceEnd(CollectionStyle),
    /// Beginning of a mapping.
    MappingStart {
        /// Node properties.
        props: Properties<'a>,
        /// Presentation of this mapping.
        style: CollectionStyle,
    },
    /// End of a mapping in the indicated style.
    MappingEnd(CollectionStyle),
    /// A scalar, including implicit empty values.
    Scalar {
        /// Node properties.
        props: Properties<'a>,
        /// Presentation in the source.
        style: ScalarStyle,
        /// Decoded text, borrowed when possible.
        value: Cow<'a, str>,
    },
    /// An unresolved reference.
    Alias {
        /// Anchor name without the leading `*`.
        anchor: Cow<'a, str>,
    },
}

struct Collection {
    style: CollectionStyle,
    mapping: bool,
    children: usize,
}

/// Iterates over a YAML stream, stopping after the first error or stream end.
///
/// Each document has its own [`Limits`]. Scalars, aliases and both collection
/// boundaries count towards `max_events`. `max_depth` bounds nesting,
/// `max_items` bounds entries per collection and distinct anchors per
/// document, and `max_len` bounds decoded scalar bytes. The parser neither
/// validates nor expands alias references, so [`crate::AliasBudget`] and
/// [`crate::DeserializerConfig::set_alias_limit`] do not apply.
pub struct Parser<'a> {
    input: &'a str,
    parser: parser::Parser<'a>,
    limits: Limits,
    collections: Vec<Collection>,
    anchors: HashSet<Cow<'a, str>>,
    events: usize,
    done: bool,
}

impl fmt::Debug for Parser<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Parser")
            .field("limits", &self.limits)
            .field("depth", &self.collections.len())
            .field("events", &self.events)
            .field("done", &self.done)
            .finish_non_exhaustive()
    }
}

impl<'a> Parser<'a> {
    /// Creates a lazy parser. Use `Limits::default()` for unlimited parsing.
    pub fn new(input: &'a str, limits: Limits) -> Self {
        Self {
            input,
            parser: parser::Parser::for_events(input, limits),
            limits,
            collections: Vec::new(),
            anchors: HashSet::new(),
            events: 0,
            done: false,
        }
    }

    fn properties(&mut self, props: event::Props<'a>, start: Mark) -> Result<Properties<'a>, Error> {
        if let Some(max) = self.limits.max_items()
            && let Some(name) = &props.anchor
            && self.anchors.insert(name.clone())
            && self.anchors.len() > max
        {
            return Err(Error::limit(start, "YAML anchor limit exceeded"));
        }
        Ok(Properties { anchor: props.anchor, tag: props.tag })
    }

    fn node(&mut self, kind: Raw<'a>, start: Mark) -> Result<EventKind<'a>, Error> {
        self.events += 1;
        if self.limits.max_events().is_some_and(|max| self.events > max) {
            return Err(Error::limit(start, "YAML node event limit exceeded"));
        }
        if matches!(kind, Raw::MappingEnd | Raw::SequenceEnd) {
            let style = self.collections.pop().expect("unmatched collection end").style;
            return Ok(if matches!(kind, Raw::MappingEnd) {
                EventKind::MappingEnd(style)
            } else {
                EventKind::SequenceEnd(style)
            });
        }
        if let Some(parent) = self.collections.last_mut() {
            let index = if parent.mapping { parent.children / 2 } else { parent.children };
            if self.limits.max_items().is_some_and(|max| index >= max) {
                return Err(Error::limit(start, "too many items"));
            }
            parent.children += 1;
        }
        let mapping = matches!(kind, Raw::MappingStart { .. });
        Ok(match kind {
            Raw::SequenceStart { props, flow } | Raw::MappingStart { props, flow } => {
                if self.limits.max_depth().is_some_and(|max| self.collections.len() >= max) {
                    return Err(Error::limit(start, "recursion limit exceeded"));
                }
                let style = if flow { CollectionStyle::Flow } else { CollectionStyle::Block };
                let props = self.properties(props, start)?;
                self.collections.push(Collection { style, mapping, children: 0 });
                if mapping {
                    EventKind::MappingStart { props, style }
                } else {
                    EventKind::SequenceStart { props, style }
                }
            }
            Raw::Scalar { props, style, value } => {
                if self.limits.max_len().is_some_and(|max| value.len() > max) {
                    return Err(Error::limit(start, "scalar length limit exceeded"));
                }
                let style = match style {
                    event::ScalarStyle::Plain => ScalarStyle::Plain,
                    event::ScalarStyle::SingleQuoted => ScalarStyle::SingleQuoted,
                    event::ScalarStyle::DoubleQuoted => ScalarStyle::DoubleQuoted,
                    event::ScalarStyle::Literal => ScalarStyle::Literal,
                    event::ScalarStyle::Folded => ScalarStyle::Folded,
                };
                EventKind::Scalar { props: self.properties(props, start)?, style, value }
            }
            Raw::Alias { anchor } => EventKind::Alias { anchor },
            _ => unreachable!("expected a node start"),
        })
    }

    fn read(&mut self) -> Result<Event<'a>, Error> {
        let event = self.parser.next_event().map_err(|err| Error::parse(self.input, err))?;
        let start = mark(event.start);
        let kind = match event.kind {
            Raw::StreamStart => EventKind::StreamStart,
            Raw::StreamEnd => EventKind::StreamEnd,
            Raw::DocumentStart { explicit, version } => {
                self.events = 0;
                self.anchors.clear();
                EventKind::DocumentStart { explicit, version }
            }
            Raw::DocumentEnd { explicit } => EventKind::DocumentEnd { explicit },
            kind => self.node(kind, start)?,
        };
        Ok(Event { kind, start, end: mark(event.end) })
    }
}

impl<'a> Iterator for Parser<'a> {
    type Item = Result<Event<'a>, Error>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        let result = self.read();
        self.done = matches!(result, Err(_) | Ok(Event { kind: EventKind::StreamEnd, .. }));
        Some(result)
    }
}

impl FusedIterator for Parser<'_> {}
