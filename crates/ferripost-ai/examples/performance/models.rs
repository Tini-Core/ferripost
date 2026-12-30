//! Compares the installed language models: how well and how fast each one
//! sorts mail, writes replies and summarizes a conversation. All mails are made up.

use std::error::Error;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use ferripost_ai::conversation::{Conversation, Point};
use ferripost_ai::drafts::{DraftEngine, DraftEvent, DraftRequest, DraftTask};
use ferripost_ai::providers::local_detect::{detect_local_servers, is_chat_model_name};
use ferripost_ai::providers::registry::ProfileRegistry;
use ferripost_ai::providers::{DispatchContext, LlmRequest, TargetLocality};
use ferripost_ai::tasks::{AiTask, choose_missing_local_models, resolve_task};
use ferripost_ai::triage::{TriageEngine, TriageOutcome, run_triage};
use ferripost_core::{AppError, Lane, MemoryVault};
use ferripost_db::repos::{get_setting, set_setting};
use ferripost_db::{DbError, DbHandle};
use rusqlite::params;
use tokio_util::sync::CancellationToken;

use crate::ai::{Search, median, show};
use crate::mailbox;

struct Mail {
    from: &'static str,
    subject: &'static str,
    text: &'static str,
    /// Any of these is right.
    categories: &'static [&'static str],
    needs_reply: bool,
}

const MAILS: &[Mail] = &[
    Mail {
        from: "Sofia Brandt",
        subject: "Angebot bis Donnerstag",
        text: "Hallo,\n\nkannst du mir bis Donnerstag sagen, ob wir das Angebot der Druckerei \
               annehmen? Es sind 1.840 Euro für 500 Broschüren, die Lieferung dauert zwei Wochen. \
               Falls dir das zu teuer ist, frage ich noch einmal nach einem Rabatt.\n\n\
               Viele Grüße\nSofia",
        categories: &["work"],
        needs_reply: true,
    },
    Mail {
        from: "Jonas Weller",
        subject: "Dinner on Saturday?",
        text: "Hey,\n\nMarta and I are cooking on Saturday at 7 pm and would love to have you \
               over. Can you make it, and is there anything you don't eat?\n\nCheers\nJonas",
        categories: &["personal"],
        needs_reply: true,
    },
    Mail {
        from: "Example Shop",
        subject: "Your order 48213 has been shipped",
        text: "Your parcel is on its way and should arrive on Friday. This is an automatic \
               message, please do not reply.",
        categories: &["transactional", "notifications"],
        needs_reply: false,
    },
    Mail {
        from: "Gartenbrief",
        subject: "Newsletter: Zehn Tipps für den Balkon",
        text: "Diese Woche: Kräuter im Winter, die besten Töpfe und unser Interview mit einer \
               Gärtnerin. Newsletter abbestellen: Link am Ende.",
        categories: &["newsletter"],
        needs_reply: false,
    },
    Mail {
        from: "Example Mode",
        subject: "Nur heute: 40 % auf alles!",
        text: "Sichere dir jetzt 40 % Rabatt auf die ganze Kollektion. Nur bis Mitternacht, mit \
               dem Code WINTER40.",
        categories: &["promotions"],
        needs_reply: false,
    },
    Mail {
        from: "Mehmet Kaya",
        subject: "Protokoll der Besprechung",
        text: "Hallo zusammen,\n\nanbei das Protokoll von heute, nur zur Information. Es ist \
               nichts weiter zu tun.\n\nGruß\nMehmet",
        categories: &["work"],
        needs_reply: false,
    },
];

/// One conversation, oldest first: who writes, and what. `None` is the user.
/// Right is: 500 on plain paper for 1,840 euros are decided, the English version
/// is open, and the user owes print files and address by Friday.
const CONVERSATION: &[(Option<&str>, &str)] = &[
    (
        Some("Sofia Brandt"),
        "Hallo zusammen,\n\nfür die Messe brauchen wir 500 Broschüren. Jan, was kostet das, und \
         wie lange dauert der Druck?\n\nViele Grüße\nSofia",
    ),
    (
        Some("Jan Peters"),
        "Hallo Sofia,\n\n500 Stück kosten 1.840 Euro, auf Recyclingpapier 1.990 Euro. Der Druck \
         dauert zwei Wochen.\n\nGruß\nJan",
    ),
    (
        None,
        "Hallo Jan,\n\nwir nehmen die 500 Stück auf normalem Papier. Die Druckdaten schicke ich \
         dir.\n\nMia",
    ),
    (
        Some("Sofia Brandt"),
        "Hallo Mia,\n\ndanke, 1.840 Euro sind freigegeben. Bitte schick Jan bis Freitag die \
         Druckdaten und die Lieferadresse. Ob wir auch eine englische Fassung brauchen, klärt der \
         Vertrieb noch.\n\nViele Grüße\nSofia",
    ),
];

/// The first mails, with a note for the answer as a user would type it.
const NOTES: &[&str] = &[
    "ja annehmen, aber nach 5 % rabatt fragen",
    "yes, coming, no fish, ask what to bring",
];

