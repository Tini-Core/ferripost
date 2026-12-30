//! Finds recipients that a mail is probably not meant for: a mistyped address,
//! or somebody who does not belong with the others.
//!
//! A warning that comes often is clicked away, so these rules only pick
//! candidates. The caller drops everybody who was on a mail with the others
//! before.

use std::collections::BTreeMap;

use crate::{ORG_CONFIG, domain_skeleton, freemail_domains, is_freemail, registrable_domain};

/// Shorter names differ by one letter all the time.
const SHORTEST_NAME: usize = 5;

/// Somebody the mail is probably not meant for.
#[derive(Clone, Eq, PartialEq)]
pub enum UnusualRecipient {
    /// A new address that is almost the same as `known`.
    LooksLike { address: String, known: String },
    /// These people were never on a mail with those of `company`.
    NewTogether {
        addresses: Vec<String>,
        company: String,
    },
    /// Only people of the own company were in this conversation so far.
    LeavesCompany {
        addresses: Vec<String>,
        company: String,
    },
}

impl UnusualRecipient {
    pub fn addresses(&self) -> &[String] {
        match self {
            Self::LooksLike { address, .. } => std::slice::from_ref(address),
            Self::NewTogether { addresses, .. } | Self::LeavesCompany { addresses, .. } => {
                addresses
            }
        }
    }
}

/// Addresses are message content and must never appear in diagnostics.
impl std::fmt::Debug for UnusualRecipient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let kind = match self {
            Self::LooksLike { .. } => "LooksLike",
            Self::NewTogether { .. } => "NewTogether",
            Self::LeavesCompany { .. } => "LeavesCompany",
        };
        write!(f, "{kind}(<{} recipients>)", self.addresses().len())
    }
}

/// Who a mail comes from and goes to. All addresses are lowercase.
#[derive(Clone, Default)]
pub struct MailPeople {
    pub sender: String,
    /// The addresses of all accounts, the sender included.
    pub own: Vec<String>,
    pub recipients: Vec<String>,
    /// Everybody in the conversation that is answered or forwarded.
    pub conversation: Vec<String>,
}

fn split(address: &str) -> Option<(&str, &str)> {
    address.rsplit_once('@')
}

/// The domain a company registered, without `mail.` and the like.
fn site(address: &str) -> String {
    let host = split(address).map_or("", |(_, host)| host);
    registrable_domain(host).unwrap_or_else(|| host.to_owned())
}

/// The company behind an address, or `None` for a free mail provider.
pub fn company_of(address: &str) -> Option<String> {
    let site = site(address);
    (!site.is_empty() && !is_freemail(&site)).then_some(site)
}

fn name_of(site: &str) -> &str {
    site.split_once('.').map_or(site, |(name, _)| name)
}

/// `linden.de` and `linden.com` belong together.
pub fn is_same_company(a: &str, b: &str) -> bool {
    a == b || name_of(a) == name_of(b)
}

impl MailPeople {
    fn own_company(&self) -> Option<String> {
        company_of(&self.sender)
    }

    /// Whether somebody works where the sender works.
    fn is_colleague(&self, address: &str, company: &str) -> bool {
        company_of(address).is_some_and(|theirs| {
            let trusted = ORG_CONFIG.security.iter();
            let own = self.own.iter().filter_map(|own| company_of(own));
            is_same_company(&theirs, company)
                || own.into_iter().any(|own| is_same_company(&theirs, &own))
                || trusted
                    .flat_map(|security| &security.trusted_domains)
                    .any(|domain| *domain == theirs)
        })
    }

    fn others<'a>(&'a self, addresses: &'a [String]) -> Vec<&'a String> {
        let mut others: Vec<_> = addresses
            .iter()
            .filter(|address| !self.own.contains(address))
            .collect();
        others.sort();
        others.dedup();
        others
    }

