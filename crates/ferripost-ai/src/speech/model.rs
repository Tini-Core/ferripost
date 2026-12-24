//! Runs the speech model on a thread of its own.

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use ferripost_core::AppError;
use ort::inputs;
use ort::session::Session;
use ort::value::Tensor;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use super::decode::{Guess, Heard, Predictor, gaps, text, tokens, vocabulary};
use super::features::{Features, HOP, PITCHES};
use super::{SpeechFiles, pauses};

/// The model takes about 700 MB. After this pause it makes room.
const UNLOAD_AFTER: Duration = Duration::from_secs(300);
/// Samples in one moment of the recording as the encoder describes it.
const MOMENT: usize = 8 * HOP;
/// Two seconds without a word.
const GAP: usize = 2 * super::SAMPLE_RATE / MOMENT;
/// The size of one moment of the recording as the encoder describes it.
const HEARD: usize = 1024;
/// The size of the memory of the words so far, in two layers.
const MEMORY: usize = 640;
const LAYERS: usize = 2;

struct Job {
    samples: Vec<f32>,
    cancel: CancellationToken,
    answer: oneshot::Sender<Result<String, AppError>>,
}

/// The speech model. It loads with the first recording and only from disk.
pub struct SpeechModel {
    files: SpeechFiles,
    worker: Mutex<Option<Sender<Job>>>,
}

impl SpeechModel {
    pub fn new(files: SpeechFiles) -> Self {
        Self {
            files,
            worker: Mutex::new(None),
        }
    }

    pub fn files(&self) -> &SpeechFiles {
        &self.files
    }

    /// Loads the model while the user still speaks.
    pub fn warm_up(&self) {
        let _ = self.submit(Vec::new(), CancellationToken::new());
    }

    /// The words of a recording: mono, [`super::SAMPLE_RATE`], from -1 to 1.
    /// Empty when nobody spoke.
    pub async fn write_down(
        &self,
        samples: Vec<f32>,
        cancel: &CancellationToken,
    ) -> Result<String, AppError> {
        let answer = self.submit(samples, cancel.clone())?;
        answer.await.map_err(|_| AppError::Unavailable)?
    }

    fn submit(
        &self,
        samples: Vec<f32>,
        cancel: CancellationToken,
    ) -> Result<oneshot::Receiver<Result<String, AppError>>, AppError> {
        if !self.files.is_cached() {
            return Err(AppError::Unavailable);
        }
        let (answer, result) = oneshot::channel();
        let mut job = Job {
            samples,
            cancel,
            answer,
        };
        let mut worker = self.worker.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(sender) = worker.as_ref() {
            match sender.send(job) {
                Ok(()) => return Ok(result),
                // The thread is gone; a new one takes over.
                Err(returned) => job = returned.0,
            }
        }
        let (sender, jobs) = channel();
        let files = self.files.clone();
        std::thread::Builder::new()
            .name("ferripost-speech-model".to_owned())
            .spawn(move || work(&files, &jobs))
            .map_err(|_| AppError::Unavailable)?;
        sender.send(job).map_err(|_| AppError::Unavailable)?;
        *worker = Some(sender);
        Ok(result)
    }
}

