//! Урок: задание, проверка нажатий и отчёт для ИИ. Не знает ни об экране, ни о звуке.

use std::{
    collections::VecDeque,
    mem,
    time::{Duration, Instant},
};

use serde::Serialize;

use crate::note::Note;

const HISTORY: usize = 200;
/// Сколько тишины считать концом свободной игры.
const PAUSE: Duration = Duration::from_millis(2500);
/// После скольких ошибок на шаге подсветить нужную клавишу.
const MISTAKES_BEFORE_REVEAL: usize = 3;

/// Когда подсвечивать клавиши, которые нужно нажать.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Reveal {
    Always,
    AfterMistakes,
    /// Только когда ученик сам нажал «Подсказка».
    OnRequest,
}

/// Одна нота или аккорд. Ноты аккорда нажимают мышью по очереди в любом порядке.
pub struct Step {
    pub notes: Vec<Note>,
    pub hint: Option<String>,
}

pub struct Exercise {
    pub title: String,
    pub instruction: String,
    /// Подробная подсказка в Markdown, открывается отдельным окном.
    pub details: Option<String>,
    steps: Vec<Step>,
    reveal: Reveal,
    any_octave: bool,
    current: usize,
    /// Какие ноты текущего шага уже взяты.
    taken: Vec<bool>,
    step_mistakes: usize,
    hint_requested: bool,
    mistakes: Vec<Mistake>,
    hints_used: usize,
    started: Instant,
    /// Когда задание выполнено или отменено.
    finished: Option<Instant>,
    /// Которая по счёту попытка: ученик может вернуться к заданию.
    attempt: usize,
    /// С какого времени ученик просто пробует клавиши, а задание стоит.
    paused: Option<Instant>,
    /// Верно нажатые клавиши: горят до конца задания.
    green: Vec<Note>,
    /// Ошибочные клавиши: горят до следующей верной.
    red: Vec<Note>,
    /// Ученик ушёл в произвольный режим, задание больше не показываем.
    hidden: bool,
}

impl Exercise {
    pub fn new(
        title: String,
        instruction: String,
        details: Option<String>,
        steps: Vec<Step>,
        reveal: Reveal,
        any_octave: bool,
    ) -> Self {
        assert!(steps.iter().all(|step| !step.notes.is_empty()) && !steps.is_empty());
        Self {
            title,
            instruction,
            details,
            taken: vec![false; steps[0].notes.len()],
            steps,
            reveal,
            any_octave,
            current: 0,
            step_mistakes: 0,
            hint_requested: false,
            mistakes: Vec::new(),
            hints_used: 0,
            started: Instant::now(),
            finished: None,
            attempt: 1,
            paused: None,
            green: Vec::new(),
            red: Vec::new(),
            hidden: false,
        }
    }

    /// Начинает задание с чистого листа.
    fn restart(&mut self) {
        let attempt = self.attempt + usize::from(self.touched());
        *self = Self {
            attempt,
            ..Self::new(
                mem::take(&mut self.title),
                mem::take(&mut self.instruction),
                self.details.take(),
                mem::take(&mut self.steps),
                self.reveal,
                self.any_octave,
            )
        };
    }

    /// Ученик уже что-то сделал, а не просто пролистнул задание.
    fn touched(&self) -> bool {
        self.current > 0
            || self.taken.contains(&true)
            || !self.mistakes.is_empty()
            || self.hints_used > 0
    }

    pub fn active(&self) -> bool {
        self.finished.is_none()
    }

    pub fn paused(&self) -> bool {
        self.paused.is_some()
    }

    /// Сколько шагов выполнено и сколько всего.
    pub fn progress(&self) -> (usize, usize) {
        (self.current, self.steps.len())
    }

    pub fn mistakes(&self) -> usize {
        self.mistakes.len()
    }

    fn revealed(&self) -> bool {
        self.hint_requested
            || match self.reveal {
                Reveal::Always => true,
                Reveal::AfterMistakes => self.step_mistakes >= MISTAKES_BEFORE_REVEAL,
                Reveal::OnRequest => false,
            }
    }

    /// Клавиши, которые сейчас нужно подсветить как ответ.
    pub fn revealed_notes(&self) -> impl Iterator<Item = Note> {
        let step = self.steps.get(self.current).filter(|_| self.revealed());
        step.into_iter()
            .flat_map(|step| &step.notes)
            .zip(&self.taken)
            .filter(|&(_, &taken)| !taken)
            .map(|(&note, _)| note)
    }

