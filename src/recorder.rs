//! Запись: собирает звук из звукового потока в память и сохраняет его в WAV.

use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const CHANNELS: u16 = 2;
/// Запас очереди между звуковым потоком и потоком записи.
const QUEUE_SECONDS: usize = 4;
const POLL_INTERVAL: Duration = Duration::from_millis(10);
/// Сколько ждать звуковой поток после «Стоп»: он мог остановиться вместе с устройством.
const STOP_TIMEOUT: Duration = Duration::from_millis(500);

/// Готовая запись: стерео, отсчёты левого и правого каналов чередуются.
pub struct Take {
    pub sample_rate: u32,
    pub samples: Vec<i16>,
}

impl Take {
    pub fn save(&self, path: &Path) -> Result<(), hound::Error> {
        let spec = hound::WavSpec {
            channels: CHANNELS,
            sample_rate: self.sample_rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(path, spec)?;
        for &sample in &self.samples {
            writer.write_sample(sample)?;
        }
        writer.finalize()
    }
}

/// Идущая запись.
pub struct Recording {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<Take>,
}

impl Recording {
    /// Возвращает запись и очередь, в которую звуковой поток складывает отсчёты.
    /// Запись закончится, когда звуковой поток освободит свой конец очереди.
    pub fn start(sample_rate: u32) -> (Self, rtrb::Producer<f32>) {
        let capacity = sample_rate as usize * CHANNELS as usize * QUEUE_SECONDS;
        let (producer, mut consumer) = rtrb::RingBuffer::<f32>::new(capacity);
        let stop = Arc::new(AtomicBool::new(false));
        let thread = thread::spawn({
            let stop = stop.clone();
            move || {
                let mut samples = Vec::new();
                let mut deadline = None;
                loop {
                    // Признак конца читаем до выборки, чтобы не потерять последние отсчёты.
                    let finished = consumer.is_abandoned();
                    while let Ok(sample) = consumer.pop() {
                        samples.push((sample.clamp(-1., 1.) * i16::MAX as f32) as i16);
                    }
                    if stop.load(Ordering::Relaxed) && deadline.is_none() {
                        deadline = Some(Instant::now() + STOP_TIMEOUT);
                    }
                    if finished || deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                        break;
                    }
                    thread::sleep(POLL_INTERVAL);
                }
                Take {
                    sample_rate,
                    samples,
                }
            }
        });
        (Self { stop, thread }, producer)
    }

    /// Дожидается последних отсчётов. Блокирует поток, вызывать в фоне.
    pub fn finish(self) -> Take {
        self.stop.store(true, Ordering::Relaxed);
        self.thread
            .join()
            .expect("поток записи завершился аварийно")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_everything_and_saves_wav() {
        let (recording, mut producer) = Recording::start(48_000);
        for i in 0..10_000 {
            producer.push(if i % 2 == 0 { 0.5 } else { -2. }).unwrap();
        }
        drop(producer);
        let take = recording.finish();
        assert_eq!(take.samples.len(), 10_000);

        let path = std::env::temp_dir().join(format!("vk-test-{}.wav", std::process::id()));
        take.save(&path).unwrap();
        let mut reader = hound::WavReader::open(&path).unwrap();
        assert_eq!(reader.spec().channels, 2);
        assert_eq!(reader.spec().sample_rate, 48_000);
        let read: Vec<i16> = reader.samples().map(Result::unwrap).collect();
        drop(reader);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(read, take.samples);
        // Слишком громкий отсчёт ограничен, а не «перевёрнут».
        assert_eq!(read[..2], [16383, -32767]);
    }

    #[test]
    fn finishes_when_audio_thread_is_stuck() {
        let (recording, _producer) = Recording::start(48_000);
        assert!(recording.finish().samples.is_empty());
    }
}
