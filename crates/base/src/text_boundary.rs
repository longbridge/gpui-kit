use std::ops::Range;

use unicode_bidi::{BidiClass, bidi_class};

#[derive(Clone, Copy)]
enum CharacterKind {
    Word,
    Whitespace,
    Newline,
    Other,
}

impl From<char> for CharacterKind {
    fn from(character: char) -> Self {
        if is_word_character(character) {
            Self::Word
        } else if matches!(character, '\n' | '\r') {
            Self::Newline
        } else if character.is_whitespace() {
            Self::Whitespace
        } else {
            Self::Other
        }
    }
}

/// Scripts are listed one by one rather than taken from `char::is_alphanumeric`,
/// which would also join runs of CJK ideographs that have no spaces to break on.
pub(crate) fn is_word_character(character: char) -> bool {
    character == '_'
        || character.is_ascii_alphanumeric()
        || is_latin_or_cyrillic_word_character(character)
        || is_hebrew_or_arabic_word_character(character)
        || is_greek_word_character(character)
        || is_devanagari_word_character(character)
        // Hangul jamo, compatibility jamo and syllables. Korean separates words with spaces.
        || matches!(character, '\u{1100}'..='\u{11FF}' | '\u{3130}'..='\u{318F}' | '\u{AC00}'..='\u{D7A3}')
}

/// Letters and combining marks of the Latin and Cyrillic blocks. Their signs,
/// such as `×`, `÷` and `҂`, still break words.
fn is_latin_or_cyrillic_word_character(character: char) -> bool {
    matches!(character, '\u{00C0}'..='\u{024F}' | '\u{0400}'..='\u{04FF}' | '\u{1E00}'..='\u{1EFF}' | '\u{0300}'..='\u{036F}')
        && (character.is_alphanumeric() || bidi_class(character) == BidiClass::NSM)
}

/// Letters, digits and combining marks (niqqud, harakat) of the Hebrew and Arabic
/// blocks. Their punctuation and symbols, such as `،` and `؟`, still break words.
fn is_hebrew_or_arabic_word_character(character: char) -> bool {
    matches!(
        character,
        '\u{0590}'..='\u{05FF}' // Hebrew
            | '\u{0600}'..='\u{06FF}' // Arabic
            | '\u{0750}'..='\u{077F}' // Arabic Supplement
            | '\u{0870}'..='\u{08FF}' // Arabic Extended-B, Arabic Extended-A
            | '\u{FB1D}'..='\u{FB4F}' // Hebrew presentation forms
            | '\u{FB50}'..='\u{FDFF}' // Arabic Presentation Forms-A
            | '\u{FE70}'..='\u{FEFF}' // Arabic Presentation Forms-B
            | '\u{10EC0}'..='\u{10EFF}' // Arabic Extended-C
    ) && (character.is_alphanumeric() || bidi_class(character) == BidiClass::NSM)
}

/// Letters, digits and combining marks of the Greek and Greek Extended blocks.
/// Their punctuation, such as the Greek question mark `;`, still breaks words.
fn is_greek_word_character(character: char) -> bool {
    matches!(character, '\u{0370}'..='\u{03FF}' | '\u{1F00}'..='\u{1FFF}')
        && (character.is_alphanumeric() || bidi_class(character) == BidiClass::NSM)
}

/// Letters, digits and marks of the Devanagari block. Its punctuation, such
/// as the danda `।`, still breaks words.
fn is_devanagari_word_character(character: char) -> bool {
    matches!(character, '\u{0900}'..='\u{097F}')
        && (character.is_alphanumeric()
            || bidi_class(character) == BidiClass::NSM
            // Spacing vowel signs (Mc), such as `ा` and `ि`, belong to the
            // word too, but they are neither alphanumeric nor non-spacing.
            || matches!(character, '\u{0903}' | '\u{093B}' | '\u{093E}'..='\u{0940}' | '\u{0949}'..='\u{094C}' | '\u{094E}'..='\u{094F}'))
}

