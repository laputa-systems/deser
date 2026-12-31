use deser::Deserialize;
use deser::de::Limits;
use deser::de::DuplicateKeys;
use deser_json::{DeserializerConfig, IgnoredJson, RawJson};

#[derive(Deserialize, Debug)]
struct Selected {
    keep: i64,
    skip: IgnoredJson,
}

#[derive(Deserialize, Debug)]
struct Strict {
    skip: RawJson<'static>,
}

#[derive(Deserialize, Debug)]
struct SelectedText {
    keep: String,
    skip: IgnoredJson,
}

#[test]
fn byte_projection_skips_unselected_bytes_and_wide_numbers() {
    let input = b"{\"keep\":7,\"skip\":{\"s\":\"\xff\",\"n\":999999999999999999999999999999999999}}";
    let selected: Selected = deser_json::from_slice(input).unwrap();
    assert_eq!(selected.keep, 7);
    let _ = selected.skip;
    assert!(deser_json::from_slice::<Strict>(input).is_err());
    let strict: Strict = deser_json::from_slice(b"{\"skip\": [1, 2]}").unwrap();
    assert_eq!(strict.skip.get(), "[1, 2]");
}

#[test]
fn byte_projection_preserves_selected_values_and_json_grammar() {
    assert!(deser_json::from_slice::<IgnoredJson>(b"\"\xff\"").is_ok());
    assert!(deser_json::from_slice::<String>(b"\"\xff\"").is_err());
    assert!(deser_json::from_slice::<IgnoredJson>(b"\"\xff\\q\"").is_err());
    for input in [
        &b"{\"keep\":\"\xff\",\"skip\":null}"[..],
        &b"{\"keep\":9223372036854775808,\"skip\":null}"[..],
        &b"{\"keep\":1,\"skip\":\"\\q\"}"[..],
        &b"{\"keep\":1,\"skip\":\"\\ud800\"}"[..],
        &b"{\"keep\":1,\"skip\":[1,}"[..],
        &b"{\"keep\":1,\"skip\":[1"[..],
    ] {
        assert!(deser_json::from_slice::<Selected>(input).is_err(), "{input:?}");
    }
    assert!(deser_json::from_slice::<SelectedText>(b"{\"keep\":\"\xff\",\"skip\":null}").is_err());
    let valid: SelectedText = deser_json::from_slice(b"{\"keep\":\"valid\",\"skip\":{\"nested\":[\"\xff\",0]}}").unwrap();
    assert_eq!(valid.keep, "valid");
    let _ = valid.skip;
}

