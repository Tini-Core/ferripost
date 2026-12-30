# Contacts and recipient suggestions

Contact settings belong to a calendar account. In Settings, choose the account, enable contact sync and select the address books you want to use. Contacts are read-only in Ferripost. Edit the source address book to change a card.

The [contacts module](../crates/ferripost-dav/src/contacts.rs) parses vCards, stores normalized addresses and looks up suggestions in the local database. It unfolds wrapped lines, handles quoted-printable text, and drops photo, logo, sound and key properties before storage. The parser limits individual cards to 64 KiB.

Google and Microsoft accounts work the same way. Beside the personal contacts they bring the directory of a Google Workspace and, from Microsoft, the colleagues you work with most.

If an address is missing, check that the book is enabled and that the card has a usable email address. A display name alone cannot supply a recipient. For a parser issue, reproduce with a fictional card.

```text
BEGIN:VCARD
VERSION:4.0
FN:Studio Desk
EMAIL;TYPE=work:desk@example.org
END:VCARD
```

Run `cargo test --locked -p ferripost-dav contacts` to exercise the parser and lookup tests.
