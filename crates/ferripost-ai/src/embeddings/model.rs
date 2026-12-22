//! Runs the search model on a thread of its own.

use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use ferripost_core::{AppError, ServiceFuture};
use ort::environment::Environment;
use ort::inputs;
use ort::session::Session;
use ort::value::Tensor;
use tokenizers::{PaddingParams, PaddingStrategy, Tokenizer, TruncationParams};
use tokio::sync::oneshot;

use super::{EMBEDDING_DIMENSIONS, Embedder, ModelFiles, TextKind, Vector};

/// Longest input of the model.
const MAX_TOKENS: usize = 512;
const MAX_QUERY_CHARS: usize = 1500;
/// The model takes about 300 MB. After this pause it makes room.
const UNLOAD_AFTER: Duration = Duration::from_secs(300);

struct Job {
    texts: Vec<String>,
    /// A search waits for it.
    urgent: bool,
    /// The vectors of the first texts.
    done: Vec<Vector>,
    answer: oneshot::Sender<Result<Vec<Vector>, AppError>>,
}

/// The jobs in the order they are worked on.
#[derive(Default)]
struct Waiting(VecDeque<Job>);

impl Waiting {
    /// Works on the most urgent job: all of a question, one text of the index.
    /// So a search waits for one text at most, however long the queue is.
    fn work(&mut self, mut embed: impl FnMut(&[String]) -> Result<Vec<Vector>, AppError>) {
        let urgent = self.0.iter().position(|job| job.urgent);
        let Some(mut job) = self.0.remove(urgent.unwrap_or(0)) else {
            return;
        };
        let rest = job.texts.get(job.done.len()..).unwrap_or_default();
        let piece = if job.urgent {
            rest.len()
        } else {
            rest.len().min(1)
        };
        match embed(&rest[..piece]) {
            Ok(vectors) if piece > 0 && vectors.is_empty() => {
                let _ = job.answer.send(Err(AppError::Unavailable));
            }
            Ok(vectors) => {
                job.done.extend(vectors);
                if job.done.len() < job.texts.len() {
                    self.0.push_front(job);
                } else {
                    let _ = job.answer.send(Ok(job.done));
                }
            }
            Err(error) => {
                let _ = job.answer.send(Err(error));
            }
        }
    }
}

/// The search model. It loads with the first text and only from disk.
pub struct SearchModel {
    files: ModelFiles,
    worker: Mutex<Option<Sender<Job>>>,
}

impl SearchModel {
    pub fn new(files: ModelFiles) -> Self {
        Self {
            files,
            worker: Mutex::new(None),
        }
    }

    pub fn files(&self) -> &ModelFiles {
        &self.files
    }

    /// Loads the model ahead of a search, so that the first one is quick.
    pub fn warm_up(&self) {
        if self.files.is_cached() {
            let _ = self.submit(Vec::new(), true);
        }
    }

    fn submit(
        &self,
        texts: Vec<String>,
        urgent: bool,
    ) -> Result<oneshot::Receiver<Result<Vec<Vector>, AppError>>, AppError> {
        if !self.files.is_cached() {
            return Err(AppError::Unavailable);
        }
        let (answer, result) = oneshot::channel();
        let mut job = Job {
            texts,
            urgent,
            done: Vec::new(),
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
            .name("ferripost-search-model".to_owned())
            .spawn(move || work(&files, &jobs))
            .map_err(|_| AppError::Unavailable)?;
        sender.send(job).map_err(|_| AppError::Unavailable)?;
        *worker = Some(sender);
        Ok(result)
    }
}

impl Embedder for SearchModel {
    fn embed(&self, kind: TextKind, texts: Vec<String>) -> ServiceFuture<'_, Vec<Vector>> {
        let texts = texts
            .into_iter()
            .map(|text| format!("{}{text}", kind.prefix()))
            .collect();
        let result = self.submit(texts, matches!(kind, TextKind::Query));
        Box::pin(async move { result?.await.map_err(|_| AppError::Unavailable)? })
    }
}

impl ferripost_search::QueryEmbedder for SearchModel {
    /// Empty while there is no model: the other ways to search still answer.
    fn embed_query(&self, query: &str) -> ServiceFuture<'_, Vec<f32>> {
        if !self.files.is_cached() {
            return Box::pin(async { Ok(Vec::new()) });
        }
        let query = query.chars().take(MAX_QUERY_CHARS).collect();
        let vectors = self.embed(TextKind::Query, vec![query]);
        Box::pin(async move {
            let vectors = vectors.await?;
            Ok(vectors.first().map(|v| v.to_vec()).unwrap_or_default())
        })
    }
}

