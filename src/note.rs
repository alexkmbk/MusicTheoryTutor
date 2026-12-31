//! Названия нот: разбор того, что прислал ИИ, и подписи для экрана.

use serde::{Deserialize, Serialize};

/// Какие названия нот видит ученик. Можно включить несколько или ни одного.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NoteNames {
    /// C, C♯, B♭, B.
    pub international: bool,
    /// C, Cis, B, H.
    pub german: bool,
    /// До, до♯, си♭, си.
    pub solfege: bool,
}

impl Default for NoteNames {
    fn default() -> Self {
        Self {
            international: true,
            german: false,
            solfege: false,
        }
    }
}

impl NoteNames {
    /// Все включённые названия ноты. Совпавшие (D и D) не повторяются.
    /// `octave` добавляет октаву к международному названию. В немецком она есть
    /// всегда, потому что от неё зависит регистр букв, в слоговом её нет.
    pub fn of(&self, note: Note, octave: bool) -> Vec<String> {
        let mut names: Vec<_> = [
            (self.international, note.international(octave)),
            (self.german, note.german()),
            (self.solfege, note.solfege()),
        ]
        .into_iter()
        .filter_map(|(enabled, name)| enabled.then_some(name))
        .collect();
        names.dedup();
        names
    }

    /// Описание для ИИ.
    pub fn describe(&self) -> Vec<&'static str> {
        [
            (self.international, "международная: C D E F G A B, F♯, B♭"),
            (
                self.german,
                "немецкая: c d e f g a h, fis, b (си-бемоль); октавы C2–C6: C c c¹ c² c³",
            ),
            (
                self.solfege,
                "слоговая, без октав: до ре ми фа соль ля си, фа♯, си♭",
            ),
        ]
        .into_iter()
        .filter_map(|(enabled, text)| enabled.then_some(text))
        .collect()
    }
}

const LETTERS: [char; 7] = ['C', 'D', 'E', 'F', 'G', 'A', 'B'];
/// Зависят от языка программы, пока он один — русский.
const SYLLABLES: [&str; 7] = ["до", "ре", "ми", "фа", "соль", "ля", "си"];
const SEMITONES: [i32; 7] = [0, 2, 4, 5, 7, 9, 11];

/// Нота вместе с написанием: C#4 и Db4 — одна клавиша, но разные ноты.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Note {
    pub midi: u8,
    letter: usize,
    accidental: i32,
    octave: i32,
}

impl Note {
    /// Нота для клавиши, написание которой неизвестно: чёрные считаются диезами.
    pub fn from_midi(midi: u8) -> Self {
        let semitone = i32::from(midi % 12);
        let letter = SEMITONES.iter().rposition(|&s| s <= semitone).unwrap_or(0);
        Self {
            midi,
            letter,
            accidental: semitone - SEMITONES[letter],
            octave: i32::from(midi / 12) - 1,
        }
    }

    /// Разбирает научную запись: C4, F#3, Bb4. До первой октавы — C4.
    pub fn parse(text: &str) -> Result<Self, String> {
        let error = || {
            format!(
                "не понимаю ноту «{text}», ожидается международная запись: C4, F#3, Bb4 (си-бемоль), B4 (си)"
            )
        };
        let mut rest = text.trim().chars();
        let first = rest.next().ok_or_else(error)?.to_ascii_uppercase();
        let letter = LETTERS.iter().position(|&l| l == first).ok_or_else(error)?;
        let rest = rest.as_str();
        let digits = rest.find(|c: char| c.is_ascii_digit() || c == '-');
        let (signs, octave) = rest.split_at(digits.ok_or_else(error)?);
        let accidental = match signs {
            "" => 0,
            "#" | "♯" => 1,
            "##" | "x" => 2,
            "b" | "♭" => -1,
            "bb" | "♭♭" => -2,
            _ => return Err(error()),
        };
        let octave: i32 = octave.parse().map_err(|_| error())?;
        let midi = octave
            .checked_add(1)
            .and_then(|octave| octave.checked_mul(12))
            .and_then(|base| base.checked_add(SEMITONES[letter] + accidental))
            .and_then(|midi| u8::try_from(midi).ok())
            .ok_or_else(error)?;
        Ok(Self {
            midi,
            letter,
            accidental,
            octave,
        })
    }

    /// Запись для ИИ, её же понимает `parse`.
    pub fn id(&self) -> String {
        let sign = ["bb", "b", "", "#", "##"][(self.accidental + 2) as usize];
        format!("{}{sign}{}", LETTERS[self.letter], self.octave)
    }

    /// Та же нота на другой клавише того же названия, то есть в другой октаве.
    pub fn moved_to(self, midi: u8) -> Self {
        Self {
            midi,
            octave: self.octave + (i32::from(midi) - i32::from(self.midi)) / 12,
            ..self
        }
    }

