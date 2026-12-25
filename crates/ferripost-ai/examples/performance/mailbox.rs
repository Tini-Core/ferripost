//! A large made-up mailbox. The words follow the frequencies of real text, so
//! some stand in every second mail and most in only a few.

use std::path::Path;
use std::time::{Duration, Instant};

use ferripost_ai::embeddings::{EMBEDDING_DIMENSIONS, EMBEDDING_MODEL, Vector};
use ferripost_db::{DbError, DbHandle, repos};
use ferripost_search::encode_vector;
use rusqlite::params;

/// Days that the mail is spread over, up to today.
const DAYS: i64 = 3_650;
const DAY_MS: i64 = 86_400_000;
const PEOPLE: usize = 3_000;
const TOPICS: usize = 400;
const VOCABULARY: usize = 40_000;
const CHUNK: usize = 1_000;

/// Real words at fixed places of the frequency list, for searches that mean
/// something: (place in the list, word).
const KNOWN: &[(usize, &str)] = &[
    (4, "und"),
    (9, "the"),
    (60, "rechnung"),
    (90, "meeting"),
    (150, "termin"),
    (400, "projekt"),
    (900, "versicherung"),
    (2_500, "wintergarten"),
    (6_000, "großflächentafel"),
    (15_000, "quittungsblock"),
];

const SYLLABLES: &[&str] = &[
    "ab", "an", "auf", "be", "ber", "chen", "da", "den", "der", "die", "du", "ein", "er", "fa",
    "ge", "gen", "haus", "hei", "in", "ka", "keit", "kom", "la", "le", "lich", "lun", "ma", "mit",
    "na", "ne", "ord", "pla", "po", "re", "ro", "sa", "sche", "se", "sta", "ste", "tag", "te",
    "tion", "tra", "um", "ung", "ver", "vor", "wer", "zei", "zu",
];

/// Small, fast and the same on every computer.
pub struct Random(u64);

impl Random {
    pub fn new(seed: u64) -> Self {
        Self(seed ^ 0x9e37_79b9_7f4a_7c15)
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, end: usize) -> usize {
        (self.next() % end as u64) as usize
    }

    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1_u64 << 53) as f64
    }

    /// A place in a list where the first entries are by far the most frequent.
    fn frequent(&mut self, end: usize) -> usize {
        ((end as f64).powf(self.unit()) as usize).saturating_sub(1)
    }
}

fn vocabulary() -> Vec<String> {
    let mut random = Random::new(1);
    let mut words: Vec<String> = (0..VOCABULARY)
        .map(|place| {
            // Frequent words are short.
            let syllables = if place < 100 { 1 } else { 2 } + random.below(3);
            (0..syllables)
                .map(|_| SYLLABLES[random.below(SYLLABLES.len())])
                .collect()
        })
        .collect();
    for (place, word) in KNOWN {
        words[*place] = (*word).to_owned();
    }
    words
}

fn text(random: &mut Random, words: &[String], count: usize) -> String {
    let mut text = String::with_capacity(count * 8);
    for _ in 0..count {
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(&words[random.frequent(words.len())]);
    }
    text
}

/// Creates the mailbox at `path` unless it is there already.
pub fn open(path: &Path, mails: usize) -> Result<DbHandle, DbError> {
    let db = DbHandle::open(path, Default::default())?;
    let is_empty = |table: &str| {
        let sql = format!("SELECT NOT EXISTS(SELECT 1 FROM {table})");
        db.read(|conn| Ok(conn.query_row(&sql, [], |row| row.get::<_, bool>(0))?))
    };
    if is_empty("messages")? {
        fill(&db, mails)?;
    }
    if is_empty("message_vectors")? {
        fill_vectors(&db)?;
    }
    if is_empty("attachment_texts")? {
        fill_files(&db)?;
    }
    Ok(db)
}

pub fn fill(db: &DbHandle, mails: usize) -> Result<(), DbError> {
    let words = vocabulary();
    let (account, inbox) = db.write(|tx| Ok(add_account(tx)?))?;
    let mut random = Random::new(2);
    let people: Vec<(String, String)> = (0..PEOPLE)
        .map(|_| {
            let first = &words[200 + random.below(5_000)];
            let last = &words[200 + random.below(30_000)];
            (
                format!("{first}.{last}@example.invalid"),
                format!("{first} {last}"),
            )
        })
        .collect();
    let now = chrono::Utc::now().timestamp_millis();
    for start in (0..mails).step_by(CHUNK) {
        db.write(|tx| {
            for number in start..(start + CHUNK).min(mails) {
                let (addr, name) = &people[random.frequent(PEOPLE)];
                let subject_length = 3 + random.below(6);
                let body_length = 20 + random.below(300);
                let age = DAYS * DAY_MS * (mails - number) as i64 / mails as i64;
                tx.execute(
                    "INSERT INTO messages(account_id, folder_id, uid, message_id, thread_key,
                                          subject, from_addr, from_name, to_json, date,
                                          internal_date, snippet, body_state)
                     VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8,
                            '[{\"address\":\"me@example.invalid\"}]', ?9, ?9, '', 'full')",
                    params![
                        account,
                        inbox,
                        number as i64 + 1,
                        format!("<{number}@example.invalid>"),
                        format!("thread-{}", number / 2),
                        text(&mut random, &words, subject_length),
                        addr,
                        name,
                        now - age,
                    ],
                )?;
                let id = tx.last_insert_rowid();
                tx.execute(
                    "INSERT INTO message_bodies(message_id, text_plain) VALUES(?1, ?2)",
                    params![id, text(&mut random, &words, body_length)],
                )?;
                repos::refresh_message_search_index(tx, id)?;
            }
            Ok(())
        })?;
        if start % (CHUNK * 20) == 0 {
            eprintln!("  {start} of {mails} mails");
        }
    }
    Ok(())
}

