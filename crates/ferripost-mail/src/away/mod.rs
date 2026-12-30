//! Out-of-office replies that the mail server sends, also while this computer
//! is off.
//!
//! The server runs one filter script of the user. Ferripost never changes it:
//! it adds a script of its own that answers and then runs the other one, and
//! makes that the active one. Turning the reply off makes the script from before
//! active again. A script on the server also holds the reply, so other
//! computers see it too.

mod client;
mod script;
#[cfg(test)]
mod tests;

use chrono::{NaiveDate, TimeZone};
use ferripost_core::AppError;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

pub use client::SIEVE_PORT;
use client::{ScriptEntry, SieveSession};
pub use script::Clash;
use script::{AwayScript, look_into};

use crate::imap::WireImapConfig;

/// The name of Ferripost's script on the server.
pub const SCRIPT_NAME: &str = "ferripost-out-of-office";
/// Scripts that are read to find a clash. Servers allow a few nested ones.
const MAX_SCRIPTS_READ: usize = 20;

/// The reply, sent from the start of the first day to the end of the last.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AwayReply {
    pub first_day: NaiveDate,
    pub last_day: NaiveDate,
    pub subject: String,
    pub text: String,
}

/// What the server does at the moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwayState {
    /// The reply that is switched on, or the last one there was.
    pub reply: Option<AwayReply>,
    pub on: bool,
    /// The script with the user's other rules.
    pub rules: Option<String>,
    /// Why these rules don't go together with a reply.
    pub clash: Option<Clash>,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum AwayError {
    /// Nobody answers at the port for filter rules.
    #[error("no answer at the port for filter rules")]
    NoAnswer,
    /// The server lacks something the reply needs.
    #[error("the server offers no out-of-office replies")]
    NotOffered,
    #[error("the server refused the sign-in for filter rules")]
    SignIn,
    #[error("the user's rules don't go together with a reply")]
    Clash(Clash),
    /// The server said no. It keeps what it had.
    #[error("the server refused the change")]
    Refused,
    /// The connection failed on the way, so a change may or may not be done.
    #[error("the connection for filter rules failed")]
    Connection(AppError),
}

struct Found {
    state: AwayState,
    /// Something else stands under the name of Ferripost's script.
    foreign: bool,
}

async fn find(session: &mut SieveSession<'_>) -> Result<Found, AwayError> {
    let scripts = session.list().await?;
    let active = scripts.iter().find(|script| script.active);
    let on = active.is_some_and(|script| script.name == SCRIPT_NAME);
    let mut foreign = false;
    let mut own = None;
    if scripts.iter().any(|script| script.name == SCRIPT_NAME) {
        own = AwayScript::parse(&session.get(SCRIPT_NAME).await?);
        foreign = own.is_none();
    }
    let rules = if on {
        let rules = own.as_ref().and_then(|own| own.rules.clone());
        rules.filter(|name| scripts.iter().any(|script| script.name == *name))
    } else {
        active.map(|script| script.name.clone())
    };
    let clash = match &rules {
        Some(rules) => find_clash(session, &scripts, rules).await?,
        None => None,
    };
    let state = AwayState {
        reply: own.map(|own| own.reply),
        on,
        rules,
        clash,
    };
    Ok(Found { state, foreign })
}

/// Looks through a script and those it runs.
async fn find_clash(
    session: &mut SieveSession<'_>,
    scripts: &[ScriptEntry],
    first: &str,
) -> Result<Option<Clash>, AwayError> {
    let mut names = vec![first.to_owned()];
    let mut read = 0;
    while let Some(name) = names.get(read).cloned() {
        read += 1;
        if read > MAX_SCRIPTS_READ {
            break;
        }
        let (clash, included) = look_into(&session.get(&name).await?);
        if clash.is_some() {
            return Ok(clash);
        }
        for name in included {
            if !names.contains(&name) && scripts.iter().any(|script| script.name == name) {
                names.push(name);
            }
        }
    }
    Ok(None)
}

/// Asks the server for the reply. `config` is that of the IMAP server with the
/// port for filter rules, see [`SIEVE_PORT`].
pub async fn read(
    config: &WireImapConfig,
    cancel: &CancellationToken,
) -> Result<AwayState, AwayError> {
    let mut session = SieveSession::connect(config, cancel).await?;
    check_extensions(&session)?;
    let found = find(&mut session).await?;
    session.close().await;
    Ok(found.state)
}

fn check_extensions(session: &SieveSession<'_>) -> Result<(), AwayError> {
    let needed = ["vacation", "date", "relational"];
    if needed.iter().all(|extension| session.knows(extension)) {
        Ok(())
    } else {
        Err(AwayError::NotOffered)
    }
}

/// Switches the reply on, or changes it. `addresses` are those of the account,
/// and the days are those of `zone`.
pub async fn turn_on<Z: TimeZone>(
    config: &WireImapConfig,
    reply: &AwayReply,
    addresses: &[String],
    zone: &Z,
    cancel: &CancellationToken,
) -> Result<AwayState, AwayError> {
    if reply.last_day < reply.first_day || reply.text.trim().is_empty() {
        return Err(AwayError::Connection(AppError::InvalidInput));
    }
    let mut session = SieveSession::connect(config, cancel).await?;
    check_extensions(&session)?;
    let Found { state, foreign } = find(&mut session).await?;
    if foreign {
        return Err(AwayError::Refused);
    }
    if let Some(clash) = state.clash {
        return Err(AwayError::Clash(clash));
    }
    if state.rules.is_some() && !session.knows("include") {
        return Err(AwayError::NotOffered);
    }
    let script = AwayScript {
        reply: reply.clone(),
        rules: state.rules,
    };
    let text = script
        .render(addresses, zone)
        .map_err(|_| AwayError::Connection(AppError::InvalidInput))?;
    session.put(SCRIPT_NAME, &text).await?;
    if !state.on {
        session.activate(Some(SCRIPT_NAME)).await?;
    }
    // What counts is what the server says now.
    confirm(session, |state| {
        state.on && state.reply.as_ref() == Some(reply) && state.rules == script.rules
    })
    .await
}

/// Switches the reply off and the script from before on again. The reply stays
/// on the server for the next time.
pub async fn turn_off(
    config: &WireImapConfig,
    cancel: &CancellationToken,
) -> Result<AwayState, AwayError> {
    let mut session = SieveSession::connect(config, cancel).await?;
    let Found { state, foreign } = find(&mut session).await?;
    if foreign && state.on {
        // Nobody knows which script ran before.
        return Err(AwayError::Refused);
    }
    if state.on {
        session.activate(state.rules.as_deref()).await?;
    }
    confirm(session, |after| !after.on && after.rules == state.rules).await
}

async fn confirm(
    mut session: SieveSession<'_>,
    expected: impl Fn(&AwayState) -> bool,
) -> Result<AwayState, AwayError> {
    let found = find(&mut session).await?;
    session.close().await;
    if expected(&found.state) {
        Ok(found.state)
    } else {
        Err(AwayError::Connection(AppError::Unavailable))
    }
}