    fn sign(&self) -> &'static str {
        ["♭♭", "♭", "", "♯", "♯♯"][(self.accidental + 2) as usize]
    }

    pub fn international(&self, octave: bool) -> String {
        let name = format!("{}{}", LETTERS[self.letter], self.sign());
        if octave {
            format!("{name}{}", self.octave)
        } else {
            name
        }
    }

    fn solfege(&self) -> String {
        format!("{}{}", SYLLABLES[self.letter], self.sign())
    }

    /// Большая октава — C, малая — c, первая — c¹, контроктава — C₁.
    fn german(&self) -> String {
        const UPPER: [char; 10] = ['⁰', '¹', '²', '³', '⁴', '⁵', '⁶', '⁷', '⁸', '⁹'];
        const LOWER: [char; 10] = ['₀', '₁', '₂', '₃', '₄', '₅', '₆', '₇', '₈', '₉'];
        let name = self.german_name();
        match self.octave {
            2 => name,
            3 => name.to_lowercase(),
            octave if octave > 3 => {
                format!("{}{}", name.to_lowercase(), UPPER[(octave - 3) as usize])
            }
            octave => format!("{name}{}", LOWER[(2 - octave) as usize]),
        }
    }

    fn german_name(&self) -> String {
        let letter = match LETTERS[self.letter] {
            'B' => 'H',
            letter => letter,
        };
        match (letter, self.accidental) {
            ('H', -1) => "B".into(),
            // После гласной «e» выпадает: Es, As, Eses, Ases.
            ('E' | 'A', -1) => format!("{letter}s"),
            ('E' | 'A', -2) => format!("{letter}ses"),
            (_, accidental) => {
                let ending = ["eses", "es", "", "is", "isis"][(accidental + 2) as usize];
                format!("{letter}{ending}")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_survives_round_trip() {
        for midi in 0..=127 {
            let note = Note::from_midi(midi);
            assert_eq!(Note::parse(&note.id()), Ok(note));
        }
    }

    #[test]
    fn names_in_all_systems() {
        let all = NoteNames {
            international: true,
            german: true,
            solfege: true,
        };
        for (text, midi, names) in [
            ("C4", 60, ["C", "c¹", "до"].as_slice()),
            ("c#4", 61, &["C♯", "cis¹", "до♯"]),
            ("Db4", 61, &["D♭", "des¹", "ре♭"]),
            ("Eb4", 63, &["E♭", "es¹", "ми♭"]),
            ("Ab4", 68, &["A♭", "as¹", "ля♭"]),
            ("Bb3", 58, &["B♭", "b", "си♭"]),
            ("B3", 59, &["B", "h", "си"]),
            ("B#3", 60, &["B♯", "his", "си♯"]),
            ("Cb4", 59, &["C♭", "ces¹", "до♭"]),
            ("Bbb3", 57, &["B♭♭", "heses", "си♭♭"]),
            ("Ebb4", 62, &["E♭♭", "eses¹", "ми♭♭"]),
            ("F##4", 67, &["F♯♯", "fisis¹", "фа♯♯"]),
        ] {
            let note = Note::parse(text).unwrap();
            assert_eq!(note.midi, midi, "{text}");
            assert_eq!(all.of(note, false), names);
        }
        let solfege = NoteNames {
            international: false,
            ..all
        };
        assert_eq!(solfege.of(Note::from_midi(59), true), ["h", "си"]);
    }

    #[test]
    fn octaves_only_in_letter_names() {
        for (text, international, german) in [
            ("B1", "B1", "H₁"),
            ("C2", "C2", "C"),
            ("Bb2", "B♭2", "B"),
            ("F#3", "F♯3", "fis"),
            ("A4", "A4", "a¹"),
            ("C6", "C6", "c³"),
        ] {
            let note = Note::parse(text).unwrap();
            assert_eq!(note.international(true), international);
            assert_eq!(note.german(), german);
        }
        // Крайние ноты, которые понимает `parse`, не должны вызывать панику.
        for text in ["C-1", "Cb0", "B#-2", "G9", "Abb9", "Cb10"] {
            if let Ok(note) = Note::parse(text) {
                note.german();
            }
        }
        let moved = Note::parse("Bb4").unwrap().moved_to(46);
        assert_eq!(moved, Note::parse("Bb2").unwrap());
    }

    #[test]
    fn rejects_garbage() {
        for text in [
            "",
            "H4",
            "C",
            "C#",
            "C4x",
            "Cq4",
            "C99999999999",
            "C2147483647",
            "C-5",
            "до4",
        ] {
            assert!(Note::parse(text).is_err(), "{text}");
        }
    }
}
