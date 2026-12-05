//! Romanization of lyrics in the scripts other than Japanese that Rufin reads: Korean by the
//! Revised Romanization with the sound changes between syllables, Chinese as pinyin with tone
//! marks, and Cyrillic, Greek, Armenian and Georgian letter by letter. Japanese has its own
//! reader, which knows the words of a line.

use pinyin::ToPinyin;

use crate::{LyricsReading, RomanizedWord};

/// The romanization of `text`, word by word, where it is written in a script Rufin romanizes;
/// none for a line that has no such words.
pub(crate) fn reading(text: &str) -> Option<LyricsReading> {
    let mut spans = Vec::new();
    let mut romanized_any = false;
    let (mut previous_was_word, mut previous_was_han, mut space_before) = (false, false, false);
    let mut cursor = 0;
    for (word_start, word) in words(text) {
        space_before |= text
            .get(cursor..word_start)
            .is_some_and(|gap| gap.chars().any(char::is_whitespace));
        cursor = word_start + word.len();
        let han = word.chars().next().is_some_and(is_han);
        let romanized = if han {
            word.chars()
                .next()
                .and_then(|character| character.to_pinyin())
                .map(|pinyin| pinyin.with_tone().to_string())
        } else {
            romanized_word(word)
        };
        romanized_any |= romanized.is_some();
        let is_word = word.chars().any(char::is_alphanumeric);
        // Chinese is written without spaces; each of its syllables stands apart.
        let spaced = previous_was_word && is_word && (space_before || han || previous_was_han);
        spans.push(RomanizedWord {
            range: word_start..cursor,
            text: romanized.unwrap_or_else(|| word.to_string()),
            spaced,
        });
        previous_was_word = is_word;
        previous_was_han = han;
        space_before = false;
    }
    if !romanized_any {
        return None;
    }
    let mut romanization = String::new();
    for span in &spans {
        if span.spaced {
            romanization.push(' ');
        }
        romanization.push_str(&span.text);
    }
    Some(LyricsReading {
        segments: Vec::new(),
        romanization,
        romanization_spans: spans,
    })
}

/// The words of `text` with where each starts: each Chinese character by itself, and else each
/// run of text between spaces and Chinese characters.
fn words(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut rest = text.char_indices().peekable();
    std::iter::from_fn(move || {
        while rest
            .next_if(|(_, character)| character.is_whitespace())
            .is_some()
        {}
        let (start, first) = rest.next()?;
        let mut end = start + first.len_utf8();
        if !is_han(first) {
            while let Some((index, character)) =
                rest.next_if(|(_, character)| !character.is_whitespace() && !is_han(*character))
            {
                end = index + character.len_utf8();
            }
        }
        Some((start, text.get(start..end)?))
    })
}

fn is_han(character: char) -> bool {
    matches!(character, '\u{4E00}'..='\u{9FFF}' | '\u{3400}'..='\u{4DBF}' | '\u{20000}'..='\u{2A6DF}' | '\u{F900}'..='\u{FAFF}')
}

/// A word romanized where it has letters of a script Rufin romanizes.
fn romanized_word(word: &str) -> Option<String> {
    let mut output = String::new();
    let mut romanized = false;
    let mut hangul = Vec::new();
    let mut characters = word.chars().peekable();
    while let Some(character) = characters.next() {
        if let Some(syllable) = Syllable::of(character) {
            hangul.push(syllable);
            continue;
        }
        if !hangul.is_empty() {
            output.push_str(&korean(&hangul));
            hangul.clear();
            romanized = true;
        }
        let lower = lowercase(character);
        let next = characters.peek().copied().map(lowercase);
        let (text, pair) = match (lower, next) {
            // Greek and Armenian letter pairs that make one sound.
            ('ο', Some('υ' | 'ύ')) => ("ou", true),
            ('α', Some('υ' | 'ύ')) => ("av", true),
            ('ε', Some('υ' | 'ύ')) => ("ev", true),
            ('γ', Some('γ')) => ("ng", true),
            ('ո', Some('ւ')) => ("u", true),
            _ => match letter(lower) {
                Some(text) => (text, false),
                None => {
                    output.push(character);
                    continue;
                }
            },
        };
        if pair {
            characters.next();
        }
        romanized = true;
        if lower != character {
            // A capital letter starts its romanization with one.
            let mut letters = text.chars();
            output.extend(letters.next().map(|first| first.to_ascii_uppercase()));
            output.push_str(letters.as_str());
        } else {
            output.push_str(text);
        }
    }
    if !hangul.is_empty() {
        output.push_str(&korean(&hangul));
        romanized = true;
    }
    romanized.then_some(output)
}