pub async fn compare(search: &Search) -> Result<(), Box<dyn Error>> {
    let cancel = CancellationToken::new();
    let servers = detect_local_servers(&cancel).await;
    let chat: Vec<&String> = servers
        .iter()
        .flat_map(|server| &server.models)
        .filter(|name| is_chat_model_name(name))
        .collect();
    if chat.is_empty() {
        return Err("no local server with a model is running (start Ollama first)".into());
    }
    for model in chat {
        println!("{model}");
        let bench = Bench::new(model, None).await?;
        if let Err(error) = bench.sort(search).await {
            println!("  sorting could not be measured: {error}");
            bench.explain().await?;
        }
        for (number, note) in NOTES.iter().enumerate() {
            if let Err(error) = bench.write(number, note).await {
                println!("  writing could not be measured: {error}");
                bench.explain().await?;
            }
        }
        if let Err(error) = bench.summarize().await {
            println!("  the summary could not be measured: {error}");
            bench.explain().await?;
        }
        println!();
    }
    for model in servers.iter().flat_map(|server| &server.decision_models) {
        println!("{model}, with the smallest chat model for the summary");
        if let Err(error) = Bench::new("", Some(model)).await?.sort(search).await {
            println!("  sorting could not be measured: {error}");
        }
        println!();
    }
    Ok(())
}

/// A fresh mailbox and settings that use one model.
struct Bench {
    db: Arc<DbHandle>,
    registry: ProfileRegistry,
    cancel: CancellationToken,
}

impl Bench {
    /// An empty `chat` lets the app choose.
    async fn new(chat: &str, decision: Option<&str>) -> Result<Self, Box<dyn Error>> {
        let db = Arc::new(DbHandle::open_in_memory()?);
        fill(&db)?;
        let registry = ProfileRegistry::new(
            Arc::clone(&db),
            Arc::new(MemoryVault::default()),
            Arc::new(AtomicBool::new(true)),
        );
        db.write_err::<_, DbError>(|tx| {
            set_setting(tx, "ai.triageModel", chat)?;
            set_setting(tx, "ai.draftModel", chat)?;
            if let Some(model) = decision {
                let profile = get_setting(tx, "ai.triageProfile")?.unwrap_or_default();
                set_setting(tx, "ai.decisionProfile", &profile)?;
                set_setting(tx, "ai.decisionModel", model)?;
            }
            Ok(())
        })?;
        let cancel = CancellationToken::new();
        choose_missing_local_models(&registry, &cancel).await?;
        Ok(Self {
            db,
            registry,
            cancel,
        })
    }

    async fn sort(&self, search: &Search) -> Result<(), AppError> {
        let engine = TriageEngine::resolve(&self.registry, None, Lane::Background)?
            .ok_or(AppError::Unavailable)?;
        let sort = |id| {
            let engine = &engine;
            async move {
                let started = Instant::now();
                match run_triage(&self.db, engine, id, &self.cancel).await? {
                    TriageOutcome::Done(verdict) => Ok((started.elapsed(), verdict)),
                    TriageOutcome::Missing | TriageOutcome::NoModel => Err(AppError::Unavailable),
                }
            }
        };
        let (loading, _) = sort(1).await?;
        show("  first mail, with loading", format!("{loading:.1?}"));
        let (sorted, during) = search
            .median_during(async {
                let mut sorted = Vec::new();
                for (id, mail) in (1..).zip(MAILS) {
                    sorted.push((mail, sort(id).await?));
                }
                Ok::<_, AppError>(sorted)
            })
            .await?;
        let mut times = Vec::new();
        let mut mistakes = Vec::new();
        for (mail, (time, verdict)) in sorted? {
            times.push(time);
            if !mail.categories.contains(&verdict.category.as_str()) {
                mistakes.push(format!("\"{}\" is {}", mail.subject, verdict.category));
            }
            if mail.needs_reply != verdict.needs_reply {
                let needs = if verdict.needs_reply { "a" } else { "no" };
                mistakes.push(format!("\"{}\" needs {needs} reply", mail.subject));
            }
        }
        let each = median(times);
        show("  sort one mail", format!("{each:.1?}"));
        show("  search in the meantime", format!("{during:.1?}"));
        show(
            "  \"Scan for tasks\" with 1,000 mails, about",
            format!("{:.0} minutes", each.as_secs_f64() * 1_000.0 / 60.0),
        );
        let questions = 2 * MAILS.len();
        let right = questions - mistakes.len();
        show("  right answers", format!("{right} of {questions}"));
        for mistake in mistakes {
            println!("    wrong: {mistake}");
        }
        Ok(())
    }