/// Works on what is asked until the model is dropped.
fn work(files: &ModelFiles, jobs: &Receiver<Job>) {
    let mut loaded = None;
    let mut waiting = Waiting::default();
    loop {
        if waiting.0.is_empty() {
            let job = if loaded.is_some() {
                jobs.recv_timeout(UNLOAD_AFTER)
            } else {
                jobs.recv().map_err(RecvTimeoutError::from)
            };
            match job {
                Ok(job) => waiting.0.push_back(job),
                Err(RecvTimeoutError::Timeout) => {
                    loaded = None;
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        waiting.0.extend(jobs.try_iter());
        waiting.work(|texts| {
            run(files, &mut loaded, texts).map_err(|error| {
                eprintln!("ferripost: the search model failed: {}", error.0);
                AppError::Unavailable
            })
        });
    }
}

/// Errors of the runtime and the tokenizer as text for the log.
#[derive(Debug)]
struct ModelError(String);

impl<E: std::fmt::Display> From<E> for ModelError {
    fn from(error: E) -> Self {
        Self(error.to_string())
    }
}

fn run(
    files: &ModelFiles,
    loaded: &mut Option<Loaded>,
    texts: &[String],
) -> Result<Vec<Vector>, ModelError> {
    let model = match loaded {
        Some(model) => model,
        None => loaded.insert(Loaded::open(files)?),
    };
    if texts.is_empty() {
        return Ok(Vec::new());
    }
    model.embed(texts)
}

struct Loaded {
    tokenizer: Tokenizer,
    session: Session,
    _environment: Environment,
}

impl Loaded {
    fn open(files: &ModelFiles) -> Result<Self, ModelError> {
        let mut tokenizer = Tokenizer::from_file(files.tokenizer())?;
        tokenizer.with_truncation(Some(TruncationParams {
            max_length: MAX_TOKENS,
            ..TruncationParams::default()
        }))?;
        let pad_token = "<pad>";
        let pad_id = tokenizer
            .token_to_id(pad_token)
            .ok_or("the vocabulary has no padding")?;
        tokenizer.with_padding(Some(PaddingParams {
            strategy: PaddingStrategy::BatchLongest,
            pad_id,
            pad_token: pad_token.to_owned(),
            ..PaddingParams::default()
        }));
        // More threads than this take cores away without being faster.
        let cores = std::thread::available_parallelism().map_or(2, usize::from);
        let environment = ort::init().with_telemetry(false).build()?;
        let session = Session::builder(&environment)?
            .with_intra_threads((cores / 2).clamp(1, 4))?
            .with_inter_threads(1)?
            // Waiting threads sleep instead of spinning.
            .with_intra_op_spinning(false)?
            .commit_from_file(files.network())?;
        Ok(Self {
            tokenizer,
            session,
            _environment: environment,
        })
    }

    fn embed(&mut self, texts: &[String]) -> Result<Vec<Vector>, ModelError> {
        let encoded = self.tokenizer.encode_batch(texts.to_vec(), true)?;
        let tokens = encoded.first().map_or(0, tokenizers::Encoding::len);
        let shape = [texts.len(), tokens];
        let mut ids = Vec::with_capacity(texts.len() * tokens);
        let mut mask = Vec::with_capacity(texts.len() * tokens);
        for text in &encoded {
            ids.extend(text.get_ids().iter().map(|id| i64::from(*id)));
            mask.extend(text.get_attention_mask().iter().map(|on| i64::from(*on)));
        }
        let output = self.session.run(inputs![
            "input_ids" => Tensor::from_array((shape, ids))?,
            "attention_mask" => Tensor::from_array((shape, mask.clone()))?,
        ])?;
        let (_, states) = output["last_hidden_state"].try_extract_tensor::<f32>()?;
        if states.len() != texts.len() * tokens * EMBEDDING_DIMENSIONS {
            return Err(ModelError::from("the model has an unexpected shape"));
        }
        let per_text = states.chunks_exact(tokens * EMBEDDING_DIMENSIONS);
        Ok(per_text
            .zip(mask.chunks_exact(tokens))
            .map(|(states, mask)| mean(states, mask))
            .collect())
    }
}

/// The average over the real tokens, scaled to length 1.
pub(super) fn mean(states: &[f32], mask: &[i64]) -> Vector {
    let mut sum = Box::new([0.0_f32; EMBEDDING_DIMENSIONS]);
    for (state, _) in states
        .chunks_exact(EMBEDDING_DIMENSIONS)
        .zip(mask)
        .filter(|(_, on)| **on != 0)
    {
        for (total, value) in sum.iter_mut().zip(state) {
            *total += value;
        }
    }
    let length = sum.iter().map(|value| value * value).sum::<f32>().sqrt();
    if length > 0.0 {
        sum.iter_mut().for_each(|value| *value /= length);
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(
        texts: &[&str],
        urgent: bool,
    ) -> (Job, oneshot::Receiver<Result<Vec<Vector>, AppError>>) {
        let (answer, result) = oneshot::channel();
        let job = Job {
            texts: texts.iter().map(|text| (*text).to_owned()).collect(),
            urgent,
            done: Vec::new(),
            answer,
        };
        (job, result)
    }

    #[test]
    fn a_search_waits_for_one_text_of_the_index_at_most() {
        let mut waiting = Waiting::default();
        let mut order = Vec::new();
        let mut step = |waiting: &mut Waiting| {
            waiting.work(|texts| {
                order.push(texts.join("+"));
                Ok(texts
                    .iter()
                    .map(|_| Box::new([0.0; EMBEDDING_DIMENSIONS]))
                    .collect())
            });
        };
        let (index, mut indexed) = job(&["a", "b", "c"], false);
        waiting.0.push_back(index);
        step(&mut waiting);
        let (question, mut answered) = job(&["question"], true);
        waiting.0.push_back(question);
        step(&mut waiting);
        assert!(answered.try_recv().is_ok_and(|answer| answer.is_ok()));
        assert!(indexed.try_recv().is_err(), "the index goes on after it");
        step(&mut waiting);
        step(&mut waiting);
        let vectors = indexed.try_recv().expect("answer").expect("vectors");
        assert_eq!(vectors.len(), 3);
        assert_eq!(order, ["a", "question", "b", "c"]);
    }

    #[test]
    fn a_failure_ends_only_its_own_job() {
        let mut waiting = Waiting::default();
        let (first, mut failed) = job(&["a", "b"], false);
        let (second, _result) = job(&["c"], false);
        waiting.0.extend([first, second]);
        waiting.work(|_| Err(AppError::Unavailable));
        assert!(failed.try_recv().is_ok_and(|answer| answer.is_err()));
        assert_eq!(waiting.0.len(), 1);
    }
}