    /// Recipients that do not fit the others. At most one finding, because one
    /// mail has one circle of people.
    pub fn out_of_place(&self) -> Option<UnusualRecipient> {
        let recipients = self.others(&self.recipients);
        let conversation = self.others(&self.conversation);
        let mut all = [recipients.clone(), conversation.clone()].concat();
        all.sort();
        all.dedup();
        let own = self.own_company();
        let (colleagues, outside): (Vec<&String>, Vec<&String>) =
            all.into_iter().partition(|address| {
                own.as_deref()
                    .is_some_and(|own| self.is_colleague(address, own))
            });
        let new = |people: &[&String]| {
            !people.is_empty() && !people.iter().any(|person| conversation.contains(person))
        };
        let names = |people: &[&String]| people.iter().map(|p| (*p).clone()).collect::<Vec<_>>();

        if let Some(company) = own.filter(|_| new(&outside)) {
            let addresses = names(&outside);
            if !conversation.is_empty() {
                // Nobody outside is in the conversation yet.
                return Some(UnusualRecipient::LeavesCompany { addresses, company });
            }
            if outside.len() < colleagues.len() {
                return Some(UnusualRecipient::NewTogether { addresses, company });
            }
        }

        // Several people of one customer, and somebody from elsewhere.
        let mut companies: BTreeMap<String, usize> = BTreeMap::new();
        for company in outside.iter().filter_map(|address| company_of(address)) {
            *companies.entry(company).or_default() += 1;
        }
        let (company, size) = companies.into_iter().max_by_key(|(_, size)| *size)?;
        let elsewhere: Vec<&String> = outside
            .into_iter()
            .filter(|address| {
                company_of(address).is_none_or(|theirs| !is_same_company(&theirs, &company))
            })
            .collect();
        (size >= 2 && elsewhere.len() < size && new(&elsewhere)).then(|| {
            UnusualRecipient::NewTogether {
                addresses: names(&elsewhere),
                company,
            }
        })
    }
}

/// Whether one letter was left out, added, replaced or swapped with the next.
/// Equal texts are no slip.
fn is_one_slip(a: &str, b: &str) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    let start = short.iter().zip(&long).take_while(|(a, b)| a == b).count();
    match long.len() - short.len() {
        0 if start == short.len() => false,
        0 => {
            let swapped = long.get(start) == short.get(start + 1)
                && long.get(start + 1) == short.get(start)
                && start + 1 < short.len();
            short[start + 1..] == long[start + 1..]
                || (swapped && short[start + 2..] == long[start + 2..])
        }
        1 => short[start..] == long[start + 1..],
        _ => false,
    }
}

/// `lena.vgot` for `lena.vogt`, but not `a.vogt` for `b.vogt` or `team2` for
/// `team1`: such people exist side by side.
fn is_mistyped_name(name: &str, known: &str) -> bool {
    let words = |name: &str| -> Vec<String> {
        name.split(|c: char| !c.is_alphanumeric())
            .map(str::to_owned)
            .collect()
    };
    let digits = |name: &str| -> String { name.chars().filter(char::is_ascii_digit).collect() };
    let (new, old) = (words(name), words(known));
    if digits(name) != digits(known) || new.len() != old.len() {
        return false;
    }
    let mut changed = new.iter().zip(&old).filter(|(a, b)| a != b);
    match (changed.next(), changed.next()) {
        (Some((a, b)), None) => {
            a.chars().count().min(b.chars().count()) + 1 >= SHORTEST_NAME
                && a.chars().next() == b.chars().next()
                && is_one_slip(a, b)
        }
        _ => false,
    }
}

fn is_mistyped_site(site: &str, known: &str) -> bool {
    name_of(known).chars().count() >= SHORTEST_NAME && is_one_slip(site, known)
}

