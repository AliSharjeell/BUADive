#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TextInputEvent {
    UnicodeDown(u16),
    UnicodeUp(u16),
    EnterDown,
    EnterUp,
    TabDown,
    TabUp,
}

pub(crate) fn build_text_input_batches(text: &str) -> Vec<Vec<TextInputEvent>> {
    let mut batches = Vec::new();

    for ch in text.chars() {
        let batch = match ch {
            '\n' => vec![TextInputEvent::EnterDown, TextInputEvent::EnterUp],
            '\t' => vec![TextInputEvent::TabDown, TextInputEvent::TabUp],
            _ => {
                let mut events = Vec::with_capacity(4);
                let mut utf16 = [0u16; 2];
                for unit in ch.encode_utf16(&mut utf16) {
                    events.push(TextInputEvent::UnicodeDown(*unit));
                    events.push(TextInputEvent::UnicodeUp(*unit));
                }
                events
            }
        };
        batches.push(batch);
    }

    batches
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flatten_unicode(text: &str) -> Vec<u16> {
        let mut units = Vec::new();
        for batch in build_text_input_batches(text) {
            let mut events = batch.into_iter();
            while let Some(event) = events.next() {
                match (event, events.next()) {
                    (TextInputEvent::UnicodeDown(unit), Some(TextInputEvent::UnicodeUp(up)))
                        if unit == up =>
                    {
                        units.push(unit);
                    }
                    pair => panic!("unexpected Unicode event pair: {pair:?}"),
                }
            }
        }
        units
    }

    #[test]
    fn builds_ordered_per_character_events_for_ascii_words_and_punctuation() {
        for text in ["hello world", "i'm ultimaterm", "helloo"] {
            assert_eq!(String::from_utf16(&flatten_unicode(text)).unwrap(), text);
            assert_eq!(build_text_input_batches(text).len(), text.chars().count());
        }
    }

    #[test]
    fn preserves_surrogate_pairs_and_empty_input() {
        let text = "hello 😀 world";
        assert_eq!(String::from_utf16(&flatten_unicode(text)).unwrap(), text);
        assert_eq!(build_text_input_batches(text).len(), text.chars().count());
        assert!(build_text_input_batches("").is_empty());
    }

    #[test]
    fn batches_text_in_order_and_keeps_control_keys_separate() {
        let batches = build_text_input_batches("hello\nworld\t!");
        assert!(
            batches
                .iter()
                .any(|batch| batch.contains(&TextInputEvent::EnterDown))
        );
        assert!(
            batches
                .iter()
                .any(|batch| batch.contains(&TextInputEvent::TabDown))
        );
        let unicode: Vec<_> = batches
            .into_iter()
            .flatten()
            .filter_map(|event| match event {
                TextInputEvent::UnicodeDown(unit) => Some(unit),
                _ => None,
            })
            .collect();
        assert_eq!(String::from_utf16(&unicode).unwrap(), "helloworld!");
    }
}