/// The small letter of a Cyrillic, Greek, Armenian or Georgian capital.
fn lowercase(character: char) -> char {
    match character {
        // Georgian Mtavruli capitals and their Mkhedruli letters.
        '\u{1C90}'..='\u{1CBF}' => {
            char::from_u32(character as u32 - 0x1C90 + 0x10D0).unwrap_or(character)
        }
        _ => character.to_lowercase().next().unwrap_or(character),
    }
}

/// One small letter romanized: Cyrillic as English speakers write Russian, Ukrainian and the
/// Balkan languages, Greek by ELOT 743, Armenian by ISO 9985, and Georgian by its national system.
fn letter(character: char) -> Option<&'static str> {
    Some(match character {
        'а' => "a",
        'б' => "b",
        'в' => "v",
        'г' => "g",
        'ґ' => "g",
        'д' => "d",
        'ђ' => "dj",
        'е' => "e",
        'ё' => "yo",
        'є' => "ye",
        'ж' => "zh",
        'з' => "z",
        'ѕ' => "dz",
        'и' => "i",
        'і' => "i",
        'ї' => "yi",
        'й' => "y",
        'ј' => "j",
        'к' => "k",
        'л' => "l",
        'љ' => "lj",
        'м' => "m",
        'н' => "n",
        'њ' => "nj",
        'о' => "o",
        'п' => "p",
        'р' => "r",
        'с' => "s",
        'т' => "t",
        'ћ' => "c",
        'ќ' => "kj",
        'ѓ' => "gj",
        'у' => "u",
        'ў' => "w",
        'ф' => "f",
        'х' => "kh",
        'ц' => "ts",
        'ч' => "ch",
        'џ' => "dz",
        'ш' => "sh",
        'щ' => "shch",
        'ъ' | 'ь' => "",
        'ы' => "y",
        'э' => "e",
        'ю' => "yu",
        'я' => "ya",
        'α' | 'ά' => "a",
        'β' => "v",
        'γ' => "g",
        'δ' => "d",
        'ε' | 'έ' => "e",
        'ζ' => "z",
        'η' | 'ή' => "i",
        'θ' => "th",
        'ι' | 'ί' | 'ϊ' | 'ΐ' => "i",
        'κ' => "k",
        'λ' => "l",
        'μ' => "m",
        'ν' => "n",
        'ξ' => "x",
        'ο' | 'ό' => "o",
        'π' => "p",
        'ρ' => "r",
        'σ' | 'ς' => "s",
        'τ' => "t",
        'υ' | 'ύ' | 'ϋ' | 'ΰ' => "y",
        'φ' => "f",
        'χ' => "ch",
        'ψ' => "ps",
        'ω' | 'ώ' => "o",
        'ա' => "a",
        'բ' => "b",
        'գ' => "g",
        'դ' => "d",
        'ե' => "e",
        'զ' => "z",
        'է' => "e",
        'ը' => "y",
        'թ' => "t'",
        'ժ' => "zh",
        'ի' => "i",
        'լ' => "l",
        'խ' => "kh",
        'ծ' => "ts",
        'կ' => "k",
        'հ' => "h",
        'ձ' => "dz",
        'ղ' => "gh",
        'ճ' => "ch",
        'մ' => "m",
        'յ' => "y",
        'ն' => "n",
        'շ' => "sh",
        'ո' => "o",
        'չ' => "ch'",
        'պ' => "p",
        'ջ' => "j",
        'ռ' => "rr",
        'ս' => "s",
        'վ' => "v",
        'տ' => "t",
        'ր' => "r",
        'ց' => "ts'",
        'ւ' => "w",
        'փ' => "p'",
        'ք' => "k'",
        'օ' => "o",
        'ֆ' => "f",
        'և' => "ev",
        'ა' => "a",
        'ბ' => "b",
        'გ' => "g",
        'დ' => "d",
        'ე' => "e",
        'ვ' => "v",
        'ზ' => "z",
        'თ' => "t",
        'ი' => "i",
        'კ' => "k'",
        'ლ' => "l",
        'მ' => "m",
        'ნ' => "n",
        'ო' => "o",
        'პ' => "p'",
        'ჟ' => "zh",
        'რ' => "r",
        'ს' => "s",
        'ტ' => "t'",
        'უ' => "u",
        'ფ' => "p",
        'ქ' => "k",
        'ღ' => "gh",
        'ყ' => "q'",
        'შ' => "sh",
        'ჩ' => "ch",
        'ც' => "ts",
        'ძ' => "dz",
        'წ' => "ts'",
        'ჭ' => "ch'",
        'ხ' => "kh",
        'ჯ' => "j",
        'ჰ' => "h",
        _ => return None,
    })
}

