<p align="center">
  <img src="build/icon.png" width="128" height="128" alt="Ferris peeking out of an envelope">
</p>

<h1 align="center">Ferripost</h1>
<p align="center">Local-first email and calendar for macOS, built with Rust and GPUI.</p>

Ferripost puts your inbox, calendar and follow-ups in one window. Turn a request into a task, check your week alongside a reply, or ask Ferris to find an earlier conversation. You review drafts and decide what to send.

![Ferripost inbox showing a print proof, a suggested task and today's agenda, all from synthetic data](docs/images/inbox.png)

## Install

Download [Ferripost.dmg](https://github.com/Tini-Core/ferripost/releases/latest/download/Ferripost.dmg) for Macs with an Apple chip and macOS 14 or later. macOS warns before the first start because Ferripost isn't registered with Apple. The [installation guide](docs/INSTALL.md) shows how to open it anyway.

Ferripost is under development. Start with a test account.

## Try it without an account

The preview uses a temporary profile, an in-memory vault and fictional accounts. You can try it before connecting a mailbox.

This needs the source code. On an Apple Silicon Mac, install the Xcode Command Line Tools and [rustup](https://rustup.rs). rustup installs the right Rust version by itself, it is set in [rust-toolchain.toml](rust-toolchain.toml). The app bundle targets macOS 14 or later. The helper for speech and Apple's on-device model needs the macOS 26 SDK or newer, which comes with the Command Line Tools. Xcode isn't needed.

```sh
git clone https://github.com/Tini-Core/ferripost.git
cd ferripost
cargo run --locked -p ferripost-app --example visual-review -- inbox
```

Replace `inbox` with `calendar`, `compose`, `ferris`, `settings` or `onboarding` to open another scene. The sample servers use reserved domains, so a sync attempt can show an error.

## Connect a mailbox

Run `cargo run --locked -p ferripost-app` to open the regular app. Start with a test account. The regular app connects to real services and saves changes.

- **Mail** uses IMAP and SMTP. Search combines full-text matches, sender names and optional local embeddings. The embedding model, about 300 MB, is downloaded from Hugging Face once and runs on your Mac. The reader blocks remote images by default.
- **Calendar** supports [CalDAV](docs/CALDAV.md), invitations and recurring events. [CardDAV contacts](docs/CARDDAV.md) provide recipient suggestions.
- **Ferris** defaults to a local Ollama profile at `http://127.0.0.1:11434/v1`. Start Ollama with a model installed to try local assistance. Without a local server, Apple's on-device model sorts new mail where it is available. You can turn AI off or configure a provider in Settings. Cloud providers receive the content used for their requests.
- **Dictation** (`⌘D`) uses the speech recognition of macOS, on your Mac only. Settings also offers Parakeet Ultra, a speech model for 25 European languages that is downloaded once from Hugging Face (about 670 MB), or a provider.
- **Storage** uses SQLCipher for the local database and macOS Keychain for secrets. The app also supports OpenPGP, S/MIME and an optional app lock.

Press `?` for shortcuts, `⌘K` for search and commands, or `⌘B` to toggle the sidebar. `⌘W` closes the window while mail keeps arriving, and `⌘Q` quits. The interface is available in English and German.

## Development

The [workspace guide](crates/ARCHITECTURE.md) maps the ten crates and describes storage, runtime and UI responsibilities. The [macOS CI workflow](.github/workflows/ci.yml) checks formatting, lints, tests and the build on every pull request. S/MIME tests generate disposable fixtures using Homebrew OpenSSL with the legacy provider.

```sh
brew install openssl
export PATH="$(brew --prefix openssl)/bin:$PATH"
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

Run `scripts/build-rust-mac.sh` to create `target/bundle/Ferripost.app`. It signs the app with a Developer ID or Apple Development certificate if your Keychain has one. Without it, macOS takes every build for a new app and asks for the password of your Mac before Ferripost can use its Keychain entry. Debug and release builds use separate profiles under `~/Library/Application Support/`, named `ferripost` and `ferripost-prod` respectively.

## Guides

- [Installation and updates](docs/INSTALL.md) and [releasing a version](docs/RELEASE.md)
- [Organization configuration](docs/ORG-CONFIG.md) and [example settings](build/org-config.example.json)
- [On-device dictation](docs/DICTATION.md) and [decision models](docs/DECISIONS.md)
- [Diagnostics and bug reports](docs/DIAGNOSTICS.md) and [UI writing guide](docs/GLOSSARY.md)
- Models that Ferripost downloads: [multilingual-e5-base](https://huggingface.co/Xenova/multilingual-e5-base) and [Parakeet Ultra](https://huggingface.co/moondream/parakeet-ultra) by Moondream, based on [Parakeet TDT 0.6B v3](https://huggingface.co/nvidia/parakeet-tdt-0.6b-v3) by NVIDIA ([CC BY 4.0](https://creativecommons.org/licenses/by/4.0/)), in the [sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx) export
- [Changelog](CHANGELOG.md) and [MIT license](LICENSE)

Use [GitHub Issues](https://github.com/Tini-Core/ferripost/issues) for reproducible bugs. Share synthetic examples only. Keep real messages, identifying details and credentials out of reports.