#[test]
fn byte_projection_accounts_for_limits_inside_skipped_values() {
    let config = DeserializerConfig::builder()
        .context(deser::Context::with(Limits::builder().max_depth(2).max_len(4).build()))
        .build();
    assert!(config.from_slice::<Selected>(b"{\"keep\":1,\"skip\":[[0]]}").is_err());
    assert!(config.from_slice::<Selected>(b"{\"keep\":1,\"skip\":\"12345\"}").is_err());
    let items = DeserializerConfig::builder()
        .context(deser::Context::with(Limits::builder().max_items(2).build())).build();
    assert!(items.from_slice::<Selected>(b"{\"keep\":1,\"skip\":[0,1,2]}").is_err());
    let early = items.from_slice::<Selected>(b"{\"keep\":1,\"skip\":[0,1,2,invalid]}").unwrap_err();
    assert_eq!(early.kind(), deser::ErrorKind::LimitExceeded);
    let events = DeserializerConfig::builder()
        .context(deser::Context::with(Limits::builder().max_events(6).build())).build();
    assert!(events.from_slice::<Selected>(b"{\"keep\":1,\"skip\":[0,1]}").is_err());
    let short = DeserializerConfig::builder()
        .context(deser::Context::with(Limits::builder().max_len(1).build())).build();
    assert!(short.from_slice::<IgnoredJson>(br#""\u00e9""#).is_err());
    let enough = DeserializerConfig::builder()
        .context(deser::Context::with(Limits::builder().max_len(2).build())).build();
    assert!(enough.from_slice::<IgnoredJson>(br#""\u00e9""#).is_ok());
}

#[test]
fn byte_projection_obeys_duplicate_key_policy() {
    let config = DeserializerConfig::builder()
        .context(deser::Context::with(DuplicateKeys::Last)).build();
    let row: Selected = config.from_slice(b"{\"keep\":1,\"skip\":\"\xff\",\"keep\":2}").unwrap();
    assert_eq!(row.keep, 2);
    let strict = DeserializerConfig::builder()
        .context(deser::Context::with(DuplicateKeys::Error)).build();
    assert!(strict.from_slice::<Selected>(b"{\"keep\":1,\"skip\":\"\xff\",\"keep\":2}").is_err());
}

#[test]
fn byte_projection_recovers_between_json_lines() {
    let config = DeserializerConfig::builder().trailing(deser_json::Trailing::Newline).build();
    let input = b"{\"keep\":1,\"skip\":\"\xff\"}\n{\"keep\":\"\xff\",\"skip\":null}\n{\"keep\":2,\"skip\":999999999999999999999999999999999999}\n";
    let mut decoder = deser_json::Deserializer::from_slice_with_config(input, config);
    assert_eq!(decoder.deserialize::<Selected>().unwrap().keep, 1);
    assert!(decoder.deserialize::<Selected>().is_err());
    assert_eq!(decoder.deserialize::<Selected>().unwrap().keep, 2);
    assert!(decoder.is_end());
}

#[test]
fn ignored_json_never_requests_another_formats_scanner() {
    use deser::de::DeserializeDriver;
    use deser::ext::RawFormatId;

    static OTHER: RawFormatId = RawFormatId::new("other", true);
    let mut result = None::<IgnoredJson>;
    let mut driver = DeserializeDriver::new(&mut result);
    let state = driver.state_mut();
    assert!(state.declare_raw_format(&OTHER).is_none());
    assert!(IgnoredJson::request(state).is_ok());
    assert!(state.declare_raw_format(&OTHER).is_none());
}

#[test]
fn byte_projection_can_be_requested_by_a_dynamic_sink() {
    use deser::de::{DeserializeDriver, Sink, SinkHandle};
    use deser::{Atom, Error, State};

    struct Project<'a> { result: &'a mut Option<i64>, selected: bool }
    struct Key<'a>(&'a mut bool);
    impl<'de> Sink<'de> for Key<'_> {
        fn atom(&mut self, atom: Atom, state: &mut State) -> Result<(), Error> {
            *self.0 = matches!(&atom, Atom::Str(text) | Atom::Lexical(text) if text.as_ref() == "keep");
            if *self.0 { Ok(()) } else { IgnoredJson::request(state) }
        }
    }
    impl<'de> Sink<'de> for Project<'_> {
        fn map(&mut self, _: &mut State) -> Result<(), Error> { Ok(()) }
        fn next_key(&mut self, state: &mut State) -> Result<SinkHandle<'_, 'de>, Error> {
            Ok(SinkHandle::arena(Key(&mut self.selected), state))
        }
        fn next_value(&mut self, state: &mut State) -> Result<SinkHandle<'_, 'de>, Error> {
            if self.selected { Ok(i64::deserialize_into(self.result, state)) } else { Ok(SinkHandle::null()) }
        }
    }
    let mut result = None;
    {
        let mut driver = DeserializeDriver::from_fn(|state| SinkHandle::arena(Project { result: &mut result, selected: false }, state));
        let mut decoder = deser_json::Deserializer::from_slice(b"{\"skip\":{\"x\":\"\xff\"},\"keep\":9}");
        decoder.drive(&mut driver).unwrap();
    }
    assert_eq!(result, Some(9));
}

#[test]
fn byte_projection_preserves_event_ranges() {
    use deser::de::{Layer, LayerEvent, Next};
    use deser::Error;
    use std::sync::{Arc, Mutex};

    struct Ranges(Arc<Mutex<Vec<std::ops::Range<usize>>>>);
    impl Layer for Ranges {
        fn event<'de>(&mut self, event: LayerEvent<'_, 'de>, next: &mut Next<'_, 'de>) -> Result<(), Error> {
            self.0.lock().unwrap().push(next.state().input_range().unwrap());
            next.emit(event)
        }
    }
    let ranges = Arc::new(Mutex::new(Vec::new()));
    let mut decoder = deser_json::Deserializer::from_slice(b"{\"a\":[1,\"\xff\"]}");
    let _: IgnoredJson = decoder.deserialize_with(|driver| driver.push_layer(Ranges(ranges.clone()))).unwrap();
    assert_eq!(*ranges.lock().unwrap(), vec![0..1, 1..4, 5..6, 6..7, 8..11, 11..12, 12..13]);
}

#[cfg(feature = "io")]
#[test]
fn byte_projection_handles_fragmented_input() {
    struct OneByte<'a>(&'a [u8]);
    impl std::io::Read for OneByte<'_> {
        fn read(&mut self, target: &mut [u8]) -> std::io::Result<usize> {
            if self.0.is_empty() || target.is_empty() { return Ok(0); }
            target[0] = self.0[0];
            self.0 = &self.0[1..];
            Ok(1)
        }
    }
    let input = b"{\"keep\":7,\"skip\":{\"invalid\":\"\xff\",\"number\":999999999999999999999999999999999999}}";
    let selected: Selected = DeserializerConfig::new().from_reader(OneByte(input)).unwrap();
    assert_eq!(selected.keep, 7);
}
