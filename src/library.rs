//! Сценарии уроков: файлы `.md` в папке `lessons` рядом с программой.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use serde::Serialize;

use crate::audio::find_upwards;

const FOLDER: &str = "lessons";
const MAX_BYTES: u64 = 200_000;

#[derive(Debug, PartialEq, Serialize)]
pub struct Scenario {
    /// Имя файла, по нему урок читают.
    pub file: String,
    pub title: String,
}

/// Папка ищется как файл рояля: рядом с программой, затем выше.
pub fn folder() -> Option<PathBuf> {
    find_upwards(&std::env::current_exe().ok()?, FOLDER)
}

pub fn list(folder: &Path) -> io::Result<Vec<Scenario>> {
    let mut scenarios = Vec::new();
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        let is_scenario = path.is_file()
            && path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("md"))
            && !path
                .file_stem()
                .is_some_and(|s| s.eq_ignore_ascii_case("readme"));
        if let Some(file) = path.file_name().filter(|_| is_scenario) {
            let file = file.to_string_lossy().into_owned();
            // Нечитаемый файл остаётся в списке: причину покажет `read`.
            let text = load(&path).unwrap_or_default();
            let title = text.lines().find_map(|line| line.strip_prefix("# "));
            scenarios.push(Scenario {
                title: title.unwrap_or(&file).trim().to_owned(),
                file,
            });
        }
    }
    scenarios.sort_by(|a, b| a.file.cmp(&b.file));
    Ok(scenarios)
}

/// Читает только файлы из списка, поэтому путь наружу передать нельзя.
pub fn read(folder: &Path, file: &str) -> Result<String, String> {
    let scenarios = list(folder).map_err(|error| error.to_string())?;
    if !scenarios.iter().any(|scenario| scenario.file == file) {
        return Err(format!("урока «{file}» нет, список даёт list_lessons"));
    }
    load(&folder.join(file)).map_err(|error| format!("не удалось прочитать «{file}»: {error}"))
}

pub fn load(path: &Path) -> io::Result<String> {
    if fs::metadata(path)?.len() > MAX_BYTES {
        return Err(io::Error::other("файл больше 200 КБ"));
    }
    let text = fs::read_to_string(path)?;
    Ok(text.trim_start_matches('\u{feff}').to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_and_reads_only_scenarios() {
        let root = std::env::temp_dir().join(format!("mtt-lessons-{}", std::process::id()));
        let folder = root.join(FOLDER);
        fs::create_dir_all(&folder).unwrap();
        fs::write(root.join("secret.md"), "# Чужой").unwrap();
        fs::write(folder.join("README.md"), "# Описание").unwrap();
        fs::write(folder.join("notes.txt"), "x").unwrap();
        fs::write(folder.join("2.md"), "без заголовка").unwrap();
        fs::write(folder.join("1.md"), "\u{feff}# Трезвучие \r\nтекст").unwrap();

        let list = list(&folder).unwrap();
        let list: Vec<_> = list.iter().map(|s| (&*s.file, &*s.title)).collect();
        assert_eq!(list, [("1.md", "Трезвучие"), ("2.md", "2.md")]);
        assert!(read(&folder, "1.md").unwrap().ends_with("текст"));
        for bad in ["../secret.md", "README.md", "notes.txt", "", "3.md"] {
            assert!(read(&folder, bad).is_err(), "{bad}");
        }
        fs::remove_dir_all(&root).unwrap();
    }
}