pub(crate) fn word_range_from_chars(
    offset: usize,
    character: char,
    previous: impl Iterator<Item = char>,
    following: impl Iterator<Item = char>,
) -> Range<usize> {
    let kind = CharacterKind::from(character);
    let connects = |next| {
        matches!(
            (kind, CharacterKind::from(next)),
            (CharacterKind::Word, CharacterKind::Word)
                | (CharacterKind::Whitespace, CharacterKind::Whitespace)
        )
    };
    let start = previous
        .take(128)
        .take_while(|character| connects(*character))
        .fold(offset, |offset, character| offset - character.len_utf8());
    let end = following
        .take(128)
        .take_while(|character| connects(*character))
        .fold(offset + character.len_utf8(), |offset, character| {
            offset + character.len_utf8()
        });
    start..end
}

pub(crate) fn word_range_at(text: &str, offset: usize) -> Option<Range<usize>> {
    let mut offset = clip_offset_left(text, offset);
    if offset == text.len() {
        // A click past the last character, as on a Latin word or number that
        // ends a right-to-left paragraph, selects the word ending there.
        let last = text
            .chars()
            .next_back()
            .filter(|c| !matches!(c, '\n' | '\r'))?;
        offset -= last.len_utf8();
    }
    let character = text[offset..].chars().next()?;
    let end = offset + character.len_utf8();
    Some(word_range_from_chars(
        offset,
        character,
        text[..offset].chars().rev(),
        text[end..].chars(),
    ))
}

/// Where a click beside the text at the nearest `offset` lands for a word
/// selection: on the word that ends there, as a browser selects the last
/// word of a line for a double click past its end.
pub(crate) fn offset_beside_text(text: &str, offset: usize) -> usize {
    let offset = clip_offset_left(text, offset);
    if !text[offset..]
        .chars()
        .next()
        .is_none_or(char::is_whitespace)
    {
        return offset;
    }
    // Back over the punctuation that ends the line, such as a full stop, to
    // the word before it; on punctuation alone, that.
    let mut last = None;
    for (index, character) in text[..offset].char_indices().rev() {
        if character.is_whitespace() {
            break;
        }
        last.get_or_insert(index);
        if is_word_character(character) {
            return index;
        }
    }
    last.unwrap_or(offset)
}

pub(crate) fn line_range_at(text: &str, offset: usize) -> Range<usize> {
    let offset = clip_offset_left(text, offset);
    let start = text[..offset].rfind('\n').map_or(0, |newline| newline + 1);
    let end = text[offset..]
        .find('\n')
        .map_or(text.len(), |newline| offset + newline);
    // A CRLF line ends before its `\r`, as a word selection treats it as a break.
    let end = if text[start..end].ends_with('\r') {
        end - 1
    } else {
        end
    };
    start..end
}