    pub fn green(&self) -> &[Note] {
        &self.green
    }

    pub fn red(&self) -> &[Note] {
        &self.red
    }

    /// Подсказка к шагу видна после первой ошибки или по просьбе ученика.
    pub fn hint(&self) -> Option<&str> {
        let step = self.steps.get(self.current)?;
        let visible = self.step_mistakes > 0 || self.hint_requested;
        step.hint.as_deref().filter(|_| visible)
    }

    fn press(&mut self, midi: u8, now: Instant) -> Feedback {
        let same = |note: &Note| {
            if self.any_octave {
                note.midi % 12 == midi % 12
            } else {
                note.midi == midi
            }
        };
        let step = &self.steps[self.current];
        let free = (0..step.notes.len()).find(|&i| !self.taken[i] && same(&step.notes[i]));
        let Some(index) = free else {
            if let Some(note) = step.notes.iter().find(|note| same(note)) {
                return Feedback::Repeated(note.moved_to(midi));
            }
            self.mistakes.push(Mistake {
                step: self.current + 1,
                expected: ids(&step.notes),
                played: Note::from_midi(midi).id(),
            });
            self.step_mistakes += 1;
            self.red.push(Note::from_midi(midi));
            return Feedback::Wrong(Note::from_midi(midi));
        };
        // Написание берём из задания: си-бемоль, а не ля-диез.
        let note = step.notes[index].moved_to(midi);
        self.taken[index] = true;
        self.red.clear();
        self.green.retain(|other| other.midi != midi);
        self.green.push(note);
        if self.taken.contains(&false) {
            return Feedback::Correct(note);
        }
        self.current += 1;
        self.step_mistakes = 0;
        self.hint_requested = false;
        match self.steps.get(self.current) {
            Some(next) => {
                self.taken = vec![false; next.notes.len()];
                Feedback::Correct(note)
            }
            None => {
                self.taken.clear();
                self.finished = Some(now);
                Feedback::Finished(note)
            }
        }
    }

    fn report(&self, (number, total): (usize, usize)) -> ExerciseReport {
        let end = self.finished.or(self.paused).unwrap_or_else(Instant::now);
        ExerciseReport {
            number,
            total,
            attempt: self.attempt,
            title: self.title.clone(),
            finished: self.current == self.steps.len(),
            steps_done: self.current,
            steps_total: self.steps.len(),
            waiting_for: self.steps.get(self.current).map(|step| ids(&step.notes)),
            mistakes: self.mistakes.clone(),
            hints_used: self.hints_used,
            paused: self.paused(),
            seconds: seconds(end - self.started),
        }
    }
}

/// Ответ на последнее нажатие.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Feedback {
    Correct(Note),
    Wrong(Note),
    /// Эта нота аккорда уже взята. Ошибкой не считается.
    Repeated(Note),
    /// Верно, и это был последний шаг.
    Finished(Note),
}

impl Feedback {
    /// Нажатая нота.
    pub fn note(&self) -> Note {
        match *self {
            Feedback::Correct(note)
            | Feedback::Wrong(note)
            | Feedback::Repeated(note)
            | Feedback::Finished(note) => note,
        }
    }
}

struct Played {
    midi: u8,
    velocity: u8,
    at: Instant,
}