/// Works on what is asked until the model is dropped.
fn work(files: &SpeechFiles, jobs: &Receiver<Job>) {
    let mut loaded = None;
    loop {
        let job = if loaded.is_some() {
            jobs.recv_timeout(UNLOAD_AFTER)
        } else {
            jobs.recv().map_err(RecvTimeoutError::from)
        };
        match job {
            Ok(job) => {
                let words = run(files, &mut loaded, &job).map_err(|error| {
                    eprintln!("ferripost: the speech model failed: {}", error.0);
                    AppError::Unavailable
                });
                let _ = job.answer.send(words);
            }
            Err(RecvTimeoutError::Timeout) => loaded = None,
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// Errors of the runtime as text for the log.
#[derive(Debug)]
struct ModelError(String);

impl<E: std::fmt::Display> From<E> for ModelError {
    fn from(error: E) -> Self {
        Self(error.to_string())
    }
}

fn run(files: &SpeechFiles, loaded: &mut Option<Loaded>, job: &Job) -> Result<String, ModelError> {
    let model = match loaded {
        Some(model) => model,
        None => {
            let _span = ferripost_core::span("dictation.load");
            loaded.insert(Loaded::open(files)?)
        }
    };
    let mut words = Vec::new();
    for piece in pauses::split(&job.samples) {
        if job.cancel.is_cancelled() {
            return Err("the dictation was cancelled".into());
        }
        let heard = model.listen_twice(piece)?;
        words.push(text(&model.vocabulary, &heard));
    }
    words.retain(|words| !words.is_empty());
    Ok(words.join(" "))
}

struct Loaded {
    features: Features,
    vocabulary: Vec<String>,
    encoder: Session,
    decoder: Session,
    joiner: Session,
}

impl Loaded {
    fn open(files: &SpeechFiles) -> Result<Self, ModelError> {
        Ok(Self {
            features: Features::new(),
            vocabulary: vocabulary(&std::fs::read_to_string(files.tokens())?),
            encoder: crate::onnx::open(&files.encoder())?,
            decoder: crate::onnx::open(&files.decoder())?,
            joiner: crate::onnx::open(&files.joiner())?,
        })
    }

    /// Now and then the model leaves out a whole sentence, mostly where the
    /// language changes. So it hears stretches again that are as loud as the
    /// rest but have no words.
    fn listen_twice(&mut self, samples: &[f32]) -> Result<Vec<Heard>, ModelError> {
        let mut heard = self.listen(samples)?;
        let loud = pauses::loudness(samples) / 4.0;
        // From the end, so that the earlier places stay right.
        for gap in gaps(&heard, samples.len() / MOMENT, GAP).into_iter().rev() {
            let stretch = &samples[gap.start * MOMENT..gap.end * MOMENT];
            if pauses::loudness(stretch) < loud {
                continue;
            }
            let missed = self.listen(stretch)?.into_iter().map(|heard| Heard {
                moment: heard.moment + gap.start,
                ..heard
            });
            let place = heard.partition_point(|heard| heard.moment < gap.start);
            heard.splice(place..place, missed);
        }
        Ok(heard)
    }

    fn listen(&mut self, samples: &[f32]) -> Result<Vec<Heard>, ModelError> {
        // Too short for a single sound.
        if samples.len() < 10 * HOP {
            return Ok(Vec::new());
        }
        let sound = self.features.of(samples);
        let length = i64::try_from(sound.frames)?;
        let heard = self.encoder.run(inputs![
            "audio_signal" => Tensor::from_array(([1, PITCHES, sound.frames], sound.values))?,
            "length" => Tensor::from_array(([1], vec![length]))?,
        ])?;
        let (shape, heard) = heard["outputs"].try_extract_tensor::<f32>()?;
        let moments = heard.len() / HEARD;
        if shape.get(1) != Some(&i64::try_from(HEARD)?) || heard.len() != moments * HEARD {
            return Err("the model has an unexpected shape".into());
        }
        // The last token of the vocabulary stands for "nothing new".
        let blank = self.vocabulary.len().checked_sub(1);
        let mut network = Network {
            blank: blank.ok_or("the vocabulary is empty")?,
            heard,
            moments,
            decoder: &mut self.decoder,
            joiner: &mut self.joiner,
            memory: [(); 2].map(|()| vec![0.0; LAYERS * MEMORY]),
            expectation: None,
        };
        tokens(&mut network, moments)
    }
}

struct Network<'a> {
    blank: usize,
    /// One row of moments for each of the [`HEARD`] numbers.
    heard: &'a [f32],
    moments: usize,
    decoder: &'a mut Session,
    joiner: &'a mut Session,
    memory: [Vec<f32>; 2],
    /// What the words so far mean for the next one, until one is written.
    expectation: Option<Vec<f32>>,
}

impl Network<'_> {
    /// Reads a token that was written, or the start of the text.
    fn read(&mut self, written: Option<usize>) -> Result<Vec<f32>, ModelError> {
        let token = i32::try_from(written.unwrap_or(self.blank))?;
        let [first, second] = std::mem::take(&mut self.memory);
        let shape = [LAYERS, 1, MEMORY];
        let output = self.decoder.run(inputs![
            "targets" => Tensor::from_array(([1, 1], vec![token]))?,
            "target_length" => Tensor::from_array(([1], vec![1_i32]))?,
            "states.1" => Tensor::from_array((shape, first))?,
            "onnx::Slice_3" => Tensor::from_array((shape, second))?,
        ])?;
        let numbers = |name: &str| -> Result<Vec<f32>, ModelError> {
            Ok(output[name].try_extract_tensor::<f32>()?.1.to_vec())
        };
        self.memory = [numbers("states")?, numbers("162")?];
        numbers("outputs")
    }
}

impl Predictor for Network<'_> {
    type Error = ModelError;

    fn next(&mut self, moment: usize, written: Option<usize>) -> Result<Guess, ModelError> {
        let expectation = match self.expectation.take() {
            Some(expectation) => expectation,
            None => self.read(written)?,
        };
        let heard = self.heard.iter().skip(moment).step_by(self.moments);
        let output = self.joiner.run(inputs![
            "encoder_outputs" => Tensor::from_array(([1, HEARD, 1], heard.copied().collect::<Vec<_>>()))?,
            "decoder_outputs" => Tensor::from_array(([1, MEMORY, 1], expectation.clone()))?,
        ])?;
        let (_, scores) = output["outputs"].try_extract_tensor::<f32>()?;
        let (tokens, skips) = scores
            .split_at_checked(self.blank + 1)
            .ok_or("the model does not fit its vocabulary")?;
        let token = likeliest(tokens);
        let guess = Guess {
            token: (token != self.blank).then_some(token),
            skip: likeliest(skips),
        };
        if guess.token.is_none() {
            self.expectation = Some(expectation);
        }
        Ok(guess)
    }
}

fn likeliest(scores: &[f32]) -> usize {
    let best = scores.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1));
    best.map_or(0, |(place, _)| place)
}
