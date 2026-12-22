//! How fast the AI on this computer is, and how much a search notices of it.
//!
//! Everything is made up: no real mail and no setting of the app is read. The
//! search model is downloaded once (about 300 MB); the language model comes
//! from the local server that runs, for example Ollama.

use std::error::Error;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use ferripost_ai::embeddings::{Embedder, ModelFiles, SearchModel, TextKind};
use ferripost_ai::providers::local_detect::detect_local_servers;
use ferripost_ai::providers::registry::ProfileRegistry;
use ferripost_ai::providers::{DispatchContext, LlmRequest, TargetLocality};
use ferripost_ai::tasks::choose_missing_local_models;
use ferripost_ai::triage::{TriageEngine, TriageOutcome, run_triage};
use ferripost_core::{AppError, HybridSearchQuery, Lane, MemoryVault};
use ferripost_db::repos::{get_setting, set_setting};
use ferripost_db::{DbError, DbHandle};
use ferripost_search::{HybridSearchEngine, encode_vector, outline_place};
use tokio_util::sync::CancellationToken;

use crate::mailbox;

const ROUNDS: usize = 15;
const SORTED: i64 = 5;

const TOPICS: &[&str] = &[
    "die Rechnung vom Januar",
    "den Urlaub in Italien",
    "das neue Büro",
    "the quarterly report",
    "den Arzttermin",
    "die Kündigung der Versicherung",
    "the broken heating",
    "das Sommerfest",
    "die Steuererklärung",
    "the flight to Lisbon",
    "den Kaufvertrag",
    "die Lieferung der Küche",
    "the job interview",
    "das Konzert am Freitag",
    "die Nebenkosten",
    "the server outage",
    "den Elternabend",
    "die Reparatur des Autos",
    "the birthday present",
    "das Angebot der Druckerei",
];
const PEOPLE: &[&str] = &[
    "Anna", "Mehmet", "Sofia", "Jonas", "Priya", "Lukas", "Chen", "Marta", "Omar", "Ingrid",
];
const SENTENCES: &[&str] = &[
    "{p} fragt, ob wir über {t} sprechen können.",
    "{p} needs an answer about {t} before the weekend.",
    "Anbei die Unterlagen zu {t}, viele Grüße, {p}.",
    "Danke für die Nachricht, {p} kümmert sich um {t}.",
    "Reminder from {p}: please confirm {t}.",
    "Leider verschiebt sich {t}, schreibt {p}.",
    "{p} ist mit {t} nicht einverstanden und möchte Geld zurück.",
    "Good news from {p} regarding {t}!",
];
const QUESTIONS: &[&str] = &[
    "Wann fahren wir in die Ferien?",
    "Wer will sein Geld zurück?",
    "car repair",
    "Was muss ich dem Finanzamt schicken?",
    "it is cold in the flat",
    "party in summer",
    "Wohnung und Kosten",
    "problems with the computers at work",
];

fn texts() -> Vec<String> {
    let mut texts = Vec::new();
    for sentence in SENTENCES {
        for topic in TOPICS {
            for person in PEOPLE {
                texts.push(sentence.replace("{p}", person).replace("{t}", topic));
            }
        }
    }
    texts
}

fn median(mut times: Vec<Duration>) -> Duration {
    times.sort_unstable();
    times.get(times.len() / 2).copied().unwrap_or_default()
}

fn show(what: &str, value: impl std::fmt::Display) {
    println!("{what:<52} {value}");
}

pub fn run(file: &Path, mails: usize, models: &Path) -> Result<(), Box<dyn Error>> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    eprintln!(
        "Building a mailbox with {mails} made-up mails: {}",
        file.display()
    );
    let search = Search(HybridSearchEngine::new(
        Arc::new(mailbox::open(file, mails)?),
        None,
    ));
    show(
        "search, nothing else running",
        format!("{:.1?}", search.median()?),
    );
    println!();
    runtime.block_on(async {
        // One part can fail, for example without network. The other still runs.
        if let Err(error) = search_model(&search, models).await {
            println!("The search model could not be measured: {error}");
        }
        println!();
        if let Err(error) = language_model(&search).await {
            println!("The language model could not be measured: {error}");
        }
        Ok(())
    })
}

struct Search(HybridSearchEngine);

impl Search {
    fn once(&self) -> Result<Duration, AppError> {
        let query = HybridSearchQuery {
            text: "rechnung termin".to_owned(),
            account: None,
            limit: std::num::NonZeroUsize::new(20).ok_or(AppError::InvalidInput)?,
        };
        let started = Instant::now();
        self.0.search_blocking(&query, None)?;
        Ok(started.elapsed())
    }

    fn median(&self) -> Result<Duration, AppError> {
        (0..ROUNDS)
            .map(|_| self.once())
            .collect::<Result<_, _>>()
            .map(median)
    }

    /// The median while `work` goes on.
    async fn median_during<T>(
        &self,
        work: impl Future<Output = T>,
    ) -> Result<(T, Duration), AppError> {
        tokio::pin!(work);
        let mut times = Vec::new();
        loop {
            tokio::select! {
                done = &mut work => return Ok((done, median(times))),
                _ = tokio::time::sleep(Duration::from_millis(50)) => {
                    times.push(tokio::task::block_in_place(|| self.once())?);
                }
            }
        }
    }
}

