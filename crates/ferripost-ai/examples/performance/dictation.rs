//! How fast and how well the speech model writes down a dictation, next to
//! what was said.
//!
//! macOS reads the sentences aloud, so nobody has to speak. A real voice is
//! harder: `-- dictation my-voice.wav` takes any recording that `afconvert`
//! can read.

use std::error::Error;
use std::path::Path;
use std::process::Command;
use std::time::Instant;

use ferripost_ai::dictation;
use ferripost_ai::speech::{SpeechFiles, SpeechModel};
use tokio_util::sync::CancellationToken;

const SPOKEN: &[(&str, &str)] = &[
    (
        "Anna",
        "Liebe Frau Schneider, vielen Dank für Ihre schnelle Rückmeldung. Den Termin am \
         Donnerstag kann ich leider nicht wahrnehmen. Könnten wir das Gespräch auf nächsten \
         Montag um halb zehn verschieben?",
    ),
    (
        "Samantha",
        "Hi Sarah, thanks for sending over the report yesterday. Could you set up a meeting \
         with the design team for next Wednesday? The customer is still waiting for our answer.",
    ),
];

pub fn run(models: &Path, recording: Option<&Path>) -> Result<(), Box<dyn Error>> {
    tokio::runtime::Runtime::new()?.block_on(measure(models, recording))
}

async fn measure(models: &Path, recording: Option<&Path>) -> Result<(), Box<dyn Error>> {
    let files = SpeechFiles::new(models);
    if !files.is_cached() {
        eprintln!(
            "Downloading the speech model (about 670 MB) to {}",
            models.display()
        );
        files.download().await?;
    }
    let model = SpeechModel::new(files);
    let folder = tempfile::tempdir()?;
    let wav = folder.path().join("dictation.wav");
    if let Some(recording) = recording {
        convert(recording, &wav)?;
        return write_down(&model, "your recording", &wav).await;
    }
    for (voice, sentences) in SPOKEN {
        let spoken = folder.path().join("spoken.aiff");
        succeed(
            Command::new("say")
                .args(["-v", voice, "-o"])
                .arg(&spoken)
                .arg(sentences),
        )?;
        convert(&spoken, &wav)?;
        println!("said:    {sentences}");
        write_down(&model, voice, &wav).await?;
    }
    Ok(())
}

async fn write_down(model: &SpeechModel, name: &str, wav: &Path) -> Result<(), Box<dyn Error>> {
    let wav = std::fs::read(wav)?;
    let seconds = wav.len() / 32_000;
    // The first time includes loading the model.
    for round in ["with loading", "again"] {
        let started = Instant::now();
        let words = dictation::write_down(model, &wav, &CancellationToken::new())
            .await
            .map_err(|problem| format!("{problem:?}"))?;
        println!("written: {words}");
        println!(
            "{name}, {seconds} s of speech, {round}: {:.0?}\n",
            started.elapsed()
        );
    }
    Ok(())
}

/// 16 kHz, mono, 16 bit and a header without extra chunks.
fn convert(from: &Path, to: &Path) -> Result<(), Box<dyn Error>> {
    succeed(
        Command::new("afconvert")
            .args(["-f", "WAVE", "-d", "LEI16@16000", "-c", "1"])
            .arg(from)
            .arg(to),
    )
}

fn succeed(command: &mut Command) -> Result<(), Box<dyn Error>> {
    if command.status()?.success() {
        Ok(())
    } else {
        Err(format!("{command:?} failed").into())
    }
}
