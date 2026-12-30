//! Which of the user's addresses a mail is answered with.

/// The addresses of a mail that the choice depends on.
#[derive(Clone, Copy, Debug, Default)]
pub struct MailAddresses<'a> {
    pub from: Option<&'a str>,
    pub to: &'a [String],
    pub cc: &'a [String],
}

fn same(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

/// Picks one of `own`, which starts with the address of the account itself.
///
/// The newest mail that names one of them decides: a mail of the user by its
/// sender, any other by its recipients. So an answer goes out as the address
/// that was written to, and a conversation stays with the address it is held
/// under. In one mail, To counts more than Cc, and the account's own address
/// more than the others.
pub fn answering_address<'a>(own: &'a [String], mails: &[MailAddresses<'_>]) -> Option<&'a String> {
    let listed = |list: &[String]| {
        own.iter()
            .find(|own| list.iter().any(|address| same(own, address)))
    };
    let named = mails.iter().rev().find_map(|mail| {
        let sender = mail
            .from
            .and_then(|from| own.iter().find(|o| same(o, from)));
        sender
            .or_else(|| listed(mail.to))
            .or_else(|| listed(mail.cc))
    });
    named.or_else(|| own.first())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(addresses: &[&str]) -> Vec<String> {
        addresses.iter().map(|a| (*a).to_owned()).collect()
    }

    /// Each mail is written as from, To, Cc.
    fn choose(mails: &[(&str, &[&str], &[&str])]) -> String {
        let own = list(&[
            "nils@linden.example",
            "sales@linden.example",
            "info@linden.example",
        ]);
        let lists: Vec<_> = mails
            .iter()
            .map(|(from, to, cc)| (*from, list(to), list(cc)))
            .collect();
        let mails: Vec<_> = lists
            .iter()
            .map(|(from, to, cc)| MailAddresses {
                from: Some(from),
                to,
                cc,
            })
            .collect();
        answering_address(&own, &mails).expect("an address").clone()
    }

    #[test]
    fn an_answer_uses_the_address_that_was_written_to() {
        let (nils, sales) = ("nils@linden.example", "sales@linden.example");
        let tom = "tom@orchard.example";
        assert_eq!(choose(&[]), nils);
        assert_eq!(choose(&[(tom, &["Sales@Linden.example "], &[])]), sales);
        assert_eq!(choose(&[(tom, &[sales], &[nils])]), sales, "To before Cc");
        assert_eq!(choose(&[(tom, &[sales, nils], &[])]), nils, "both in To");
        assert_eq!(choose(&[(tom, &["team@lists.example"], &[sales])]), sales);
        assert_eq!(choose(&[(tom, &["team@lists.example"], &[])]), nils);
    }

    #[test]
    fn a_conversation_stays_with_its_address() {
        let (nils, sales) = ("nils@linden.example", "sales@linden.example");
        let tom = "tom@orchard.example";
        let asked = (tom, &[sales][..], &[][..]);
        // The answer named nobody of us any more.
        assert_eq!(choose(&[asked, (tom, &["ida@linden.example"], &[])]), sales);
        // The user went on under the other address.
        assert_eq!(choose(&[asked, (nils, &[tom], &[])]), nils);
        assert_eq!(choose(&[asked, (sales, &[tom], &[nils])]), sales);
    }

    #[test]
    fn without_addresses_there_is_no_answer() {
        assert_eq!(answering_address(&[], &[MailAddresses::default()]), None);
    }
}