async fn search_model(search: &Search, models: &Path) -> Result<(), Box<dyn Error>> {
    let files = ModelFiles::new(models);
    if !files.is_cached() {
        eprintln!(
            "Downloading the search model (about 300 MB) to {}",
            models.display()
        );
        files.download().await?;
    }
    let model = SearchModel::new(files);
    let started = Instant::now();
    model
        .embed(TextKind::Query, vec!["Hallo".to_owned()])
        .await?;
    show(
        "search model: load, first question",
        format!("{:.0?}", started.elapsed()),
    );

    let mut questions = Vec::new();
    let mut times = Vec::new();
    for question in QUESTIONS {
        let started = Instant::now();
        questions.extend(
            model
                .embed(TextKind::Query, vec![(*question).to_owned()])
                .await?,
        );
        times.push(started.elapsed());
    }
    show(
        "search model: one question",
        format!("{:.1?}", median(times)),
    );

    let long = texts()
        .iter()
        .take(25)
        .cloned()
        .collect::<Vec<_>>()
        .join(" ");
    let started = Instant::now();
    model.embed(TextKind::Passage, vec![long; 8]).await?;
    show(
        "search model: one long mail",
        format!("{:.0?}", started.elapsed() / 8),
    );

    let texts = texts();
    eprintln!("Reading {} short texts...", texts.len());
    let started = Instant::now();
    let (vectors, during) = search
        .median_during(model.embed(TextKind::Passage, texts.clone()))
        .await?;
    let vectors = vectors?;
    let each = started.elapsed() / u32::try_from(texts.len())?;
    show("search model: one short mail", format!("{each:.1?}"));
    show("search while the index grows", format!("{during:.1?}"));

    let (_, waited) = tokio::join!(
        model.embed(TextKind::Passage, texts[..200].to_vec()),
        async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let started = Instant::now();
            let _ = model
                .embed(TextKind::Query, vec![QUESTIONS[0].to_owned()])
                .await;
            started.elapsed()
        }
    );
    show(
        "one question while the index grows",
        format!("{waited:.1?}"),
    );

    let stored: Vec<Vec<u8>> = vectors
        .iter()
        .map(|vector| encode_vector(&vector[..]))
        .collect();
    let worst = questions
        .iter()
        .map(|question| outline_place(&stored, &question[..], 10))
        .max()
        .unwrap_or_default();
    // The app compares the best 1,000 exactly, so 1% is enough up to 100,000.
    show(
        "the 10 best mails are among the quick comparison's",
        format!("best {:.1}%", 100.0 * worst as f64 / stored.len() as f64),
    );
    Ok(())
}

async fn language_model(search: &Search) -> Result<(), Box<dyn Error>> {
    let db = Arc::new(DbHandle::open_in_memory()?);
    mailbox::fill(&db, 2 * (SORTED as usize + 1))?;
    let registry = ProfileRegistry::new(
        Arc::clone(&db),
        Arc::new(MemoryVault::default()),
        Arc::new(AtomicBool::new(true)),
    );
    let cancel = CancellationToken::new();
    choose_missing_local_models(&registry, &cancel).await?;
    let Some(engine) = TriageEngine::resolve(&registry, None, Lane::Background)? else {
        return Err("no local server with a model is running (start Ollama first)".into());
    };
    if let TriageEngine::Models {
        text: Some(text), ..
    } = &engine
    {
        show("language model", &text.model);
        if let Err(error) = sort_mails(search, &db, &engine, 1).await {
            println!("The language model could not be measured: {error}");
            // The app shows no more than that; here the reason matters.
            let request = LlmRequest::single(&text.model, "Answer briefly.", "Hello");
            let client = registry.chat_client(&text.profile.id, &text.model)?;
            let context = DispatchContext::plain(TargetLocality::Local);
            match client.complete_request(&request, context, &cancel).await {
                Ok(_) => println!("A simple question works."),
                Err(error) => println!("The server says: {error}"),
            }
        }
    }
    println!();

    let decision = detect_local_servers(&cancel)
        .await
        .into_iter()
        .find_map(|server| server.decision_models.into_iter().next());
    let Some(decision) = decision else {
        println!("No decision model is installed, so sorting with one was not measured.");
        return Ok(());
    };
    db.write_err::<_, DbError>(|tx| {
        let profile = get_setting(tx, "ai.triageProfile")?.unwrap_or_default();
        set_setting(tx, "ai.decisionProfile", &profile)?;
        set_setting(tx, "ai.decisionModel", &decision)
    })?;
    show("with the decision model", &decision);
    if let Some(engine) = TriageEngine::resolve(&registry, None, Lane::Background)?
        && let Err(error) = sort_mails(search, &db, &engine, SORTED + 2).await
    {
        println!("Sorting with it could not be measured: {error}");
    }
    Ok(())
}

/// Sorts mails from the id `first` on, as the app does in the background.
async fn sort_mails(
    search: &Search,
    db: &DbHandle,
    engine: &TriageEngine,
    first: i64,
) -> Result<(), AppError> {
    let cancel = &CancellationToken::new();
    let sort = |id| async move {
        let started = Instant::now();
        match run_triage(db, engine, id, cancel).await? {
            TriageOutcome::Done(_) => Ok(started.elapsed()),
            TriageOutcome::Missing | TriageOutcome::NoModel => Err(AppError::Unavailable),
        }
    };
    let loading = sort(first).await?;
    show("  first mail, with loading", format!("{loading:.1?}"));
    let (times, during) = search
        .median_during(async {
            let mut times = Vec::new();
            for id in first + 1..=first + SORTED {
                times.push(sort(id).await?);
            }
            Ok::<_, AppError>(times)
        })
        .await?;
    let each = median(times?);
    show("  sort one mail", format!("{each:.1?}"));
    show("  search in the meantime", format!("{during:.1?}"));
    show(
        "  \"Scan for tasks\" with 1,000 mails, about",
        format!("{:.0} minutes", each.as_secs_f64() * 1_000.0 / 60.0),
    );
    Ok(())
}
