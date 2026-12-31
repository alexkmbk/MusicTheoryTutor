//! Геометрия клавиатуры. Все координаты — доли ширины и высоты клавиатуры (0..1).

pub const FIRST_KEY: u8 = 36; // C2
pub const LAST_KEY: u8 = 84; // C6
pub const BLACK_KEY_HEIGHT: f32 = 0.62;

const BLACK_KEY_WIDTH: f32 = 0.6; // в долях ширины белой клавиши
const MIN_VELOCITY: f32 = 35.;
const MAX_VELOCITY: f32 = 120.;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Key {
    /// Номер ноты MIDI, 60 — до первой октавы (C4).
    pub note: u8,
    pub black: bool,
    pub left: f32,
    pub width: f32,
}

impl Key {
    fn height(&self) -> f32 {
        if self.black { BLACK_KEY_HEIGHT } else { 1. }
    }

    fn contains(&self, x: f32, y: f32) -> bool {
        (self.left..self.left + self.width).contains(&x) && (0. ..self.height()).contains(&y)
    }
}

/// Нота «до», с неё начинается октава.
pub fn is_c(note: u8) -> bool {
    note.is_multiple_of(12)
}

fn is_black(note: u8) -> bool {
    matches!(note % 12, 1 | 3 | 6 | 8 | 10)
}

/// Все клавиши: сначала белые, затем чёрные, то есть в порядке отрисовки.
pub fn keys() -> Vec<Key> {
    let white_count = (FIRST_KEY..=LAST_KEY).filter(|&n| !is_black(n)).count();
    let white_width = 1. / white_count as f32;
    let mut white = Vec::new();
    let mut black = Vec::new();
    for note in FIRST_KEY..=LAST_KEY {
        let edge = white.len() as f32 * white_width;
        if is_black(note) {
            let width = white_width * BLACK_KEY_WIDTH;
            black.push(Key {
                note,
                black: true,
                left: edge - width / 2.,
                width,
            });
        } else {
            white.push(Key {
                note,
                black: false,
                left: edge,
                width: white_width,
            });
        }
    }
    white.append(&mut black);
    white
}

/// Клавиша под точкой и сила удара: чем ниже по клавише, тем громче.
pub fn hit_test(keys: &[Key], x: f32, y: f32) -> Option<(u8, u8)> {
    // Чёрные лежат поверх белых, поэтому ищем с конца.
    let key = keys.iter().rev().find(|key| key.contains(x, y))?;
    let depth = y / key.height();
    let velocity = MIN_VELOCITY + (MAX_VELOCITY - MIN_VELOCITY) * depth;
    Some((key.note, velocity as u8))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_four_octaves() {
        let keys = keys();
        assert_eq!(keys.len(), 49);
        assert_eq!(keys.iter().filter(|k| !k.black).count(), 29);
    }

    #[test]
    fn every_key_is_reachable() {
        let keys = keys();
        for key in &keys {
            // Белые проверяем внизу, где их не закрывают чёрные.
            let y = if key.black { 0.3 } else { 0.9 };
            let hit = hit_test(&keys, key.left + key.width / 2., y);
            assert_eq!(hit.map(|(note, _)| note), Some(key.note));
        }
    }

    #[test]
    fn black_key_covers_white_only_at_the_top() {
        let keys = keys();
        let c_sharp = keys.iter().find(|k| k.note == 37).unwrap();
        let x = c_sharp.left + c_sharp.width * 0.25;
        assert_eq!(hit_test(&keys, x, 0.5).unwrap().0, 37);
        assert_eq!(hit_test(&keys, x, 0.7).unwrap().0, 36);
    }

    #[test]
    fn lower_is_louder_and_outside_is_none() {
        let keys = keys();
        assert!(hit_test(&keys, 0.01, 0.95).unwrap().1 > hit_test(&keys, 0.01, 0.1).unwrap().1);
        for (x, y) in [(-0.01, 0.5), (1.01, 0.5), (0.5, -0.01), (0.5, 1.01)] {
            assert_eq!(hit_test(&keys, x, y), None);
        }
    }
}
