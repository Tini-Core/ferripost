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
| `oauth` | Register the build with Google and Microsoft, see below. |
| `security` | Define brand domains and trusted domains. |
| `encryption` | Set encryption preferences, key lookup, AI policy and enforcement. |

The [policy implementation](../crates/ferripost-core/src/org.rs) distinguishes a preset from a managed setting. Enabling `enforce` manages only settings with a configured preset. Requiring encryption also implies encryption by default.

```json
{
  "defaults": { "localOnly": true, "language": "en" },
  "encryption": { "requireEncryption": true, "enforce": true }
}
```

## Sign-in with Google and Microsoft

Both let only registered apps in. Without a client ID, Ferripost offers no browser sign-in for mail, calendars or contacts of that provider. One registration serves all of them.

**Google**, in the [Google Cloud console](https://console.cloud.google.com/):

1. Create a project and enable the Gmail API, Google Calendar API, CalDAV API, CardDAV API and People API.
2. Set up the consent screen (Google Auth Platform). "Internal" is enough for one Google Workspace. "External" in the status "Testing" takes only the test users you list, and each sign-in ends after seven days.
3. Add the scopes `https://mail.google.com/`, `https://www.googleapis.com/auth/calendar`, `https://www.googleapis.com/auth/carddav`, `https://www.googleapis.com/auth/directory.readonly`, `openid` and `email`.
4. Create an OAuth client of the type "Desktop app". Copy its ID to `clientId` and its secret to `clientSecret`. Google asks installed apps for this value and does not treat it as a secret, because everybody who has the app has it.

**Microsoft**, in the [Entra admin center](https://entra.microsoft.com/), "App registrations":

1. Register an app for accounts in any organizational directory and personal Microsoft accounts.
2. Add the platform "Mobile and desktop applications" with the redirect address `http://127.0.0.1`. If the form refuses that address, enter it in the manifest. Allow public client flows. There is no secret.
3. Add the delegated permissions `Calendars.ReadWrite`, `Contacts.Read`, `People.Read`, `offline_access`, `openid`, `email` and `profile` of Microsoft Graph, and `IMAP.AccessAsUser.All` and `SMTP.Send` of Office 365 Exchange Online for mail.
4. Copy the "Application (client) ID" to `clientId`. Some companies let their users sign in only after an administrator approved the app.

```json
{
  "oauth": {
    "google": { "clientId": "…apps.googleusercontent.com", "clientSecret": "…" },
    "microsoft": { "clientId": "00000000-0000-0000-0000-000000000000" }
  }
}
```

Run `cargo test --locked -p ferripost-core org::` to check validation and policy behavior. Before distributing a custom build, test its profile isolation, support destination, provider selection and send policy with synthetic accounts.