fn clip_offset_left(text: &str, offset: usize) -> usize {
    let mut offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

#[cfg(test)]
pub(crate) mod tests {
    use super::{line_range_at, word_range_at};

    /// The text, where a double-click lands (at the start of the first match, or
    /// at the end of the text for `None`), and the word it selects.
    pub(crate) const RTL_WORD_CASES: &[(&str, Option<&str>, Option<&str>)] = &[
        ("مرحبا بالعالم", Some("حبا"), Some("مرحبا")),
        ("مرحبا بالعالم", Some("بالعالم"), Some("بالعالم")),
        ("قَالَ مُحَمَّدٌ", Some("حَمَّدٌ"), Some("مُحَمَّدٌ")),
        ("قَالَ مُحَمَّدٌ", Some("\u{064F}"), Some("مُحَمَّدٌ")),
        ("שלום עולם", Some("לום"), Some("שלום")),
        ("שָׁלוֹם עוֹלָם", Some("וֹלָם"), Some("עוֹלָם")),
        ("مرحبا، كيف حالك؟", Some("حبا"), Some("مرحبا")),
        ("مرحبا، كيف حالك؟", Some("،"), Some("،")),
        ("مرحبا، كيف حالك؟", Some("حالك"), Some("حالك")),
        ("العام ٢٠٢٦", Some("٢٠"), Some("٢٠٢٦")),
        ("Hello مرحبا world", Some("مرحبا"), Some("مرحبا")),
        ("Hello مرحبا world", Some("world"), Some("world")),
        ("Hello שלום, world", Some("שלום"), Some("שלום")),
        ("تجربة اللغة العربية 2026", None, Some("2026")),
        ("مرحبا GPUI", None, Some("GPUI")),
        ("שלום עולם", None, Some("עולם")),
        ("hello ", None, Some(" ")),
        ("", None, None),
        ("مرحبا\n", None, None),
        ("مرحبا\r\n", None, None),
    ];

    #[test]
    fn test_word_range_at_rtl() {
        for &(text, clicked, expected) in RTL_WORD_CASES {
            let offset = clicked.map_or(text.len(), |clicked| text.find(clicked).unwrap());
            let actual = word_range_at(text, offset).map(|range| &text[range]);
            assert_eq!(actual, expected, "{text:?} at {offset}");
        }
    }

    #[test]
    fn test_word_range_at_hangul() {
        // Syllables, compatibility jamo, and conjoining jamo as in NFD text.
        let nfd = "\u{1112}\u{1161}\u{11AB}\u{1100}\u{1173}\u{11AF}";
        let text = format!("GPUI 안녕하세요, ㅋㅋㅋ {nfd}");
        for (clicked, expected) in [("녕하", "안녕하세요"), ("ㅋ", "ㅋㅋㅋ"), ("\u{1161}", nfd)]
        {
            let offset = text.find(clicked).unwrap();
            let actual = word_range_at(&text, offset).map(|range| &text[range]);
            assert_eq!(actual, Some(expected), "offset {offset}");
        }
    }

    #[test]
    fn test_line_range_at_leaves_out_the_carriage_return_of_crlf() {
        let text = "first\r\nsecond\r\n\r\nthird";
        for (offset, expected) in [
            (2, "first"),
            (5, "first"),
            (9, "second"),
            (16, ""),
            (18, "third"),
        ] {
            assert_eq!(&text[line_range_at(text, offset)], expected, "at {offset}");
        }
        // A carriage return inside a line is not a line ending.
        assert_eq!(line_range_at("a\rb\nc", 0), 0..3);
    }

    #[test]
    fn test_word_range_at_math_signs() {
        for (text, clicked, expected) in [
            ("1920×1080", "1920", "1920"),
            ("1920×1080", "1080", "1080"),
            ("6÷3", "6", "6"),
            // Accented Latin and Cyrillic letters still join their words.
            ("naïve café", "fé", "café"),
            ("Ёлка ёж", "лка", "Ёлка"),
        ] {
            let offset = text.find(clicked).unwrap();
            let actual = word_range_at(text, offset).map(|range| &text[range]);
            assert_eq!(actual, Some(expected), "{text:?} at {offset}");
        }
    }

    #[test]
    fn test_word_range_at_greek() {
        for (text, clicked, expected) in [
            ("Ελληνικά είναι ωραία", "λλην", "Ελληνικά"),
            ("Ελληνικά είναι ωραία", "ραί", "ωραία"),
            // Polytonic Greek in the Greek Extended block.
            ("Ἑλληνικὴ γλῶσσα", "λλην", "Ἑλληνικὴ"),
            // The Greek question mark is punctuation, not part of the word.
            ("κάνεις\u{037E} ναι", "άνε", "κάνεις"),
        ] {
            let offset = text.find(clicked).unwrap();
            let actual = word_range_at(text, offset).map(|range| &text[range]);
            assert_eq!(actual, Some(expected), "{text:?} at {offset}");
        }
    }

    #[test]
    fn test_word_range_at_devanagari() {
        for (text, clicked, expected) in [
            // Matras are combining marks or spacing marks of the word.
            ("नमस्ते दुनिया", "मस्त", "नमस्ते"),
            ("नमस्ते दुनिया", "निया", "दुनिया"),
            // The danda is punctuation, not part of the word.
            ("नमस्ते। दुनिया", "स्ते", "नमस्ते"),
        ] {
            let offset = text.find(clicked).unwrap();
            let actual = word_range_at(text, offset).map(|range| &text[range]);
            assert_eq!(actual, Some(expected), "{text:?} at {offset}");
        }
    }
}

#[cfg(test)]
mod beside_text_tests {
    use super::{offset_beside_text, word_range_at};

    #[test]
    fn a_click_beside_the_text_lands_on_the_last_word_before_it() {
        let text = "see the notes.\nnext";
        // Past "notes." at the line's end: on "notes", not the full stop.
        let end = text.find('\n').unwrap();
        assert_eq!(
            word_range_at(text, offset_beside_text(text, end)),
            Some(8..13)
        );
        // On text, a click stays where it is.
        assert_eq!(offset_beside_text(text, 4), 4);
        // Punctuation alone keeps it.
        assert_eq!(offset_beside_text("a !?", 4), 3);
    }
}