/// What a new address was probably meant to be. `written` are the addresses
/// the user wrote to before. `seen` means that mail with the new address
/// exists, so it is no slip of the hand, but it can still be a trick.
pub fn looks_like(address: &str, written: &[String], own: &[String], seen: bool) -> Option<String> {
    let (name, _) = split(address)?;
    let new_site = site(address);
    let known = || written.iter().chain(own);
    let known_site = known().any(|known| site(known) == new_site) || is_freemail(&new_site);
    if known_site {
        let mistyped = |known: &&String| {
            split(known).is_some_and(|(theirs, _)| {
                site(known) == new_site && is_mistyped_name(name, theirs)
            })
        };
        return written
            .iter()
            .filter(|_| !seen)
            .find(mistyped)
            .map(ToOwned::to_owned);
    }
    // The same person at the same name with another ending.
    let same_person = |known: &&String| {
        let theirs = site(known);
        split(known).is_some_and(|(theirs, _)| theirs == name)
            && name_of(&theirs) == name_of(&new_site)
    };
    if !seen && let Some(known) = written.iter().find(same_person) {
        return Some(known.clone());
    }
    let shape = domain_skeleton(&new_site);
    known()
        .map(|known| site(known))
        .chain(freemail_domains().map(str::to_owned))
        .find(|known| {
            domain_skeleton(known) == shape || (!seen && is_mistyped_site(&new_site, known))
        })
        .map(|known| format!("{name}@{known}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: &str = "clara@linden.example";

    fn list(addresses: &[&str]) -> Vec<String> {
        addresses.iter().map(|a| (*a).to_owned()).collect()
    }

    fn mail(sender: &str, recipients: &[&str], conversation: &[&str]) -> Option<String> {
        let people = MailPeople {
            sender: sender.to_owned(),
            own: list(&[ME, "clara@gmail.com"]),
            recipients: list(recipients),
            conversation: list(conversation),
        };
        people.out_of_place().map(|found| match found {
            UnusualRecipient::NewTogether { addresses, company } => {
                format!("new: {} / {company}", addresses.join(" "))
            }
            UnusualRecipient::LeavesCompany { addresses, company } => {
                format!("leaves: {} / {company}", addresses.join(" "))
            }
            UnusualRecipient::LooksLike { .. } => "never".to_owned(),
        })
    }

    #[test]
    fn everyday_mail_has_nobody_out_of_place() {
        for recipients in [
            &["tom@orchard.example"][..],
            // A colleague in copy of a mail to a customer.
            &["tom@orchard.example", "ben@linden.example"],
            &["tom@orchard.example", "ida@orchard.example"],
            &["tom@orchard.example", "ida@fieldnotes.example"],
            &["ben@linden.example", "ida@linden.example"],
            &["ben@linden.example", "ida@mail.linden.example", ME],
            // The branch abroad.
            &["ben@linden.example", "ida@linden.example", "tom@linden.fr"],
            // Friends have nothing in common but their provider.
            &["a@gmx.de", "b@gmx.de", "c@web.de"],
        ] {
            assert_eq!(mail(ME, recipients, &[]), None, "{recipients:?}");
        }
        assert_eq!(mail(ME, &[], &[]), None);
    }

    #[test]
    fn somebody_from_outside_stands_out_among_colleagues() {
        let team = ["ben@linden.example", "ida@linden.example"];
        let found = Some("new: tom@orchard.example / linden.example".to_owned());
        assert_eq!(
            mail(ME, &[team[0], team[1], "tom@orchard.example"], &[]),
            found
        );
        assert_eq!(
            mail(ME, &[team[0], team[1], "ben@gmx.de"], &[]).as_deref(),
            Some("new: ben@gmx.de / linden.example")
        );
        // Half of them are from outside: that is a meeting of two companies.
        let two = ["tom@orchard.example", "ada@orchard.example"];
        assert_eq!(mail(ME, &[team[0], team[1], two[0], two[1]], &[]), None);
        // Written from a private account.
        let private = "clara@gmail.com";
        assert_eq!(
            mail(private, &[team[0], team[1], "tom@orchard.example"], &[]),
            found
        );
    }

    #[test]
    fn another_customer_stands_out_among_people_of_one() {
        let one = ["tom@orchard.example", "ada@orchard.example"];
        let found = Some("new: kim@northwind.example / orchard.example".to_owned());
        let other = "kim@northwind.example";
        assert_eq!(mail(ME, &[one[0], one[1], other], &[]), found);
        assert_eq!(
            mail(ME, &[one[0], one[1], other, "ben@linden.example"], &[]),
            found,
            "a colleague belongs to every mail"
        );
        assert_eq!(mail(ME, &[one[0], other], &[one[1], one[0], ME]), found);
        // The other customer was in the conversation from the start.
        assert_eq!(mail(ME, &[one[0], one[1], other], &[other, ME]), None);
    }

    #[test]
    fn a_conversation_leaves_the_company_once() {
        let inside = ["ben@linden.example", ME];
        assert_eq!(
            mail(ME, &["tom@orchard.example"], &inside).as_deref(),
            Some("leaves: tom@orchard.example / linden.example")
        );
        assert_eq!(mail(ME, &["ida@linden.example"], &inside), None);
        let outside = ["ben@linden.example", "tom@orchard.example", ME];
        assert_eq!(mail(ME, &["ada@orchard.example"], &outside), None);
        // Mail that only the user got belongs to nobody else.
        assert_eq!(mail(ME, &["tom@orchard.example"], &[ME]), None);
    }

    fn meant(address: &str) -> Option<String> {
        let written = list(&[
            "lena.vogt@orchard.example",
            "team1@orchard.example",
            "a.schmidt@orchard.example",
            "print@fieldnotes.example",
            "jo@abc.example",
        ]);
        looks_like(address, &written, &list(&[ME]), false)
    }

    #[test]
    fn a_slip_of_the_hand_is_found() {
        let lena = Some("lena.vogt@orchard.example".to_owned());
        for slip in ["lena.vgot", "lena.vogtt", "lena.vogd"] {
            assert_eq!(meant(&format!("{slip}@orchard.example")), lena, "{slip}");
        }
        for slip in ["orchrad.example", "orchad.example", "orchard.exampl"] {
            assert_eq!(meant(&format!("lena.vogt@{slip}")), lena, "{slip}");
        }
        assert_eq!(meant("lena.vogt@orchard.fr"), lena);
        assert_eq!(meant("max@gmial.com").as_deref(), Some("max@gmail.com"));
        assert_eq!(
            meant("ben@lindne.example").as_deref(),
            Some("ben@linden.example")
        );
    }

    #[test]
    fn people_who_exist_side_by_side_are_no_slip() {
        for address in [
            "b.schmidt@orchard.example",
            "team2@orchard.example",
            "lena.voss@orchard.example",
            "tina.vogt@orchard.example",
            "ida@orchard.example",
            "ida@orchard.fr",
            "jo@abd.example",
            "max@gmx.net",
            "max@email.com",
            "somebody@northwind.example",
        ] {
            assert_eq!(meant(address), None, "{address}");
        }
    }

    #[test]
    fn who_wrote_before_is_only_suspicious_with_lookalike_letters() {
        let written = list(&["lena@modern.example"]);
        let check = |address| looks_like(address, &written, &[], true);
        assert_eq!(
            check("lena@modem.example").as_deref(),
            Some("lena@modern.example")
        );
        assert_eq!(check("lena@modern.fr"), None);
        assert_eq!(check("lena@moderm.example"), None);
    }

    #[test]
    fn one_slip_is_exactly_one() {
        for (a, b, one) in [
            ("ab", "ba", true),
            ("ab", "abc", true),
            ("abc", "bc", true),
            ("abcd", "abxd", true),
            ("abcd", "abdc", true),
            ("abcd", "badc", false),
            ("abcd", "axxd", false),
            ("abc", "abc", false),
            ("", "a", true),
            ("", "", false),
            ("ab", "abcd", false),
        ] {
            assert_eq!(is_one_slip(a, b), one, "{a} {b}");
            assert_eq!(is_one_slip(b, a), one, "{b} {a}");
        }
    }

    #[test]
    fn debug_names_nobody() {
        let found = UnusualRecipient::LooksLike {
            address: "lena@orchrad.example".to_owned(),
            known: "lena@orchard.example".to_owned(),
        };
        assert_eq!(format!("{found:?}"), "LooksLike(<1 recipients>)");
    }
}