    /// Writes a reply as the Ferris bar does and prints it, because only a
    /// person can say whether it is good.
    async fn write(&self, number: usize, note: &str) -> Result<(), AppError> {
        let task = resolve_task(&self.registry, AiTask::Draft, Lane::Foreground)?
            .map_err(|_| AppError::Unavailable)?;
        let engine = DraftEngine::new(
            Arc::clone(&self.db),
            task,
            self.registry.ai_policy_gate(),
            Arc::new(|_: &rusqlite::Connection, _, _| Vec::new()),
        );
        let request = DraftRequest {
            task: DraftTask::Reply {
                thread_key: format!("thread-{number}"),
            },
            note: note.to_owned(),
            draft: String::new(),
        };
        let started = Instant::now();
        let mut first = None;
        let mut text = String::new();
        engine
            .write(
                &request,
                &mut |event| {
                    if let DraftEvent::Text(piece) = event {
                        first.get_or_insert_with(|| started.elapsed());
                        text.push_str(&piece);
                    }
                },
                &self.cancel,
            )
            .await?;
        show(
            "  write a reply: first words, all of it",
            format!(
                "{:.1?}, {:.1?}",
                first.unwrap_or_default(),
                started.elapsed()
            ),
        );
        println!("    note: {note}");
        for line in text.trim().lines() {
            println!("    | {line}");
        }
        Ok(())
    }

    /// Prints the summary of a conversation, for a person to judge.
    async fn summarize(&self) -> Result<(), AppError> {
        let task = resolve_task(&self.registry, AiTask::Draft, Lane::Foreground)?
            .map_err(|_| AppError::Unavailable)?;
        let plain = |plain: Option<&str>, _: Option<&str>| plain.unwrap_or("").to_owned();
        let conversation = self
            .db
            .read_err(|conn| Conversation::load(conn, "conversation", plain))?
            .ok_or(AppError::Unavailable)?;
        let started = Instant::now();
        let policy = self.registry.ai_policy_gate().current();
        let summary = conversation
            .summarize(&self.db, &task, policy, &self.cancel)
            .await?;
        show(
            "  summarize a conversation",
            format!("{:.1?}", started.elapsed()),
        );
        println!("    | {}", summary.gist);
        let lists = [
            ("decided", summary.decided),
            ("open", summary.open),
            ("expected of you", summary.expected_of_user),
        ];
        for (name, points) in lists {
            for Point { text, due, .. } in points {
                let due = due.map_or_else(String::new, |due| format!(" ({due})"));
                println!("    | {name}: {text}{due}");
            }
        }
        Ok(())
    }

    /// The app only shows that a model failed; here the reason matters.
    async fn explain(&self) -> Result<(), Box<dyn Error>> {
        let Ok(task) = resolve_task(&self.registry, AiTask::Draft, Lane::Foreground)? else {
            println!("  no model can be used");
            return Ok(());
        };
        let request = LlmRequest::single(&task.model, "Answer briefly.", "Hello");
        let client = self.registry.chat_client(&task.profile.id)?;
        let context = DispatchContext::plain(TargetLocality::Local);
        match client
            .complete_request(&request, context, &self.cancel)
            .await
        {
            Ok(_) => println!("  a simple question works"),
            Err(error) => println!("  the server says: {error}"),
        }
        Ok(())
    }
}

fn fill(db: &DbHandle) -> Result<(), DbError> {
    let now = chrono::Utc::now().timestamp_millis();
    db.write(|tx| {
        let (account, inbox) = mailbox::add_account(tx)?;
        for (number, mail) in MAILS.iter().enumerate() {
            let id: i64 = tx.query_row(
                "INSERT INTO messages(account_id, folder_id, uid, message_id, thread_key, subject,
                                      from_addr, from_name, to_json, date, internal_date,
                                      snippet, body_state)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8,
                        '[{\"address\":\"me@example.invalid\"}]', ?9, ?9, '', 'full')
                 RETURNING id",
                params![
                    account,
                    inbox,
                    number as i64 + 1,
                    format!("<{number}@example.invalid>"),
                    format!("thread-{number}"),
                    mail.subject,
                    format!("sender{number}@example.invalid"),
                    mail.from,
                    now - 3_600_000,
                ],
                |row| row.get(0),
            )?;
            tx.execute(
                "INSERT INTO message_bodies(message_id, text_plain) VALUES(?1, ?2)",
                params![id, mail.text],
            )?;
        }
        for (number, (from, text)) in (0..).zip(CONVERSATION) {
            let id: i64 = tx.query_row(
                "INSERT INTO messages(account_id, folder_id, uid, thread_key, subject, from_addr,
                                      from_name, to_json, date, body_state)
                 SELECT ?1, ?2, ?3, 'conversation', 'Broschüre für die Messe',
                        CASE WHEN ?4 IS NULL THEN email ELSE 'other@example.invalid' END, ?4,
                        '[{\"address\":\"me@example.invalid\"}]', ?5, 'full'
                 FROM accounts WHERE id = ?1
                 RETURNING id",
                params![
                    account,
                    inbox,
                    1_000 + number,
                    from,
                    now - (CONVERSATION.len() as i64 - number) * 86_400_000,
                ],
                |row| row.get(0),
            )?;
            tx.execute(
                "INSERT INTO message_bodies(message_id, text_plain) VALUES(?1, ?2)",
                params![id, text],
            )?;
        }
        Ok(())
    })
}
