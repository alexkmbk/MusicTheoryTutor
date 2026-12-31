//! Звук: синтезатор работает в потоке звукового устройства, интерфейс шлёт ему команды.

use std::{
    fs::File,
    io::BufReader,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use anyhow::{Context as _, Result, bail};
use cpal::{
    ErrorKind, FromSample, SampleFormat, SizedSample, Stream, StreamConfig,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use rustysynth::{SoundFont, Synthesizer, SynthesizerSettings};

use crate::recorder::Recording;

const SOUND_FONT: &str = "assets/YDP-GrandPiano.sf2";
const BLOCK_FRAMES: usize = 256;
const COMMAND_QUEUE: usize = 1024;
/// Стереонота занимает два голоса, с педалью их накапливается много.
const POLYPHONY: usize = 128;
const VOLUME: f32 = 1.;

enum Command {
    NoteOn { note: u8, velocity: u8 },
    NoteOff { note: u8 },
    Pedal(bool),
    StartRecording(rtrb::Producer<f32>),
    StopRecording,
}

/// Ищет файл рояля рядом с программой, затем в папках выше: при разработке
/// программа лежит в `target/debug` или `target/release` внутри проекта.
fn sound_font_path() -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    find_upwards(&exe, SOUND_FONT)
        .with_context(|| format!("рядом с программой нет файла {SOUND_FONT}"))
}

/// Ищет файл или папку рядом с программой, затем в папках выше.
pub fn find_upwards(exe: &Path, file: &str) -> Option<PathBuf> {
    exe.ancestors()
        .skip(1)
        .map(|dir| dir.join(file))
        .find(|path| path.exists())
}

/// Читает больше 100 МБ с диска, вызывать в фоне.
pub fn load_sound_font() -> Result<Arc<SoundFont>> {
    let file = File::open(sound_font_path()?)?;
    let font = SoundFont::new(&mut BufReader::new(file)).context("файл рояля повреждён")?;
    Ok(Arc::new(font))
}

/// Часть, живущая в звуковом потоке. Здесь нельзя выделять память и ждать блокировок.
struct Renderer {
    synth: Synthesizer,
    commands: rtrb::Consumer<Command>,
    recording: Option<rtrb::Producer<f32>>,
    left: [f32; BLOCK_FRAMES],
    right: [f32; BLOCK_FRAMES],
}

impl Renderer {
    fn new(
        font: &Arc<SoundFont>,
        sample_rate: u32,
        commands: rtrb::Consumer<Command>,
    ) -> Result<Self> {
        let mut settings = SynthesizerSettings::new(sample_rate as i32);
        settings.maximum_polyphony = POLYPHONY;
        let mut synth = Synthesizer::new(font, &settings)?;
        synth.set_master_volume(VOLUME);
        Ok(Self {
            synth,
            commands,
            recording: None,
            left: [0.; BLOCK_FRAMES],
            right: [0.; BLOCK_FRAMES],
        })
    }

    fn run_commands(&mut self) {
        while let Ok(command) = self.commands.pop() {
            match command {
                Command::NoteOn { note, velocity } => {
                    self.synth.note_on(0, note.into(), velocity.into())
                }
                Command::NoteOff { note } => self.synth.note_off(0, note.into()),
                Command::Pedal(down) => {
                    let value = if down { 127 } else { 0 };
                    self.synth.process_midi_message(0, 0xB0, 64, value);
                }
                Command::StartRecording(producer) => self.recording = Some(producer),
                Command::StopRecording => self.recording = None,
            }
        }
    }

    fn fill<T: SizedSample + FromSample<f32>>(&mut self, output: &mut [T], channels: usize) {
        self.run_commands();
        for block in output.chunks_mut(BLOCK_FRAMES * channels) {
            let frames = block.len() / channels;
            let (left, right) = (&mut self.left[..frames], &mut self.right[..frames]);
            self.synth.render(left, right);
            for ((frame, &mut l), &mut r) in block.chunks_mut(channels).zip(left).zip(right) {
                // Без ограничения громкие аккорды выходят за допустимый диапазон.
                let (l, r) = (l.clamp(-1., 1.), r.clamp(-1., 1.));
                match frame {
                    [mono] => *mono = T::from_sample((l + r) / 2.),
                    [out_l, out_r, rest @ ..] => {
                        *out_l = T::from_sample(l);
                        *out_r = T::from_sample(r);
                        rest.fill(T::EQUILIBRIUM);
                    }
                    [] => {}
                }
                if let Some(recording) = &mut self.recording
                    && recording.slots() >= 2
                {
                    _ = recording.push(l);
                    _ = recording.push(r);
                }
            }
        }
    }
}

/// Открытое звуковое устройство. Звук прекращается, когда значение уничтожено.
pub struct AudioEngine {
    _stream: Stream,
    commands: rtrb::Producer<Command>,
    sample_rate: u32,
    failed: Arc<AtomicBool>,
}

impl AudioEngine {
    pub fn new(font: &Arc<SoundFont>) -> Result<Self> {
        let device = cpal::default_host()
            .default_output_device()
            .context("не найдено устройство вывода звука")?;
        let config = device.default_output_config()?;
        let format = config.sample_format();
        let config: StreamConfig = config.into();
        let (commands, consumer) = rtrb::RingBuffer::new(COMMAND_QUEUE);
        let renderer = Renderer::new(font, config.sample_rate, consumer)?;
        let failed = Arc::new(AtomicBool::new(false));

        let build = match format {
            SampleFormat::F32 => build_stream::<f32>,
            SampleFormat::I16 => build_stream::<i16>,
            SampleFormat::I24 => build_stream::<cpal::I24>,
            SampleFormat::I32 => build_stream::<i32>,
            format => bail!("формат звука {format} не поддерживается"),
        };
        let stream = build(&device, config, renderer, failed.clone())?;
        stream.play()?;
        Ok(Self {
            _stream: stream,
            commands,
            sample_rate: config.sample_rate,
            failed,
        })
    }

    /// Устройство отключили или перенастроили, нужно создать новый `AudioEngine`.
    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }

    pub fn note_on(&mut self, note: u8, velocity: u8) {
        self.send(Command::NoteOn { note, velocity });
    }

    pub fn note_off(&mut self, note: u8) {
        self.send(Command::NoteOff { note });
    }

    pub fn set_pedal(&mut self, down: bool) {
        self.send(Command::Pedal(down));
    }

    pub fn start_recording(&mut self) -> Recording {
        let (recording, producer) = Recording::start(self.sample_rate);
        self.send(Command::StartRecording(producer));
        recording
    }

    pub fn stop_recording(&mut self) {
        self.send(Command::StopRecording);
    }

    fn send(&mut self, command: Command) {
        // Очередь переполняется, только если звуковой поток остановился.
        if self.commands.push(command).is_err() {
            self.failed.store(true, Ordering::Relaxed);
        }
    }
}