#[derive(Clone, Debug, Serialize)]
pub struct Mistake {
    step: usize,
    expected: Vec<String>,
    played: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct ExerciseReport {
    /// Номер задания в серии и сколько их всего.
    number: usize,
    total: usize,
    attempt: usize,
    title: String,
    finished: bool,
    steps_done: usize,
    steps_total: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    waiting_for: Option<Vec<String>>,
    mistakes: Vec<Mistake>,
    hints_used: usize,
    /// Ученик нажал «Тренировка»: играет сам, нажатия не проверяются.
    paused: bool,
    /// Без времени на пробы.
    seconds: f32,
}

#[derive(Clone, Debug, Serialize)]
pub struct PlayedReport {
    note: String,
    velocity: u8,
    seconds_ago: f32,
}

/// Чем закончилось ожидание ученика.
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Outcome {
    ExerciseFinished {
        exercise: ExerciseReport,
    },
    /// Ученик начал задание, но ушёл к другому или начал заново, не закончив.
    ExerciseSkipped {
        exercise: ExerciseReport,
    },
    /// Ученик отказался от всей серии, `exercise` — где он остановился.
    ExerciseCancelled {
        exercise: ExerciseReport,
    },
    ExerciseInProgress {
        exercise: ExerciseReport,
    },
    Played {
        notes: Vec<PlayedReport>,
    },
    Silence,
}

#[derive(Default)]
pub struct Lesson {
    /// Серия заданий, может состоять из одного.
    series: Vec<Exercise>,
    index: usize,
    /// Ученик отказался от серии.
    cancelled: bool,
    /// Итоги, которые ИИ ещё не получил, по порядку.
    results: VecDeque<Outcome>,
    pub feedback: Option<Feedback>,
    history: VecDeque<Played>,
    /// Сколько последних нот ИИ ещё не видел.
    unread: usize,
}

impl Lesson {
    pub fn start(&mut self, series: Vec<Exercise>) {
        self.series = series;
        self.index = 0;
        self.cancelled = false;
        self.results.clear();
        self.feedback = None;
        self.unread = 0;
    }

    /// Заменяет серию по просьбе ученика. Возвращает итог прежней, если она не закончена.
    pub fn replace(&mut self, series: Vec<Exercise>) -> Option<Outcome> {
        let outcome = self.cancel();
        // Итоги прежней серии ИИ ещё может спросить.
        let results = mem::take(&mut self.results);
        self.start(series);
        self.results = results;
        outcome
    }

    /// Снимает задания. Возвращает итоги, которых ИИ ещё не видел, и
    /// незаконченное задание.
    pub fn stop(&mut self) -> Vec<Outcome> {
        let mut results: Vec<_> = self.results.drain(..).collect();
        if self.exercise_active() {
            let exercise = self.exercise_report();
            results.extend(exercise.map(|exercise| Outcome::ExerciseInProgress { exercise }));
        }
        self.start(Vec::new());
        results
    }

    fn exercise(&self) -> Option<&Exercise> {
        self.series.get(self.index)
    }

    /// Текущее задание, если оно ещё не закончено.
    fn active_mut(&mut self) -> Option<&mut Exercise> {
        self.series.get_mut(self.index).filter(|e| e.active())
    }

    pub fn exercise_active(&self) -> bool {
        self.exercise().is_some_and(Exercise::active)
    }

    /// Номер текущего задания и сколько их в серии. `None`, если серии нет.
    pub fn position(&self) -> Option<(usize, usize)> {
        let open = !self.series.is_empty() && !self.cancelled;
        open.then_some((self.index + 1, self.series.len()))
    }

    pub fn has_previous(&self) -> bool {
        self.position().is_some_and(|(number, _)| number > 1)
    }

    pub fn has_next(&self) -> bool {
        self.position()
            .is_some_and(|(number, total)| number < total)
    }

    /// Серия не закончена, и от неё ещё можно отказаться.
    pub fn can_cancel(&self) -> bool {
        self.exercise_active() || self.has_next()
    }

    /// «Следующее задание». Возвращает итог, если прошлое брошено на середине.
    pub fn next(&mut self) -> Option<Outcome> {
        self.has_next().then(|| self.open(self.index + 1))?
    }

    /// «Предыдущее задание».
    pub fn previous(&mut self) -> Option<Outcome> {
        self.has_previous().then(|| self.open(self.index - 1))?
    }

    /// Есть что начинать заново.
    pub fn can_repeat(&self) -> bool {
        self.position().is_some() && self.exercise().is_some_and(Exercise::touched)
    }

    /// «Повторить»: текущее задание с начала.
    pub fn repeat(&mut self) -> Option<Outcome> {
        self.can_repeat().then(|| self.open(self.index))?
    }

    fn open(&mut self, index: usize) -> Option<Outcome> {
        let skipped = self.exercise().is_some_and(|e| e.active() && e.touched());
        let exercise = self.exercise_report().filter(|_| skipped);
        self.index = index;
        self.series[index].restart();
        self.feedback = None;
        // Ноты, сыгранные между заданиями, к новому не относятся.
        self.unread = 0;
        self.conclude(Outcome::ExerciseSkipped {
            exercise: exercise?,
        })
    }

