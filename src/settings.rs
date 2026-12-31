//! Настройки: хранение в файле и окно, в котором их меняют.

use std::{fs, io, path::PathBuf};

use gpui::{
    App, Bounds, Context, Div, Entity, Stateful, Task, TitlebarOptions, Window, WindowBounds,
    WindowHandle, WindowOptions, div, prelude::*, px, rgb, size,
};
use serde::{Deserialize, Serialize};

use crate::{BLUE, MUTED, Piano, note::NoteNames};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub note_names: NoteNames,
    /// Подписывать все клавиши, а не только «до» и подсвеченные.
    pub label_all_keys: bool,
    /// Показывать название нажатой клавиши над ней.
    pub pressed_popup: bool,
    /// Отправлять ИИ каждое нажатие в произвольном режиме.
    pub report_keys: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            note_names: NoteNames::default(),
            label_all_keys: false,
            pressed_popup: true,
            report_keys: true,
        }
    }
}

impl Settings {
    /// Если файла нет или он испорчен, берутся настройки по умолчанию.
    pub fn load() -> Self {
        path()
            .and_then(|path| fs::read_to_string(path).ok())
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> io::Result<()> {
        let path = path().ok_or_else(|| io::Error::other("не найдена папка настроек"))?;
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        fs::write(path, serde_json::to_string_pretty(self)?)
    }
}

fn path() -> Option<PathBuf> {
    let dir = if cfg!(windows) {
        PathBuf::from(std::env::var_os("APPDATA")?)
    } else {
        std::env::home_dir()?.join(".config")
    };
    Some(dir.join("MusicTheoryTutor").join("settings.json"))
}

pub struct SettingsWindow {
    piano: Entity<Piano>,
}

impl SettingsWindow {
    /// Нельзя вызывать, пока `Piano` обновляется: окно сразу читает его при отрисовке.
    pub fn open(piano: Entity<Piano>, cx: &mut App) -> Task<anyhow::Result<WindowHandle<Self>>> {
        let bounds = Bounds::centered(None, size(px(560.), px(400.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                is_resizable: false,
                is_minimizable: false,
                titlebar: Some(TitlebarOptions {
                    title: Some("Настройки".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |_, cx| {
                cx.new(|cx| {
                    cx.observe(&piano, |_, _, cx| cx.notify()).detach();
                    Self { piano }
                })
            },
        )
    }

    /// Флажок. `change` выполняется по щелчку.
    fn checkbox(
        &self,
        id: &'static str,
        label: &'static str,
        checked: bool,
        change: fn(&mut Settings),
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        div()
            .id(id)
            .flex()
            .items_center()
            .gap_3()
            .cursor_pointer()
            .hover(|style| style.opacity(0.85))
            .child(
                div()
                    .flex_none()
                    .size(px(20.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_sm()
                    .border_1()
                    .border_color(rgb(if checked { BLUE } else { MUTED }))
                    .text_color(rgb(0x11111b))
                    .when(checked, |mark| mark.bg(rgb(BLUE)).child("✓")),
            )
            .child(label)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.piano.update(cx, |piano, cx| {
                    let mut settings = piano.settings;
                    change(&mut settings);
                    piano.change_settings(settings, cx);
                });
            }))
    }
}

fn section(title: &'static str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(div().text_lg().child(title))
}

impl Render for SettingsWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = self.piano.read(cx).settings;
        let names = settings.note_names;
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_5()
            .p_4()
            .bg(rgb(0x1e1e2e))
            .text_color(rgb(0xcdd6f4))
            .child(
                section("Названия нот")
                    .child(self.checkbox(
                        "international",
                        "Буквенная (международная): C, D, E, F, G, A, B",
                        names.international,
                        |s| s.note_names.international ^= true,
                        cx,
                    ))
                    .child(self.checkbox(
                        "german",
                        "Немецкая (традиционная в РФ): C, D, E, F, G, A, H",
                        names.german,
                        |s| s.note_names.german ^= true,
                        cx,
                    ))
                    .child(self.checkbox(
                        "solfege",
                        "Слоговая (сольфеджио): до, ре, ми, фа, соль, ля, си",
                        names.solfege,
                        |s| s.note_names.solfege ^= true,
                        cx,
                    )),
            )
            .child(
                section("Клавиатура")
                    .child(self.checkbox(
                        "labels",
                        "Подписывать все клавиши",
                        settings.label_all_keys,
                        |s| s.label_all_keys ^= true,
                        cx,
                    ))
                    .child(self.checkbox(
                        "popup",
                        "Показывать название нажатой клавиши над ней",
                        settings.pressed_popup,
                        |s| s.pressed_popup ^= true,
                        cx,
                    )),
            )
            .child(section("Произвольный режим").child(self.checkbox(
                "report",
                "Отправлять ИИ каждое нажатие",
                settings.report_keys,
                |s| s.report_keys ^= true,
                cx,
            )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_fields_get_defaults() {
        let parse = |text| serde_json::from_str::<Settings>(text).unwrap();
        assert_eq!(parse("{}"), Settings::default());
        let german = parse(r#"{"note_names": {"german": true}}"#);
        assert!(german.note_names.german && german.note_names.international);
        let text = serde_json::to_string(&german).unwrap();
        assert_eq!(parse(&text), german);
    }
}
