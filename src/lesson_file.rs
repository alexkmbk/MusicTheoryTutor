//! Урок в файле `.json`: ученик загружает его сам, без ИИ. Задания записаны так же,
//! как их передаёт ИИ в `start_exercises`. Формат описан в `lessons/README.md`.

use std::path::Path;

use serde::Deserialize;

use crate::{
    lesson::Exercise,
    library,
    mcp::{ExerciseParams, parse_series},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LessonFile {
    title: String,
    exercises: Vec<ExerciseParams>,
}

pub struct LoadedLesson {
    pub title: String,
    pub exercises: Vec<Exercise>,
}

pub fn load(path: &Path) -> Result<LoadedLesson, String> {
    parse(&library::load(path).map_err(|error| error.to_string())?)
}

fn parse(text: &str) -> Result<LoadedLesson, String> {
    let file: LessonFile =
        serde_json::from_str(text).map_err(|error| format!("ошибка в JSON: {error}"))?;
    Ok(LoadedLesson {
        title: file.title,
        exercises: parse_series(file.exercises)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_lessons_load() {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("lessons");
        let mut count = 0;
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "json") {
                let lesson = load(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
                assert!(lesson.exercises.iter().all(|e| e.details.is_some()));
                count += 1;
            }
        }
        assert!(count >= 2);
    }

    /// Пример из описания формата должен работать.
    #[test]
    fn documented_example_loads() {
        let text = include_str!("../lessons/README.md").replace('\r', "");
        let example = text.split("```json\n").nth(1).unwrap();
        let lesson = parse(example.split("```").next().unwrap()).ok().unwrap();
        assert_eq!(lesson.exercises.len(), 2);
    }

    #[test]
    fn mistakes_are_explained() {
        let error = |text: &str| parse(text).err().unwrap();
        assert!(error("{").starts_with("ошибка в JSON"));
        assert!(error(r#"{"title": "т", "exercises": []}"#).contains("заданий"));
        let typo = r#"{"title": "т", "exercises": [{"title": "", "instruction": "", "detials": "", "steps": [{"notes": ["C4"]}]}]}"#;
        assert!(error(typo).contains("detials"));
        let note = typo.replace("detials", "details").replace("C4", "H4");
        assert!(error(&note).starts_with("задание 1: шаг 1: "));
    }
}
