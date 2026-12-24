//! The archive with all measurements. The user saves it and decides who gets
//! it.

use std::path::PathBuf;

use ferripost_core::{Benchmark, ErrorEntry, LoadSample, performance};
use serde::Serialize;
use serde_json::json;

use super::super::services::LiveAppServices;
use super::{dataset, zip};

const README: &str = "\
Ferripost – Diagnose-Export / diagnostics export
================================================

Dieses Archiv wurde auf deinem Gerät erzeugt und nirgendwohin gesendet.
Du entscheidest, ob und mit wem du es teilst.
This archive was created on your device and has not been sent anywhere.
You decide whether to share it, and with whom.

Enthalten / contents
- manifest.json   Version der App, Art des Systems, Zahl der Prozessorkerne
                  Version of the app, kind of system, number of processor cores
- metrics.json    Dauer je Operation (Namen aus dem Code) und je Abfrage (ohne Werte)
                  Time for each operation (names from the code) and query (without values)
- samples.json    Prozessor, Speicher, Wartezeit der Oberfläche und Abfragen, alle 5 Sekunden
                  Processor, memory, delay of the interface and queries, every 5 seconds
- budgets.json    Starts und Klicks im Vergleich zu den Leistungsbudgets
                  Launches and clicks compared to the performance budgets
- dataset.json    Größe des Postfachs, nur Anzahlen; Konten heißen 1, 2, …
                  Size of the mailbox, only counts; accounts are called 1, 2, …
- errors.json     Fehlerprotokoll ohne Adressen, Pfade, Servernamen und zitierten Text
                  Error log without addresses, paths, server names and quoted text
- benchmark.json  Dauer typischer Abfragen und wie die Datenbank sie beantwortet
                  Time of typical queries and how the database answers them
- sessions/       die gleichen Messwerte aus früheren Sitzungen
                  the same measurements of earlier sessions

Nicht enthalten / not included
Keine Betreffs, Absender, Adressen, Inhalte, Anhänge, Suchbegriffe, Kontonamen,
Dateipfade, Servernamen, Schlüssel oder Passwörter.
No subjects, senders, addresses, message content, attachments, search terms,
account names, file paths, server names, keys or passwords.
";

/// What only the window knows.
#[derive(Default)]
pub struct Measured {
    pub samples: Vec<LoadSample>,
    pub earlier_sessions: Vec<PathBuf>,
    pub errors: Vec<ErrorEntry>,
    pub benchmark: Option<Benchmark>,
}

fn json<T: Serialize>(name: &str, value: &T) -> std::io::Result<(String, Vec<u8>)> {
    Ok((name.to_owned(), serde_json::to_vec_pretty(value)?))
}

/// Collects everything into one archive.
pub fn archive(services: &LiveAppServices, measured: &Measured) -> std::io::Result<Vec<u8>> {
    let (enabled, timings, budgets) =
        performance(|p| (p.timings.enabled, p.timings.snapshot(), p.budgets.report()));
    let (dataset, sqlite) = services
        .db()
        .read(|conn| {
            let version: String =
                conn.query_row("SELECT sqlite_version()", [], |row| row.get(0))?;
            Ok((dataset::collect(conn), version))
        })
        .map_err(std::io::Error::other)?;
    let manifest = json!({
        "format": "ferripost-diagnostics/1",
        "created_at": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        "measuring": enabled,
        "app_version": env!("CARGO_PKG_VERSION"),
        "platform": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "processor_cores": std::thread::available_parallelism().ok(),
        "sqlite": sqlite,
    });
    let mut files = vec![
        ("README.txt".to_owned(), README.as_bytes().to_vec()),
        json("manifest.json", &manifest)?,
        json("metrics.json", &timings)?,
        json("samples.json", &measured.samples)?,
        json("budgets.json", &budgets)?,
        json("dataset.json", &dataset)?,
        json("errors.json", &measured.errors)?,
    ];
    if let Some(benchmark) = &measured.benchmark {
        files.push(json("benchmark.json", benchmark)?);
    }
    for file in &measured.earlier_sessions {
        // A new session may have replaced it meanwhile.
        if let (Some(name), Ok(data)) = (file.file_name(), std::fs::read(file)) {
            files.push((format!("sessions/{}", name.to_string_lossy()), data));
        }
    }
    zip::write(&files)
}

#[cfg(test)]
mod tests {
    use super::super::benchmark;
    use super::*;
    use crate::app::wiring_tests::{seed_mail, test_services};

    #[test]
    fn the_archive_has_everything_but_nothing_private() {
        let dir = tempfile::tempdir().expect("dir");
        let (services, _lock, db) = test_services(&dir).expect("services");
        let (account, ..) = seed_mail(&db).expect("seed");
        db.write(|tx| {
            tx.execute_batch(
                "UPDATE accounts SET account_name = 'SECRET-name';
                 UPDATE messages SET subject = 'SECRET-subject', from_addr = 'SECRET@example.com';
                 INSERT INTO settings(key, value) VALUES('sig.9', 'SECRET-signature');",
            )?;
            tx.execute(
                "INSERT INTO folders(account_id, path, special_use)
                 VALUES(?1, 'SECRET-folder', 'SECRET-role')",
                [account],
            )?;
            Ok(())
        })
        .expect("private data");
        let session = dir.path().join("session-1.json");
        std::fs::write(&session, "{}").expect("session");
        let measured = Measured {
            earlier_sessions: vec![session, dir.path().join("session-gone.json")],
            benchmark: Some(benchmark::run(&services)),
            ..Default::default()
        };
        let files = zip::tests::read(&archive(&services, &measured).expect("archive"));
        let names: Vec<_> = files.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(
            names,
            [
                "README.txt",
                "manifest.json",
                "metrics.json",
                "samples.json",
                "budgets.json",
                "dataset.json",
                "errors.json",
                "benchmark.json",
                "sessions/session-1.json",
            ]
        );
        for (name, data) in &files {
            let text = String::from_utf8_lossy(data);
            assert!(!text.contains("SECRET"), "{name}: {text}");
        }
        let dataset: serde_json::Value = serde_json::from_slice(&files[5].1).expect("json");
        assert_eq!(dataset["accounts"][0]["account"], 1);
        assert!(dataset["totals"]["messages"].as_i64() > Some(0));
        let empty: Vec<_> = dataset["totals"]
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(_, count)| count.is_null())
            .collect();
        assert!(empty.is_empty(), "{empty:?}");
        assert!(dataset["database"]["file_bytes"].as_u64() > Some(0));
    }
}