/// A Hangul syllable: its first consonant, its vowel and its final consonant, by their places
/// in Unicode's order (a final of 0 is none).
#[derive(Clone, Copy)]
struct Syllable {
    initial: u8,
    vowel: u8,
    last: u8,
}

impl Syllable {
    fn of(character: char) -> Option<Self> {
        let index = (character as u32)
            .checked_sub(0xAC00)
            .filter(|index| *index < 11_172)?;
        Some(Self {
            initial: (index / 588) as u8,
            vowel: (index % 588 / 28) as u8,
            last: (index % 28) as u8,
        })
    }
}

// First consonants.
const G: u8 = 0;
const N: u8 = 2;
const D: u8 = 3;
const R: u8 = 5;
const M: u8 = 6;
const B: u8 = 7;
const S: u8 = 9;
const SS: u8 = 10;
const SILENT: u8 = 11;
const J: u8 = 12;
const CH: u8 = 14;
const K: u8 = 15;
const T: u8 = 16;
const P: u8 = 17;
const H: u8 = 18;
const VOWEL_I: u8 = 20;

const INITIALS: [&str; 19] = [
    "g", "kk", "n", "d", "tt", "r", "m", "b", "pp", "s", "ss", "", "j", "jj", "ch", "k", "t", "p",
    "h",
];
const VOWELS: [&str; 21] = [
    "a", "ae", "ya", "yae", "eo", "e", "yeo", "ye", "o", "wa", "wae", "oe", "yo", "u", "wo", "we",
    "wi", "yu", "eu", "ui", "i",
];

/// How a final consonant sounds before another consonant or at the end of a word.
#[derive(Clone, Copy, PartialEq)]
enum Coda {
    None,
    K,
    N,
    T,
    L,
    M,
    P,
    Ng,
}

impl Coda {
    fn of(last: u8) -> Self {
        match last {
            0 => Self::None,
            1 | 2 | 3 | 9 | 24 => Self::K,
            4 | 5 | 6 => Self::N,
            8 | 11 | 12 | 13 | 15 => Self::L,
            10 | 16 => Self::M,
            14 | 17 | 18 | 26 => Self::P,
            21 => Self::Ng,
            _ => Self::T,
        }
    }

    fn text(self) -> &'static str {
        match self {
            Self::None => "",
            Self::K => "k",
            Self::N => "n",
            Self::T => "t",
            Self::L => "l",
            Self::M => "m",
            Self::P => "p",
            Self::Ng => "ng",
        }
    }
}

