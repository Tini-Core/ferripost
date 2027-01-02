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
| `oauth` | The organization's own registrations with Google and Microsoft, see below. |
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

Both let only registered apps in. One registration per provider serves mail, calendars and contacts, for private accounts as well as those of companies. Without one, Ferripost says that this copy isn't registered yet, and Gmail can still be added with an app password.

There are two places for the registrations, and both are plain JSON:

| File | Used for |
| --- | --- |
| [`build/oauth-clients.json`](../build/oauth-clients.json), in Git | Ferripost's own registrations, which every normal build gets. |
| `oauth` in `build/org-config.json`, not in Git | The registrations of an organization. They win, for each provider on its own. |

Ferripost's own registrations show the name Ferripost in the browser. A build with its own `productName` or `appId` therefore never gets them and needs its own.

Everybody who has the app can read these values, also Google's "client secret". Google [does not treat it as confidential](https://developers.google.com/identity/protocols/oauth2/native-app) in a desktop app, but expects it in the sign-in.

### Google

In the [Google Cloud console](https://console.cloud.google.com/):

1. Create a project and enable the Gmail API, Google Calendar API, CalDAV API, CardDAV API and People API.
2. Open "Google Auth Platform" and fill in the branding. As the audience, choose "External" for private accounts. "Internal" lets in only the accounts of one Google Workspace, and needs no verification.
3. Under "Data access", add the scopes `https://mail.google.com/`, `https://www.googleapis.com/auth/calendar`, `https://www.googleapis.com/auth/carddav`, `https://www.googleapis.com/auth/directory.readonly`, `openid` and `email`.
4. Under "Clients", create one of the type "Desktop app". Copy its ID to `clientId` and its secret to `clientSecret`.
5. Under "Audience", publish the app, so that its status is "In production". In the status "Testing", only the test users you list can sign in, and [each sign-in ends after seven days](https://support.google.com/cloud/answer/15549945).

Until Google has [verified](https://developers.google.com/identity/protocols/oauth2/production-readiness/restricted-scope-verification) the app, users see a warning that they have to click away ("Advanced"), and only 100 accounts can sign in over the lifetime of the project.

### Microsoft

In the [Entra admin center](https://entra.microsoft.com/), "App registrations". A private Microsoft account needs a [directory of its own](https://learn.microsoft.com/en-us/answers/questions/1663127/question-regarding-notification-about-being-requir) first, for example by signing up for Azure.

1. Register an app for "Accounts in any organizational directory and personal Microsoft accounts".
2. Add the platform "Mobile and desktop applications" with the redirect address `http://localhost`, and allow public client flows. There is no secret.
3. Add the delegated permissions `Calendars.ReadWrite`, `Contacts.Read`, `People.Read`, `offline_access`, `openid`, `email` and `profile` of Microsoft Graph, and `IMAP.AccessAsUser.All` and `SMTP.Send` of Office 365 Exchange Online for mail.
4. Copy the "Application (client) ID" to `clientId`. Some companies let their users sign in only after an administrator approved the app.

Outlook.com keeps IMAP off until the user turns it on under Settings, Mail, Forwarding and IMAP. Ferripost says so when the mailbox stays closed.

### The files

`build/oauth-clients.json` holds the two entries directly:

```json
{
  "google": { "clientId": "…apps.googleusercontent.com", "clientSecret": "…" },
  "microsoft": { "clientId": "00000000-0000-0000-0000-000000000000" }
}
```

In `build/org-config.json`, the same object is the value of `oauth`. An organization file with nothing but `oauth` changes nothing else about the build.

Run `cargo test --locked -p ferripost-core org::` to check validation and policy behavior. Before distributing a custom build, test its profile isolation, support destination, provider selection and send policy with synthetic accounts.
