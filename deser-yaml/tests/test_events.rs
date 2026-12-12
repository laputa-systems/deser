use deser_yaml::events::CollectionStyle::{Block, Flow};
use deser_yaml::events::{ErrorKind, Event, EventKind, Limits, Mark, Parser};
use deser_yaml::style::ScalarStyle;

fn parse(input: &str) -> Vec<Event<'_>> {
    Parser::new(input, Limits::default()).collect::<Result<_, _>>().unwrap()
}

fn mark(offset: usize, line: usize, column: usize) -> Mark {
    Mark { offset, line, column }
}

#[test]
fn collections_and_unicode() {
    let events = parse("é:\n  - [{😀: 'ü'}]\n");
    let kinds: Vec<_> = events.iter().map(|e| &e.kind).collect();
    assert!(matches!(kinds.as_slice(), [
        EventKind::StreamStart,
        EventKind::DocumentStart { explicit: false, version: None },
        EventKind::MappingStart { style: Block, .. },
        EventKind::Scalar { style: ScalarStyle::Plain, .. },
        EventKind::SequenceStart { style: Block, .. },
        EventKind::SequenceStart { style: Flow, .. },
        EventKind::MappingStart { style: Flow, .. },
        EventKind::Scalar { style: ScalarStyle::Plain, .. },
        EventKind::Scalar { style: ScalarStyle::SingleQuoted, .. },
        EventKind::MappingEnd(Flow),
        EventKind::SequenceEnd(Flow),
        EventKind::SequenceEnd(Block),
        EventKind::MappingEnd(Block),
        EventKind::DocumentEnd { explicit: false },
        EventKind::StreamEnd,
    ]), "{kinds:?}");
    let first = mark(0, 1, 1);
    let last = mark(22, 2, 15);
    let eof = mark(23, 3, 1);
    let spans: Vec<_> = events.iter().map(|e| (e.start, e.end)).collect();
    assert_eq!(spans, [
        (first, first),
        (first, first),
        (first, first),
        (first, mark(2, 1, 2)),
        (mark(6, 2, 3), mark(6, 2, 3)),
        (mark(8, 2, 5), mark(8, 2, 5)),
        (mark(9, 2, 6), mark(9, 2, 6)),
        (mark(10, 2, 7), mark(14, 2, 8)),
        (mark(16, 2, 10), mark(20, 2, 13)),
        (mark(20, 2, 13), mark(21, 2, 14)),
        (mark(21, 2, 14), last),
        (last, last),
        (last, last),
        (eof, eof),
        (eof, eof),
    ]);
}

#[test]
fn block_scalar_indicators_and_properties() {
    let input = "a: &script !!str |-\n  echo hi\nb: >\n  one\n  two\n";
    let events = parse(input);
    assert_eq!(events[4].start, mark(17, 1, 18));
    assert_eq!(events[4].end, mark(30, 3, 1));
    assert!(matches!(&events[4].kind,
        EventKind::Scalar { props, style: ScalarStyle::Literal, value }
        if props.anchor.as_deref() == Some("script")
            && props.tag.as_deref() == Some("tag:yaml.org,2002:str")
            && value == "echo hi"));
    assert_eq!(events[6].start, mark(33, 3, 4));
    assert_eq!(events[6].end, mark(input.len(), 6, 1));
    assert!(matches!(&events[6].kind,
        EventKind::Scalar { style: ScalarStyle::Folded, value, .. } if value == "one two\n"));
}

#[test]
fn aliases_and_merges_stay_in_source_order() {
    let events = parse("&root [!local &a {x: \"a\\nb\"}, {<<: *a}, *missing]");
    assert!(matches!(&events[2].kind, EventKind::SequenceStart { props, .. }
        if props.anchor.as_deref() == Some("root")));
    assert!(matches!(&events[3].kind, EventKind::MappingStart { props, .. }
        if props.anchor.as_deref() == Some("a") && props.tag.as_deref() == Some("!local")));
    assert!(matches!(&events[5].kind,
        EventKind::Scalar { style: ScalarStyle::DoubleQuoted, value, .. } if value == "a\nb"));
    assert!(matches!(&events[8].kind, EventKind::Scalar { value, .. } if value == "<<"));
    assert!(matches!(&events[9].kind, EventKind::Alias { anchor } if anchor == "a"));
    assert_eq!((events[9].start, events[9].end), (mark(35, 1, 36), mark(37, 1, 38)));
    assert!(matches!(&events[11].kind, EventKind::Alias { anchor } if anchor == "missing"));
}

#[test]
fn documents_reset_limits_and_stream_ends_once() {
    let limits = Limits::builder().max_events(1).max_items(1).build();
    let mut parser = Parser::new("%YAML 1.2\n--- &a x\n...\n--- &b y", limits);
    let kinds = parser.by_ref().map(|e| e.unwrap().kind).collect::<Vec<_>>();
    assert!(matches!(kinds.as_slice(), [
        EventKind::StreamStart,
        EventKind::DocumentStart { explicit: true, version: Some((1, 2)) },
        EventKind::Scalar { .. },
        EventKind::DocumentEnd { explicit: true },
        EventKind::DocumentStart { explicit: true, version: None },
        EventKind::Scalar { .. },
        EventKind::DocumentEnd { explicit: false },
        EventKind::StreamEnd,
    ]));
    assert!(parser.next().is_none());
}

#[test]
fn limits_report_the_offending_event() {
    for (input, limits, expected) in [
        ("[a, b]", Limits::builder().max_items(1).build(), mark(4, 1, 5)),
        ("{a: b, c: d}", Limits::builder().max_items(1).build(), mark(7, 1, 8)),
        ("&a [&b x]", Limits::builder().max_items(1).build(), mark(7, 1, 8)),
        ("[é]", Limits::builder().max_len(1).build(), mark(1, 1, 2)),
        ("[a]", Limits::builder().max_events(2).build(), mark(2, 1, 3)),
        ("[\ré, []]", Limits::builder().max_depth(1).build(), mark(6, 2, 4)),
        ("- [x]", Limits::builder().max_depth(1).build(), mark(2, 1, 3)),
    ] {
        let error = Parser::new(input, limits).collect::<Result<Vec<_>, _>>().unwrap_err();
        assert_eq!(error.kind, ErrorKind::LimitExceeded, "{input}");
        assert_eq!(error.mark, expected, "{input}");
    }
}

#[test]
fn syntax_error_ends_iteration() {
    let mut parser = Parser::new("key:\n  [é, }", Limits::default());
    let error = parser.by_ref().find_map(Result::err).unwrap();
    assert_eq!(error.kind, ErrorKind::Syntax);
    assert_eq!(error.mark, mark(12, 2, 7));
    assert!(error.message.contains("expected"), "{error}");
    assert!(parser.next().is_none());
}
