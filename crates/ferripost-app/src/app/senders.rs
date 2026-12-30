//! Which address of the user a mail goes out as: the choice in the composers,
//! and the address that an answer starts with.

use std::borrow::Cow;

use ferripost_core::{MailAddresses, answering_address, folder_text};
use ferripost_db::repos::{AccountRecord, Recipient, SenderAddress, ThreadMessageDetail};
use gpui::Context;

use crate::composer::AccountSummary;
use crate::shell::Shell;

/// Every address the user may write from, each account's own one first.
pub(crate) fn composer_senders(
    accounts: &[AccountRecord],
    more: &[SenderAddress],
) -> Vec<AccountSummary> {
    let entry = |account: &AccountRecord, email: &str| AccountSummary {
        id: account.id,
        name: account.account_name.clone(),
        email: email.to_owned(),
    };
    let of_account = |account: &AccountRecord| {
        let more = more.iter().filter(|sender| sender.account_id == account.id);
        std::iter::once(entry(account, &account.email))
            .chain(more.map(|sender| entry(account, &sender.email)))
            .collect::<Vec<_>>()
    };
    accounts.iter().flat_map(of_account).collect()
}

pub(crate) fn addresses(recipients: &[Recipient]) -> Vec<String> {
    recipients.iter().map(|r| r.address.clone()).collect()
}

/// The mail of a thread whose account answers it. The last mail may lie in
/// several mailboxes, for example the user's own and a shared one. Then the one
/// the user looks at counts, or else the one it was addressed to.
fn answered<'a>(
    rows: &'a [ThreadMessageDetail],
    shown: Option<i64>,
    senders: &[AccountSummary],
) -> Option<&'a ThreadMessageDetail> {
    let last = rows.last()?;
    let copies = || {
        rows.iter().filter(|row| {
            row.date.is_some()
                && (row.date, &row.from_addr, &row.subject)
                    == (last.date, &last.from_addr, &last.subject)
        })
    };
    let named = |row: &&ThreadMessageDetail| {
        let mut own = senders.iter().filter(|sender| sender.id == row.account_id);
        own.any(|own| {
            let mut to = row.to.iter();
            to.any(|to| to.address.eq_ignore_ascii_case(&own.email))
        })
    };
    copies()
        .find(|row| Some(row.account_id) == shown)
        .or_else(|| copies().find(named))
        .or(Some(last))
}

impl Shell {
    /// The path of a folder as the user reads it. A shared mailbox shows its
    /// folders like any other one, without their place on the server.
    pub(crate) fn path_in_mailbox<'a>(&self, account_id: i64, path: &'a str) -> Cow<'a, str> {
        let account = self.accounts.iter().find(|a| a.id == account_id);
        let root = account.and_then(|account| account.shared_root());
        folder_text(root.and_then(|root| root.relative(path)).unwrap_or(path))
    }

    pub(crate) fn senders(&self) -> Vec<AccountSummary> {
        composer_senders(&self.accounts, &self.sender_addresses)
    }

    pub(crate) fn senders_of(&self, account_id: i64) -> Vec<AccountSummary> {
        let mut senders = self.senders();
        senders.retain(|sender| sender.id == account_id);
        senders
    }

    /// The mail of a thread that is answered or forwarded.
    pub(crate) fn answered_mail<'a>(
        &self,
        rows: &'a [ThreadMessageDetail],
        cx: &Context<Self>,
    ) -> Option<&'a ThreadMessageDetail> {
        let shown = self.inbox_list.read(cx).account_filter.filter;
        let shown = shown.and_then(|id| i64::try_from(id).ok());
        answered(rows, shown, &self.senders())
    }

    /// The address that a thread is answered with. `None` when the account is
    /// gone.
    pub(crate) fn answering_address(
        &self,
        account_id: i64,
        rows: &[ThreadMessageDetail],
    ) -> Option<String> {
        let own: Vec<String> = self
            .senders_of(account_id)
            .into_iter()
            .map(|sender| sender.email)
            .collect();
        let people: Vec<_> = rows
            .iter()
            .filter(|row| row.account_id == account_id)
            .map(|row| (&row.from_addr, addresses(&row.to), addresses(&row.cc)))
            .collect();
        let mails: Vec<_> = people
            .iter()
            .map(|(from, to, cc)| MailAddresses {
                from: from.as_deref(),
                to,
                cc,
            })
            .collect();
        answering_address(&own, &mails).cloned()
    }
}
