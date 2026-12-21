# Decision models

Ferris can ask a local model for a category, a probability or a score. A typical question is whether a message expects a reply. The result can guide sorting or a rule. Drafting a reply is a separate operation.

## Request path

The [System One client](../crates/ferripost-ai/src/providers/systemone.rs) accepts named questions and shared text. It limits a request to 64 questions, 40 KiB of input text and 60 KiB of serialized JSON. It shortens text at UTF-8 boundaries and records whether the request was truncated.

The [triage adapters](../crates/ferripost-ai/src/triage/models.rs) separate classification from optional text generation. The [rule engine](../crates/ferripost-ai/src/rules.rs) checks deterministic conditions first, then asks about eligible AI conditions. Invalid rules remain inactive.

## Testing

Run `cargo test --locked -p ferripost-ai` for adapter, policy, cancellation and loopback tests. Use fictional messages when evaluating a model. Include ambiguous cases, such as a question quoted from a previous message, and compare the selected category and follow-up decision with the expected results.