fn build_stream<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: StreamConfig,
    mut renderer: Renderer,
    failed: Arc<AtomicBool>,
) -> Result<Stream, cpal::Error> {
    let channels = config.channels as usize;
    device.build_output_stream(
        config,
        move |output: &mut [T], _: &cpal::OutputCallbackInfo| renderer.fill(output, channels),
        move |error: cpal::Error| {
            let harmless = matches!(
                error.kind(),
                ErrorKind::DeviceChanged | ErrorKind::Xrun | ErrorKind::RealtimeDenied
            );
            if !harmless {
                failed.store(true, Ordering::Relaxed);
            }
        },
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keyboard::{FIRST_KEY, LAST_KEY};

    fn peak(samples: &[f32]) -> f32 {
        samples.iter().fold(0., |max, s| max.max(s.abs()))
    }

    #[test]
    fn finds_file_beside_exe_first_then_above() {
        let root = std::env::temp_dir().join(format!("vk-find-{}", std::process::id()));
        let exe = root.join("target/release/app.exe");
        let (above, beside) = (root.join("a/f"), root.join("target/release/a/f"));
        std::fs::create_dir_all(above.parent().unwrap()).unwrap();
        std::fs::create_dir_all(beside.parent().unwrap()).unwrap();

        assert_eq!(find_upwards(&exe, "a/f"), None);
        std::fs::write(&above, "").unwrap();
        assert_eq!(find_upwards(&exe, "a/f"), Some(above));
        std::fs::write(&beside, "").unwrap();
        assert_eq!(find_upwards(&exe, "a/f"), Some(beside));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn plays_records_and_obeys_pedal() {
        const RATE: usize = 48_000;
        let font = load_sound_font().unwrap();
        let (mut commands, consumer) = rtrb::RingBuffer::new(COMMAND_QUEUE);
        let mut renderer = Renderer::new(&font, RATE as u32, consumer).unwrap();
        let mut out = vec![0f32; RATE]; // полсекунды стерео

        for note in FIRST_KEY..=LAST_KEY {
            commands.push(Command::NoteOn { note, velocity: 90 }).ok();
            renderer.fill(&mut out, 2);
            assert!(peak(&out) > 0.01, "клавиша {note} молчит");
            renderer.synth.note_off_all(true);
        }

        // Запись содержит ровно то, что ушло на устройство.
        let (recording, producer) = Recording::start(RATE as u32);
        commands.push(Command::StartRecording(producer)).ok();
        let on = Command::NoteOn {
            note: 60,
            velocity: 120,
        };
        commands.push(on).ok();
        renderer.fill(&mut out, 2);
        commands.push(Command::StopRecording).ok();
        renderer.fill(&mut [0f32; 2], 2);
        let expected: Vec<i16> = out.iter().map(|s| (s * i16::MAX as f32) as i16).collect();
        assert_eq!(recording.finish().samples, expected);

        // С педалью нота звучит после отпускания, без педали затихает.
        let mut tail = |pedal: bool| {
            renderer.synth.reset();
            commands.push(Command::Pedal(pedal)).ok();
            let on = Command::NoteOn {
                note: 60,
                velocity: 90,
            };
            commands.push(on).ok();
            renderer.fill(&mut out, 2);
            commands.push(Command::NoteOff { note: 60 }).ok();
            for _ in 0..3 {
                renderer.fill(&mut out, 2);
            }
            peak(&out)
        };
        let (with_pedal, without_pedal) = (tail(true), tail(false));
        assert!(
            with_pedal > without_pedal * 5.,
            "{with_pedal} {without_pedal}"
        );
    }
}