    /// Ставит итог в очередь для ИИ и возвращает его же.
    fn conclude(&mut self, outcome: Outcome) -> Option<Outcome> {
        self.results.push_back(outcome.clone());
        Some(outcome)
    }

    /// Возвращает итог, если это нажатие закончило задание.
    pub fn press(&mut self, midi: u8, velocity: u8) -> Option<Outcome> {
        // Пробы остаются между учеником и пианино.
        if self.trying() {
            return None;
        }
        let at = Instant::now();
        if self.history.len() == HISTORY {
            self.history.pop_front();
        }
        self.history.push_back(Played { midi, velocity, at });
        self.feedback = None;
        // Ноты задания попадают в отчёт о нём, а не в свободную игру.
        if let Some(exercise) = self.active_mut() {
            let feedback = exercise.press(midi, at);
            self.feedback = Some(feedback);
            if !matches!(feedback, Feedback::Finished(_)) {
                return None;
            }
            let exercise = self.exercise_report()?;
            return self.conclude(Outcome::ExerciseFinished { exercise });
        }
        if let Some(finished) = self.series.get_mut(self.index) {
            finished.hidden = true;
        }
        self.unread = (self.unread + 1).min(self.history.len());
        None
    }

    /// Текущее задание серии, даже если ученик уже играет своё.
    pub fn opened(&self) -> Option<&Exercise> {
        self.position().and_then(|_| self.exercise())
    }

    /// Задание, которое видит ученик.
    pub fn shown(&self) -> Option<&Exercise> {
        self.exercise().filter(|exercise| !exercise.hidden)
    }

    /// Идёт задание, и нажатия проверяются.
    pub fn checking(&self) -> bool {
        self.exercise_active() && !self.trying()
    }

    /// Ученик пробует клавиши, не выполняя задание.
    pub fn trying(&self) -> bool {
        self.exercise().is_some_and(|e| e.active() && e.paused())
    }

    /// «Тренировка» и «Продолжить». Прогресс и подсветка не меняются.
    pub fn toggle_trying(&mut self) {
        if let Some(exercise) = self.active_mut() {
            match exercise.paused.take() {
                Some(since) => exercise.started += since.elapsed(),
                None => exercise.paused = Some(Instant::now()),
            }
        }
    }

    /// Ученик отказался от серии.
    pub fn cancel(&mut self) -> Option<Outcome> {
        if !self.can_cancel() {
            return None;
        }
        if let Some(exercise) = self.active_mut() {
            exercise.finished = Some(exercise.paused.take().unwrap_or_else(Instant::now));
        }
        self.series[self.index].hidden = true;
        self.cancelled = true;
        self.feedback = None;
        let exercise = self.exercise_report()?;
        self.conclude(Outcome::ExerciseCancelled { exercise })
    }

    pub fn request_hint(&mut self) {
        if let Some(exercise) = self.active_mut()
            && !exercise.hint_requested
        {
            exercise.hint_requested = true;
            exercise.hints_used += 1;
        }
    }

    pub fn exercise_report(&self) -> Option<ExerciseReport> {
        let position = (self.index + 1, self.series.len());
        Some(self.exercise()?.report(position))
    }

    pub fn recent(&self, count: usize) -> Vec<PlayedReport> {
        let skip = self.history.len().saturating_sub(count);
        let notes = self.history.iter().skip(skip);
        notes
            .map(|played| PlayedReport {
                note: Note::from_midi(played.midi).id(),
                velocity: played.velocity,
                seconds_ago: seconds(played.at.elapsed()),
            })
            .collect()
    }

