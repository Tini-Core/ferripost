# Organization builds

The [core build script](../crates/ferripost-core/build.rs) embeds public organization settings in the binary. Anyone with the binary can read them. Keep credentials, private endpoints, real account details and tokens out of these files.

## Validate a sample build

From the repository root, run the following command to select the [example configuration](../build/org-config.example.json) for one build.

```sh
FERRIPOST_ORG_CONFIG=build/org-config.example.json cargo check --locked -p ferripost-core
```

The example uses fictional endpoints. For a persistent local build, copy the example to the ignored path `build/org-config.json`. An explicit `FERRIPOST_ORG_CONFIG` path takes precedence and may be absolute or relative to the repository root. Without either input the build uses default values.

## Configuration reference

The [schema and validation rules](../crates/ferripost-core/src/org_schema.rs) define the supported fields. Unknown fields fail the build.

| Field | Purpose |
| --- | --- |
| `productName`, `appId`, `executableName` | Identify the build and derive the packaged profile directory. The macOS packaging script separately sets the bundle name and identifier. |
| `links`, `updates` | Provide HTTPS homepage and support links, and describe a GitHub repository, feed URL or disabled source. The report dialog prefers a support link to a GitHub issue. The built-in release checker uses the Ferripost repository. |
| `defaults` | Specify local-only mode, AI for new accounts, remote image behavior and language. |
| `aiProfiles` | List named providers with unique IDs, base URLs, API styles and task assignments. Use HTTPS for remote providers. |
| `oauth` | Supply public Google and Microsoft OAuth client IDs only. |
| `security` | Define brand domains and trusted domains. |
| `encryption` | Set encryption preferences, key lookup, AI policy and enforcement. |

The [policy implementation](../crates/ferripost-core/src/org.rs) distinguishes a preset from a managed setting. Enabling `enforce` manages only settings with a configured preset. Requiring encryption also implies encryption by default.

```json
{
  "defaults": { "localOnly": true, "language": "en" },
  "encryption": { "requireEncryption": true, "enforce": true }
}
```

Run `cargo test --locked -p ferripost-core org::` to check validation and policy behavior. Before distributing a custom build, test its profile isolation, support destination, provider selection and send policy with synthetic accounts.
