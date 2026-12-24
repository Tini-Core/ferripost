# Dictation

Use a bundled build on macOS 26 or later. Run `scripts/build-rust-mac.sh` with the macOS 26 SDK installed and check that the build reports a speech helper. Launch `target/bundle/Ferripost.app`. The unbundled development executable lacks the resource path that live recording uses.

Start dictation with the microphone control or **⌘D**. Allow microphone and speech recognition access when macOS asks. Stop when you finish speaking, then review the transcript before sending.

## How recording ends

The [app](../crates/ferripost-app/src/app/dictation.rs) starts one bundled `ferripost-fm dictate` process for the selected locale. The [Swift helper](../native/fm-helper/speech.swift) reports when it is listening and returns a transcript over a pipe. Live recording stays in memory. The app stops capture after 60 seconds and waits up to 20 seconds for the final response. Locking the app or leaving the view cancels the recording task.

## Dictation with a provider

Settings → Ferris can hand dictation to a provider instead of Apple. The helper then only records (`ferripost-fm record`) and gives the recording to the app in memory. The [app](../crates/ferripost-ai/src/dictation.rs) sends it to that provider alone: OpenRouter gets it in a chat with a model that listens, every other server at `/audio/transcriptions`. "Local only" allows only servers on this Mac, and a silent recording goes to nobody.

## Problems

If recording fails, check both privacy permissions in System Settings, the availability of the selected language and the presence of `Contents/Resources/ferripost-fm` inside the bundle. Speech-only builds can support dictation even when Foundation Models is unavailable.