    /// Есть ли что сообщить ИИ. `Err` — ещё нет; внутри время, через которое
    /// стоит спросить снова, даже если ученик ничего не нажмёт.
    /// С `last` отвечает всегда.
    pub fn poll(&mut self, last: bool) -> Result<Outcome, Option<Duration>> {
        if let Some(outcome) = self.results.pop_front() {
            return Ok(outcome);
        }
        if self.exercise_active() {
            let exercise = self.exercise_report().filter(|_| last).ok_or(None)?;
            return Ok(Outcome::ExerciseInProgress { exercise });
        }
        let Some(played) = self.history.back().filter(|_| self.unread > 0) else {
            return if last {
                Ok(Outcome::Silence)
            } else {
                Err(None)
            };
        };
        let left = PAUSE.saturating_sub(played.at.elapsed());
        if !last && !left.is_zero() {
            return Err(Some(left));
        }
        let notes = self.recent(self.unread);
        self.unread = 0;
        Ok(Outcome::Played { notes })
    }
}

fn ids(notes: &[Note]) -> Vec<String> {
    notes.iter().map(Note::id).collect()
}

fn seconds(duration: Duration) -> f32 {
    (duration.as_secs_f32() * 10.).round() / 10.
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lesson(steps: &[&[&str]], reveal: Reveal, any_octave: bool) -> Lesson {
        let mut lesson = Lesson::default();
        lesson.start(vec![exercise(steps, reveal, any_octave)]);
        lesson
    }

    fn exercise(steps: &[&[&str]], reveal: Reveal, any_octave: bool) -> Exercise {
        let steps = steps
            .iter()
            .map(|notes| Step {
                notes: notes.iter().map(|n| Note::parse(n).unwrap()).collect(),
                hint: Some("подсказка".into()),
            })
            .collect();
        Exercise::new("т".into(), "и".into(), None, steps, reveal, any_octave)
    }

    /// Серия, где задание — одна нота.
    fn series(notes: &[&str]) -> Lesson {
        let one = |note: &&str| exercise(&[&[note]], Reveal::OnRequest, false);
        let mut lesson = Lesson::default();
        lesson.start(notes.iter().map(one).collect());
        lesson
    }

    fn revealed(lesson: &Lesson) -> Vec<u8> {
        let exercise = lesson.exercise().unwrap();
        exercise.revealed_notes().map(|n| n.midi).collect()
    }

    #[test]
    fn chord_is_taken_in_any_order() {
        let mut lesson = lesson(&[&["C4", "E4", "G4"], &["C5"]], Reveal::Always, false);
        lesson.press(67, 80);
        assert!(matches!(lesson.feedback, Some(Feedback::Correct(_))));
        assert_eq!(revealed(&lesson), [60, 64]);
        lesson.press(67, 80);
        assert!(matches!(lesson.feedback, Some(Feedback::Repeated(_))));
        lesson.press(60, 80);
        lesson.press(64, 80);
        assert_eq!(revealed(&lesson), [72]);
        assert!(matches!(lesson.poll(false), Err(None)));
        lesson.press(72, 80);
        assert!(matches!(lesson.feedback, Some(Feedback::Finished(_))));
        let Ok(Outcome::ExerciseFinished { exercise }) = lesson.poll(false) else {
            panic!()
        };
        assert_eq!((exercise.steps_done, exercise.mistakes.len()), (2, 0));
        // Итог сообщается один раз, дальше идёт свободная игра.
        assert!(matches!(lesson.poll(true), Ok(Outcome::Silence)));
    }

    #[test]
    fn mistakes_open_hint_then_key() {
        let mut lesson = lesson(&[&["Eb4"], &["F4"]], Reveal::AfterMistakes, false);
        assert_eq!(lesson.exercise().unwrap().hint(), None);
        for count in 1..=3 {
            assert!(revealed(&lesson).is_empty());
            lesson.press(64, 80);
            assert_eq!(lesson.exercise().unwrap().mistakes(), count);
            assert!(lesson.exercise().unwrap().hint().is_some());
        }
        assert_eq!(revealed(&lesson), [63]);
        lesson.press(63, 80);
        assert!(revealed(&lesson).is_empty());
        let Some(Outcome::ExerciseInProgress { exercise: report }) = lesson.stop().pop() else {
            panic!()
        };
        assert_eq!(report.mistakes[0].expected, ["Eb4"]);
        assert_eq!(report.mistakes[0].played, "E4");
        assert!(lesson.exercise().is_none());
    }

    #[test]
    fn green_stays_and_red_lasts_until_next_correct() {
        let mut lesson = lesson(&[&["C4"], &["Eb4"], &["G4"]], Reveal::OnRequest, false);
        let lit = |lesson: &Lesson| {
            let exercise = lesson.exercise().unwrap();
            [exercise.green(), exercise.red()].map(|notes| ids(notes).join(" "))
        };
        lesson.press(60, 80);
        lesson.press(62, 80);
        lesson.press(64, 80);
        assert_eq!(lit(&lesson), ["C4", "D4 E4"]);
        lesson.press(63, 80);
        assert_eq!(lit(&lesson), ["C4 Eb4", ""]);
        lesson.press(67, 80);
        assert_eq!(lit(&lesson), ["C4 Eb4 G4", ""]);
        // Итог виден, пока ученик не начал играть своё.
        assert!(lesson.shown().is_some());
        lesson.press(60, 80);
        assert!(lesson.shown().is_none());
        assert!(matches!(
            lesson.poll(false),
            Ok(Outcome::ExerciseFinished { .. })
        ));
        assert!(matches!(lesson.poll(true), Ok(Outcome::Played { notes }) if notes.len() == 1));
    }

    #[test]
    fn cancelled_exercise_is_reported_once() {
        let mut lesson = lesson(&[&["C4"], &["D4"]], Reveal::Always, false);
        lesson.press(60, 80);
        assert!(lesson.results.is_empty());
        lesson.cancel();
        assert!(lesson.shown().is_none() && !lesson.exercise_active());
        let Ok(Outcome::ExerciseCancelled { exercise }) = lesson.poll(false) else {
            panic!()
        };
        assert_eq!((exercise.finished, exercise.steps_done), (false, 1));
        assert!(matches!(lesson.poll(true), Ok(Outcome::Silence)));
    }

    #[test]
    fn series_waits_for_button_and_keeps_results() {
        let mut lesson = series(&["C4", "D4", "E4"]);
        assert!(!lesson.has_previous() && lesson.previous().is_none());
        assert!(lesson.press(60, 80).is_some());
        // Итог остаётся на экране, пока ученик не нажмёт кнопку.
        assert_eq!(lesson.position(), Some((1, 3)));
        assert!(lesson.shown().is_some() && lesson.can_cancel());
        // Ноты между заданиями не становятся ответом на следующее.
        lesson.press(62, 80);
        assert!(lesson.next().is_none());
        assert_eq!((lesson.position(), lesson.feedback), (Some((2, 3)), None));
        assert!(lesson.shown().is_some_and(|e| e.green().is_empty()));
        lesson.press(62, 80);
        lesson.next();
        lesson.press(64, 80);
        assert!(!lesson.has_next() && !lesson.can_cancel());
        assert!(lesson.next().is_none());
        assert_eq!(lesson.position(), Some((3, 3)));
        // ИИ всё это время не спрашивал, но не потерял ни одного итога.
        for number in 1..=3 {
            let Ok(Outcome::ExerciseFinished { exercise }) = lesson.poll(false) else {
                panic!()
            };
            assert_eq!((exercise.number, exercise.total), (number, 3));
        }
        assert!(matches!(lesson.poll(true), Ok(Outcome::Silence)));
    }

    #[test]
    fn returning_starts_new_attempt() {
        let mut lesson = series(&["C4", "D4"]);
        // Пролистывание попыткой не считается и ИИ не беспокоит.
        assert!(lesson.next().is_none() && lesson.previous().is_none());
        lesson.press(61, 80);
        lesson.toggle_trying();
        let Some(Outcome::ExerciseSkipped { exercise }) = lesson.next() else {
            panic!()
        };
        assert_eq!((exercise.attempt, exercise.mistakes.len()), (1, 1));
        lesson.previous();
        assert!(lesson.checking());
        let Some(Outcome::ExerciseFinished { exercise }) = lesson.press(60, 80) else {
            panic!()
        };
        assert_eq!((exercise.attempt, exercise.mistakes.len()), (2, 0));
        assert_eq!(lesson.stop().len(), 2);
        assert!(lesson.position().is_none());
    }

    #[test]
    fn repeat_restarts_current_exercise() {
        let mut lesson = series(&["C4", "D4"]);
        assert!(!lesson.can_repeat() && lesson.repeat().is_none());
        lesson.press(61, 80);
        let Some(Outcome::ExerciseSkipped { exercise }) = lesson.repeat() else {
            panic!()
        };
        assert_eq!((exercise.attempt, exercise.mistakes.len()), (1, 1));
        assert!(lesson.shown().is_some_and(|e| e.red().is_empty()));
        // Законченное тоже можно повторить, даже если уже сыграно своё.
        lesson.press(60, 80);
        lesson.press(72, 80);
        assert!(lesson.shown().is_none() && lesson.repeat().is_none());
        assert!(lesson.checking() && lesson.shown().is_some());
        assert_eq!(lesson.position(), Some((1, 2)));
        assert_eq!(lesson.exercise_report().unwrap().attempt, 3);
        lesson.cancel();
        assert!(!lesson.can_repeat());
    }

    #[test]
    fn replaced_series_keeps_its_results() {
        let mut lesson = series(&["C4", "D4"]);
        lesson.press(60, 80);
        let new = exercise(&[&["E4"]], Reveal::OnRequest, false);
        assert!(matches!(
            lesson.replace(vec![new]),
            Some(Outcome::ExerciseCancelled { .. })
        ));
        assert_eq!(lesson.position(), Some((1, 1)));
        assert!(matches!(
            lesson.poll(false),
            Ok(Outcome::ExerciseFinished { .. })
        ));
        assert!(matches!(
            lesson.poll(false),
            Ok(Outcome::ExerciseCancelled { .. })
        ));
        assert!(matches!(lesson.poll(false), Err(None)));
    }

    #[test]
    fn cancel_ends_whole_series() {
        let mut lesson = series(&["C4", "D4"]);
        lesson.press(60, 80);
        assert!(matches!(
            lesson.cancel(),
            Some(Outcome::ExerciseCancelled { .. })
        ));
        assert!(lesson.position().is_none() && lesson.shown().is_none());
        assert!(!lesson.has_next() && lesson.next().is_none());
        assert!(lesson.cancel().is_none());
    }

    #[test]
    fn trying_changes_nothing() {
        let mut lesson = lesson(&[&["C4"], &["D4"]], Reveal::OnRequest, false);
        lesson.press(60, 80);
        lesson.press(64, 80);
        lesson.toggle_trying();
        assert!(lesson.trying() && !lesson.checking());
        for midi in [62, 65, 60] {
            lesson.press(midi, 80);
        }
        let exercise = lesson.exercise().unwrap();
        assert_eq!((exercise.current, exercise.mistakes()), (1, 1));
        assert_eq!([exercise.green().len(), exercise.red().len()], [1, 1]);
        assert_eq!(lesson.recent(10).len(), 2);
        assert!(lesson.exercise_report().unwrap().paused);
        lesson.toggle_trying();
        lesson.press(62, 80);
        assert!(matches!(lesson.feedback, Some(Feedback::Finished(_))));
        // После конца задания пробовать нечего.
        lesson.toggle_trying();
        assert!(!lesson.trying());
    }

    #[test]
    fn hint_button_counts_once_per_step() {
        let mut lesson = lesson(&[&["C4"], &["D4"]], Reveal::OnRequest, false);
        lesson.request_hint();
        lesson.request_hint();
        assert_eq!(revealed(&lesson), [60]);
        lesson.press(60, 80);
        assert!(revealed(&lesson).is_empty());
        assert_eq!(lesson.exercise_report().unwrap().hints_used, 1);
    }

    #[test]
    fn octave_matters_only_when_asked() {
        let mut strict = lesson(&[&["C4"]], Reveal::Always, false);
        strict.press(72, 80);
        assert!(matches!(strict.feedback, Some(Feedback::Wrong(_))));
        let mut free = lesson(&[&["Bb4"]], Reveal::Always, true);
        free.press(58, 80);
        let played = Note::parse("Bb3").unwrap();
        assert_eq!(free.feedback, Some(Feedback::Finished(played)));
    }

    #[test]
    fn free_play_is_reported_after_pause() {
        let mut lesson = Lesson::default();
        assert!(matches!(lesson.poll(false), Err(None)));
        lesson.press(60, 80);
        lesson.press(61, 80);
        assert!(matches!(lesson.poll(false), Err(Some(left)) if left <= PAUSE));
        let Some(past) = Instant::now().checked_sub(PAUSE) else {
            return;
        };
        lesson.history.back_mut().unwrap().at = past;
        let Ok(Outcome::Played { notes }) = lesson.poll(false) else {
            panic!()
        };
        assert_eq!(notes.len(), 2);
        assert_eq!(notes[1].note, "C#4");
        assert!(matches!(lesson.poll(true), Ok(Outcome::Silence)));
    }
}
