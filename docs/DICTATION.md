# Dictation

Use a bundled build on macOS 26 or later. Run `scripts/build-rust-mac.sh` with the macOS 26 SDK installed and check that the build reports a speech helper. Launch `target/bundle/Ferripost.app`. The unbundled development executable lacks the resource path that live recording uses.

By default the speech recognition of macOS writes down what is said, in the language of the app. The helper demands recognition on the Mac, so the voice never goes to Apple's servers. If macOS can't recognize the language on the Mac, dictation says so instead: add the language in System Settings → Keyboard → Dictation. Settings → Ferris offers a speech model on the Mac and any provider instead.

Start dictation with the microphone control or **⌘D**. Allow microphone and speech recognition access when macOS asks. Stop when you finish speaking, then review the transcript before sending.

## How recording ends

The [app](../crates/ferripost-app/src/app/dictation.rs) starts one bundled `ferripost-fm` process. The [Swift helper](../native/fm-helper/speech.swift) reports when it is listening. In its `record` mode it returns the recording over a pipe, and in its `dictate` mode Apple writes it down and it returns the text. Live recording stays in memory. The app stops capture after 60 seconds and waits up to 20 seconds for the final response. Locking the app or leaving the view cancels the recording task.

## The speech model

[Parakeet Ultra](https://huggingface.co/moondream/parakeet-ultra) is an option. It knows 25 European languages, German and English among them, and hears by itself which one is spoken. The first dictation with it downloads the model from Hugging Face, about 670 MB, in a fixed version whose SHA-256 is checked. With "Local only" the download waits for a click in Settings → Ferris. Until the model is there, and if it does not start, Apple's recognition writes down. A dictation never moves on to a provider by itself.

The [model](../crates/ferripost-ai/src/speech/model.rs) runs on ONNX Runtime, as the search model does. It loads while the user speaks and makes room again after five minutes. Recordings longer than 15 seconds are cut in a pause. Where the model has no words for two seconds that are as loud as the rest, it hears that stretch a second time: it can leave out a sentence where the language changes.

To measure speed and quality on a Mac, run this. macOS reads sentences aloud, or name a recording of your own at the end:

```sh
cargo run --release -p ferripost-ai --example performance -- dictation
```

## Dictation with a provider

Settings → Ferris can hand dictation to a provider. The helper then gives the recording to the app in memory. The [app](../crates/ferripost-ai/src/dictation.rs) sends it to that provider alone: OpenRouter gets it in a chat with a model that listens, every other server at `/audio/transcriptions`. "Local only" allows only servers on this Mac, and a silent recording goes to nobody.

## Problems

If recording fails, check both privacy permissions in System Settings, the availability of the selected language and the presence of `Contents/Resources/ferripost-fm` inside the bundle. Speech-only builds can support dictation even when Foundation Models is unavailable.