/// A final consonant before a syllable that starts with a vowel: what stays, and the consonant
/// that carries over to start the next syllable.
fn carried(last: u8) -> (Coda, Option<u8>) {
    match last {
        1 => (Coda::None, Some(G)),
        2 => (Coda::None, Some(1)),
        3 => (Coda::K, Some(S)),
        4 | 6 => (Coda::None, Some(N)),
        5 => (Coda::N, Some(J)),
        7 => (Coda::None, Some(D)),
        8 | 15 => (Coda::None, Some(R)),
        9 => (Coda::L, Some(G)),
        10 => (Coda::L, Some(M)),
        11 => (Coda::L, Some(B)),
        12 => (Coda::L, Some(S)),
        13 => (Coda::L, Some(T)),
        14 => (Coda::L, Some(P)),
        16 => (Coda::None, Some(M)),
        17 => (Coda::None, Some(B)),
        18 => (Coda::P, Some(S)),
        19 => (Coda::None, Some(S)),
        20 => (Coda::None, Some(SS)),
        22 => (Coda::None, Some(J)),
        23 => (Coda::None, Some(CH)),
        24 => (Coda::None, Some(K)),
        25 => (Coda::None, Some(T)),
        26 => (Coda::None, Some(P)),
        21 => (Coda::Ng, None),
        _ => (Coda::None, None),
    }
}

/// A run of Hangul syllables by the Revised Romanization, with the sound changes where one
/// syllable meets the next: a final consonant carries over to a vowel, ㅎ makes its neighbour
/// aspirated, and consonants before ㄴ, ㅁ and ㄹ become nasal or liquid.
fn korean(syllables: &[Syllable]) -> String {
    let mut output = String::new();
    let mut initial = INITIALS[usize::from(syllables[0].initial)];
    for (index, syllable) in syllables.iter().enumerate() {
        output.push_str(initial);
        output.push_str(VOWELS[usize::from(syllable.vowel)]);
        let Some(next) = syllables.get(index + 1) else {
            output.push_str(Coda::of(syllable.last).text());
            break;
        };
        let (coda, next_initial) = meeting(syllable.last, next.initial, next.vowel);
        output.push_str(coda);
        initial = next_initial;
    }
    output
}

/// How a final consonant `last` and the next syllable's first consonant sound where they meet.
fn meeting(last: u8, next: u8, next_vowel: u8) -> (&'static str, &'static str) {
    let initial = |consonant: u8| INITIALS[usize::from(consonant)];
    if last == 0 {
        return ("", initial(next));
    }
    if next == SILENT {
        let (stays, carries) = carried(last);
        // ㄷ and ㅌ before 이 are said ㅈ and ㅊ.
        let carries = match carries {
            Some(D) if next_vowel == VOWEL_I => Some(J),
            Some(T) if next_vowel == VOWEL_I => Some(CH),
            carries => carries,
        };
        return (stays.text(), carries.map_or("", initial));
    }
    // A final ㅎ makes the consonant after it aspirated.
    let rest = match last {
        27 => Some(Coda::None),
        6 => Some(Coda::N),
        15 => Some(Coda::L),
        _ => None,
    };
    if let Some(rest) = rest {
        return match next {
            G => (rest.text(), "k"),
            D => (rest.text(), "t"),
            J => (rest.text(), "ch"),
            S => (rest.text(), "ss"),
            N if rest == Coda::L => ("l", "l"),
            N => ("n", "n"),
            _ => (rest.text(), initial(next)),
        };
    }
    let coda = Coda::of(last);
    match (coda, next) {
        // ㅎ after ㄱ, ㄷ, ㅂ and ㅈ makes them aspirated.
        (Coda::K, H) if last == 9 => ("l", "k"),
        (Coda::L, H) if last == 11 => ("l", "p"),
        (Coda::K, H) => ("", "k"),
        (Coda::T, H) if last == 22 => ("", "ch"),
        (Coda::T, H) => ("", "t"),
        (Coda::P, H) => ("", "p"),
        (Coda::K, N | M) => ("ng", initial(next)),
        (Coda::T, N | M) => ("n", initial(next)),
        (Coda::P, N | M) => ("m", initial(next)),
        (Coda::L, N) | (Coda::N | Coda::L, R) => ("l", "l"),
        (Coda::M | Coda::Ng, R) => (coda.text(), "n"),
        (Coda::K, R) => ("ng", "n"),
        (Coda::P, R) => ("m", "n"),
        (Coda::T, R) => ("n", "n"),
        _ => (coda.text(), initial(next)),
    }
}
