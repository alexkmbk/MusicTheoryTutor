//! Урок: задание, проверка нажатий и отчёт для ИИ. Не знает ни об экране, ни о звуке.

use std::{
    collections::VecDeque,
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
    cancelled: bool,
    /// С какого времени ученик просто пробует клавиши, а задание стоит.
    paused: Option<Instant>,
    /// Верно нажатые клавиши: горят до конца задания.
    green: Vec<Note>,
    /// Ошибочные клавиши: горят до следующей верной.
    red: Vec<Note>,
    /// Ученик ушёл в произвольный режим, задание больше не показываем.
    hidden: bool,
    /// ИИ уже получил итог.
    reported: bool,
}

impl Exercise {
    pub fn new(
        title: String,
        instruction: String,
        steps: Vec<Step>,
        reveal: Reveal,
        any_octave: bool,
    ) -> Self {
        assert!(steps.iter().all(|step| !step.notes.is_empty()) && !steps.is_empty());
        Self {
            title,
            instruction,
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
            cancelled: false,
            paused: None,
            green: Vec::new(),
            red: Vec::new(),
            hidden: false,
            reported: false,
        }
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

    fn report(&self, now: Instant) -> ExerciseReport {
        ExerciseReport {
            title: self.title.clone(),
            finished: self.current == self.steps.len(),
            steps_done: self.current,
            steps_total: self.steps.len(),
            waiting_for: self.steps.get(self.current).map(|step| ids(&step.notes)),
            mistakes: self.mistakes.clone(),
            hints_used: self.hints_used,
            paused: self.paused(),
            seconds: seconds(self.finished.or(self.paused).unwrap_or(now) - self.started),
        }
    }

    fn outcome(&self, now: Instant) -> Outcome {
        let exercise = self.report(now);
        if self.cancelled {
            Outcome::ExerciseCancelled { exercise }
        } else if self.active() {
            Outcome::ExerciseInProgress { exercise }
        } else {
            Outcome::ExerciseFinished { exercise }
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

#[derive(Debug, Serialize)]
pub struct ExerciseReport {
    title: String,
    finished: bool,
    steps_done: usize,
    steps_total: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    waiting_for: Option<Vec<String>>,
    mistakes: Vec<Mistake>,
    hints_used: usize,
    /// Ученик нажал «Попробовать»: играет сам, нажатия не проверяются.
    paused: bool,
    /// Без времени на пробы.
    seconds: f32,
}

#[derive(Debug, Serialize)]
pub struct PlayedReport {
    note: String,
    velocity: u8,
    seconds_ago: f32,
}

/// Чем закончилось ожидание ученика.
#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Outcome {
    ExerciseFinished {
        exercise: ExerciseReport,
    },
    /// Ученик нажал «Отменить задание».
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
    pub exercise: Option<Exercise>,
    pub feedback: Option<Feedback>,
    history: VecDeque<Played>,
    /// Сколько последних нот ИИ ещё не видел.
    unread: usize,
}

impl Lesson {
    pub fn start(&mut self, exercise: Exercise) {
        self.exercise = Some(exercise);
        self.feedback = None;
        self.unread = 0;
    }

    /// Снимает задание и возвращает, что ученик успел.
    pub fn stop(&mut self) -> Option<ExerciseReport> {
        self.feedback = None;
        self.unread = 0;
        let exercise = self.exercise.take()?;
        Some(exercise.report(Instant::now()))
    }

    pub fn exercise_active(&self) -> bool {
        self.exercise.as_ref().is_some_and(Exercise::active)
    }

    pub fn press(&mut self, midi: u8, velocity: u8) {
        // Пробы остаются между учеником и пианино.
        if self.trying() {
            return;
        }
        let at = Instant::now();
        if self.history.len() == HISTORY {
            self.history.pop_front();
        }
        self.history.push_back(Played { midi, velocity, at });
        self.feedback = None;
        match &mut self.exercise {
            // Ноты задания попадают в отчёт о нём, а не в свободную игру.
            Some(exercise) if exercise.active() => {
                self.feedback = Some(exercise.press(midi, at));
            }
            finished => {
                if let Some(exercise) = finished {
                    exercise.hidden = true;
                }
                self.unread = (self.unread + 1).min(self.history.len());
            }
        }
    }

    /// Задание, которое видит ученик.
    pub fn shown(&self) -> Option<&Exercise> {
        self.exercise.as_ref().filter(|exercise| !exercise.hidden)
    }

    /// Идёт задание, и нажатия проверяются.
    pub fn checking(&self) -> bool {
        self.exercise_active() && !self.trying()
    }

    /// Ученик пробует клавиши, не выполняя задание.
    pub fn trying(&self) -> bool {
        self.exercise
            .as_ref()
            .is_some_and(|exercise| exercise.active() && exercise.paused())
    }

    /// «Попробовать» и «Продолжить». Прогресс и подсветка не меняются.
    pub fn toggle_trying(&mut self) {
        if let Some(exercise) = self.exercise.as_mut().filter(|e| e.active()) {
            match exercise.paused.take() {
                Some(since) => exercise.started += since.elapsed(),
                None => exercise.paused = Some(Instant::now()),
            }
        }
    }

    /// Ученик отказался от задания.
    pub fn cancel(&mut self) {
        if let Some(exercise) = self.exercise.as_mut().filter(|e| e.active()) {
            exercise.finished = Some(exercise.paused.take().unwrap_or_else(Instant::now));
            exercise.cancelled = true;
            exercise.hidden = true;
            self.feedback = None;
        }
    }

    /// Чем закончилось задание. `None`, пока оно идёт.
    pub fn ended(&self) -> Option<Outcome> {
        let exercise = self.exercise.as_ref().filter(|e| !e.active())?;
        Some(exercise.outcome(Instant::now()))
    }

    pub fn request_hint(&mut self) {
        if let Some(exercise) = &mut self.exercise
            && exercise.active()
            && !exercise.hint_requested
        {
            exercise.hint_requested = true;
            exercise.hints_used += 1;
        }
    }

    pub fn exercise_report(&self) -> Option<ExerciseReport> {
        Some(self.exercise.as_ref()?.report(Instant::now()))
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
        let now = Instant::now();
        if let Some(exercise) = self.exercise.as_mut().filter(|e| !e.reported) {
            exercise.reported = !exercise.active();
            return if exercise.reported || last {
                Ok(exercise.outcome(now))
            } else {
                Err(None)
            };
        }
        let Some(played) = self.history.back().filter(|_| self.unread > 0) else {
            return if last {
                Ok(Outcome::Silence)
            } else {
                Err(None)
            };
        };
        let left = PAUSE.saturating_sub(now - played.at);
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
        let steps = steps
            .iter()
            .map(|notes| Step {
                notes: notes.iter().map(|n| Note::parse(n).unwrap()).collect(),
                hint: Some("подсказка".into()),
            })
            .collect();
        let mut lesson = Lesson::default();
        lesson.start(Exercise::new(
            "т".into(),
            "и".into(),
            steps,
            reveal,
            any_octave,
        ));
        lesson
    }

    fn revealed(lesson: &Lesson) -> Vec<u8> {
        let exercise = lesson.exercise.as_ref().unwrap();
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
        assert_eq!(lesson.exercise.as_ref().unwrap().hint(), None);
        for count in 1..=3 {
            assert!(revealed(&lesson).is_empty());
            lesson.press(64, 80);
            assert_eq!(lesson.exercise.as_ref().unwrap().mistakes(), count);
            assert!(lesson.exercise.as_ref().unwrap().hint().is_some());
        }
        assert_eq!(revealed(&lesson), [63]);
        lesson.press(63, 80);
        assert!(revealed(&lesson).is_empty());
        let report = lesson.stop().unwrap();
        assert_eq!(report.mistakes[0].expected, ["Eb4"]);
        assert_eq!(report.mistakes[0].played, "E4");
        assert!(lesson.exercise.is_none());
    }

    #[test]
    fn green_stays_and_red_lasts_until_next_correct() {
        let mut lesson = lesson(&[&["C4"], &["Eb4"], &["G4"]], Reveal::OnRequest, false);
        let lit = |lesson: &Lesson| {
            let exercise = lesson.exercise.as_ref().unwrap();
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
        assert!(lesson.ended().is_none());
        lesson.cancel();
        assert!(lesson.shown().is_none() && !lesson.exercise_active());
        let Ok(Outcome::ExerciseCancelled { exercise }) = lesson.poll(false) else {
            panic!()
        };
        assert_eq!((exercise.finished, exercise.steps_done), (false, 1));
        assert!(matches!(lesson.poll(true), Ok(Outcome::Silence)));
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
        let exercise = lesson.exercise.as_ref().unwrap();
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
