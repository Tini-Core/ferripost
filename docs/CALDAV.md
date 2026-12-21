# Calendars and invitations

Add a calendar account in Settings with its HTTPS server URL and account details. Ferripost discovers the principal, calendar home and scheduling endpoints before saving the account. Select the calendars you want to see. Editing requires write access on the server.

## How synchronization works

1. The [account setup code](../crates/ferripost-app/src/app/caldav.rs) validates the server and saves the discovered calendar list.
2. The [calendar worker](../crates/ferripost-app/src/app/background/calendar.rs) runs reminder checks and synchronizes configured accounts. The [sync engine](../crates/ferripost-dav/src/calendar/sync.rs) pushes pending changes, reconciles the calendar list and requests changed objects.
3. Servers that support sync tokens can return incremental changes. Otherwise the client compares ETags and fetches changed resources. An incomplete listing must never authorize bulk deletion.
4. The calendar views read local instances. [Recurrence expansion](../crates/ferripost-dav/src/calendar/recurrence_expand.rs) handles recurring events and exceptions. [VTODO reconciliation](../crates/ferripost-dav/src/vtodo.rs) tracks task changes separately.

## Invitations

The [iTIP handlers](../crates/ferripost-dav/src/itip/) interpret requests, replies and cancellations. Changes from an email require a verified sender domain or explicit confirmation. Check the organizer and the scope of recurring edits before applying them.

## Reproducing a sync issue

Use `cargo test --locked -p ferripost-dav` for loopback server tests, recurrence cases and byte-for-byte iCalendar examples. To exercise a live server, use a disposable calendar. Create a weekly event, move one occurrence from a second client, synchronize, and check that the other occurrences remain in place. Include the server software and time zone in a report. Omit server addresses, guest lists and real event data.