/// Every fifth mail gets a file of one to ten pages. One of them has a word
/// that no mail has.
fn fill_files(db: &DbHandle) -> Result<(), DbError> {
    let words = vocabulary();
    let mut random = Random::new(3);
    let ids: Vec<i64> = db.read(|conn| {
        let mut some = conn.prepare("SELECT id FROM messages WHERE id % 5 = 0 ORDER BY id")?;
        let ids = some.query_map([], |row| row.get(0))?;
        Ok(ids.collect::<rusqlite::Result<_>>()?)
    })?;
    let mut slowest = Duration::ZERO;
    for (number, id) in ids.iter().enumerate() {
        let length = 300 + random.below(3_000);
        let mut content = text(&mut random, &words, length);
        if number == ids.len() / 2 {
            content.push_str(" gewindestange");
        }
        let started = Instant::now();
        db.write(|tx| {
            tx.execute(
                "INSERT INTO attachments(message_id, part_id, filename)
                 VALUES(?1, '0.1', 'document.pdf')",
                [id],
            )?;
            let file = tx.last_insert_rowid();
            tx.execute("INSERT INTO attachment_queue(message_id) VALUES(?1)", [id])?;
            repos::store_attachment_texts(tx, *id, &[(file, content)])
        })?;
        slowest = slowest.max(started.elapsed());
    }
    eprintln!("  {} files, the slowest stored in {slowest:.0?}", ids.len());
    Ok(())
}

fn fill_vectors(db: &DbHandle) -> Result<(), DbError> {
    let vectors = MadeUpVectors::new();
    let ids: Vec<i64> = db.read(|conn| {
        let mut all = conn.prepare("SELECT id FROM messages ORDER BY id")?;
        let ids = all.query_map([], |row| row.get(0))?;
        Ok(ids.collect::<rusqlite::Result<_>>()?)
    })?;
    for chunk in ids.chunks(CHUNK) {
        db.write(|tx| {
            for id in chunk {
                tx.execute(
                    "INSERT INTO message_vectors(message_id, vector) VALUES(?1, ?2)",
                    params![id, encode_vector(&vectors.vector(*id as u64)[..])],
                )?;
                tx.execute(
                    "UPDATE message_embedding_state
                     SET embedded_hash = content_hash, embedding_model = ?1
                     WHERE message_id = ?2",
                    params![EMBEDDING_MODEL, id],
                )?;
            }
            Ok(())
        })?;
    }
    Ok(())
}

pub fn add_account(tx: &rusqlite::Transaction<'_>) -> rusqlite::Result<(i64, i64)> {
    let account = tx.query_row(
        "INSERT INTO accounts(account_name, email, provider, credential_type, imap_host,
                              imap_port, smtp_host, smtp_port, created_at)
         VALUES('Test', 'me@example.invalid', 'imap', 'password', 'localhost', 993,
                'localhost', 465, 0) RETURNING id",
        [],
        |row| row.get::<_, i64>(0),
    )?;
    let inbox = tx.query_row(
        "INSERT INTO folders(account_id, path, special_use)
         VALUES(?1, 'INBOX', '\\Inbox') RETURNING id",
        [account],
        |row| row.get::<_, i64>(0),
    )?;
    Ok((account, inbox))
}

/// Gives every mail a vector as if the search model had read it: a few hundred
/// topics that all point in nearly the same direction, like the real ones.
pub struct MadeUpVectors {
    common: Vec<f32>,
    topics: Vec<Vec<f32>>,
}

impl MadeUpVectors {
    pub fn new() -> Self {
        let mut random = Random::new(3);
        Self {
            common: direction(&mut random, 1.0),
            topics: (0..TOPICS).map(|_| direction(&mut random, 0.45)).collect(),
        }
    }

    pub fn vector(&self, seed: u64) -> Vector {
        let mut random = Random::new(seed.wrapping_add(1) << 8);
        let topic = &self.topics[random.below(TOPICS)];
        let own = direction(&mut random, 0.35);
        let mut vector = Box::new([0.0_f32; EMBEDDING_DIMENSIONS]);
        for (index, value) in vector.iter_mut().enumerate() {
            *value = self.common[index] + topic[index] + own[index];
        }
        let length = vector.iter().map(|value| value * value).sum::<f32>().sqrt();
        vector.iter_mut().for_each(|value| *value /= length);
        vector
    }
}

fn direction(random: &mut Random, length: f32) -> Vec<f32> {
    let mut values: Vec<f32> = (0..EMBEDDING_DIMENSIONS)
        .map(|_| (0..6).map(|_| random.unit() as f32 - 0.5).sum())
        .collect();
    let scale = length / values.iter().map(|value| value * value).sum::<f32>().sqrt();
    values.iter_mut().for_each(|value| *value *= scale);
    values
}
