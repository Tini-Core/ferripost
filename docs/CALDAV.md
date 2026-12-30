# Calendars and invitations

Add a calendar account in Settings with its HTTPS server URL and account details. Ferripost discovers the principal, calendar home and scheduling endpoints before saving the account. Select the calendars you want to see. Editing requires write access on the server.

## How synchronization works

1. The [account setup code](../crates/ferripost-app/src/app/caldav.rs) validates the server and saves the discovered calendar list.
2. The [calendar worker](../crates/ferripost-app/src/app/background/calendar.rs) runs reminder checks and synchronizes configured accounts. The [sync engine](../crates/ferripost-dav/src/calendar/sync.rs) pushes pending changes, reconciles the calendar list and requests changed objects.
3. Servers that support sync tokens can return incremental changes. Otherwise the client compares ETags and fetches changed resources. An incomplete listing must never authorize bulk deletion.
4. The calendar views read local instances. [Recurrence expansion](../crates/ferripost-dav/src/calendar/recurrence_expand.rs) handles recurring events and exceptions. [VTODO reconciliation](../crates/ferripost-dav/src/vtodo.rs) tracks task changes separately.

## Google and Microsoft 365

These accounts sign in through the browser. The build has to be [registered with the provider](ORG-CONFIG.md#sign-in-with-google-and-microsoft). The sign-in is separate from the one for mail, asks only for calendars and contacts, and keeps its refresh token in the vault. [`calendar_login.rs`](../crates/ferripost-app/src/app/calendar_login.rs) connects accounts, and [`calendar_access.rs`](../crates/ferripost-app/src/app/calendar_access.rs) opens them for every later request.

- **Google** speaks CalDAV and CardDAV, so its calendars run through the same code as those of any other server. [`google.rs`](../crates/ferripost-dav/src/google.rs) adds free times and the directory of a Google Workspace. Google lists shared calendars for CalDAV only when they are ticked at <https://calendar.google.com/calendar/syncselect>.
- **Microsoft** has no CalDAV. [`microsoft/`](../crates/ferripost-dav/src/microsoft/) translates between Microsoft Graph and iCalendar behind the trait `CalendarServer`, so the local calendar, the queue of changes and the handling of conflicts are the same. A change sends only the fields that differ. What Outlook can't store is refused and shown, never dropped silently.

Both send invitations and updates to guests themselves, so Ferripost never mails them on top. When a sign-in ends, waiting changes stay and go out after the next one.

## Invitations

The [iTIP handlers](../crates/ferripost-dav/src/itip/) interpret requests, replies and cancellations. Changes from an email require a verified sender domain or explicit confirmation. Check the organizer and the scope of recurring edits before applying them.

## Reproducing a sync issue

Use `cargo test --locked -p ferripost-dav` for loopback server tests, recurrence cases and byte-for-byte iCalendar examples. To exercise a live server, use a disposable calendar. Create a weekly event, move one occurrence from a second client, synchronize, and check that the other occurrences remain in place. Include the server software and time zone in a report. Omit server addresses, guest lists and real event data.
