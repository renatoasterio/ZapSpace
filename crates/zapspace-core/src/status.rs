//! Who sees a status this account publishes.
//!
//! WhatsApp does not work this out on the server: the device that publishes names every
//! person the status is for. They are the phone's address book, cut by the rule the user
//! set on the phone ("my contacts", "only these", "all but these"). When in doubt nobody
//! is added: a status seen by somebody it was hidden from cannot be taken back.

use std::collections::{HashMap, HashSet};

use zapspace_model::{ContactInfo, Jid};
use zapspace_wa::StatusAudience;

/// The rule a status is published under, for the user to see before they publish.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusRule {
    /// Everybody in the address book.
    Contacts,
    /// The phone has not told this device its rule: the address book, which is what
    /// WhatsApp starts every account with.
    AssumedContacts,
    /// Only the people chosen on the phone.
    Only,
    /// The address book without the people left out on the phone.
    Except,
    /// A rule this program cannot follow: nothing can be published.
    Unsupported,
}

/// Who would see a status published now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StatusReach {
    pub rule: StatusRule,
    pub people: usize,
}

const PHONE_SERVER: &str = "@s.whatsapp.net";

/// The number of a person, when it is known: what tells that two addresses are one person.
fn number(contact: &ContactInfo) -> Option<&str> {
    match contact.jid.as_str().strip_suffix(PHONE_SERVER) {
        Some(user) => Some(user),
        None => contact.phone.as_deref().filter(|phone| !phone.is_empty()),
    }
}

/// Whether a list from the phone names this person, under any address.
fn listed(list: &HashSet<&str>, contact: &ContactInfo) -> bool {
    list.contains(contact.jid.as_str())
        || number(contact).is_some_and(|number| list.contains(format!("{number}{PHONE_SERVER}").as_str()))
}

/// The rule, and the people of `book` a status goes to under `audience`: each person
/// once, under the address with their number when there is one.
pub fn recipients(audience: &StatusAudience, book: &[ContactInfo]) -> (StatusRule, Vec<Jid>) {
    let (rule, list) = match audience {
        StatusAudience::Contacts => (StatusRule::Contacts, None),
        StatusAudience::Unknown => (StatusRule::AssumedContacts, None),
        StatusAudience::Only(list) => (StatusRule::Only, Some(list)),
        StatusAudience::Except(list) => (StatusRule::Except, Some(list)),
        StatusAudience::Unsupported => return (StatusRule::Unsupported, Vec::new()),
    };
    let list: HashSet<&str> = list.into_iter().flatten().map(Jid::as_str).collect();
    // Addresses with the number in them first: they are the ones kept.
    let mut book: Vec<&ContactInfo> = book.iter().filter(|contact| contact.jid.is_person()).collect();
    book.sort_by_key(|contact| !contact.jid.as_str().ends_with(PHONE_SERVER));
    // One entry a person, whatever the addresses they are saved under; and a person is
    // on the phone's list when any of their addresses is.
    let mut order: Vec<String> = Vec::new();
    let mut persons: HashMap<String, (&Jid, bool)> = HashMap::new();
    for contact in book {
        let person = number(contact).map_or_else(|| contact.jid.as_str().to_owned(), str::to_owned);
        let on_list = listed(&list, contact);
        match persons.get_mut(&person) {
            Some((_, was)) => *was |= on_list,
            None => {
                persons.insert(person.clone(), (&contact.jid, on_list));
                order.push(person);
            }
        }
    }
    let people = order
        .iter()
        .filter_map(|person| persons.get(person))
        .filter(|(_, on_list)| match rule {
            StatusRule::Only => *on_list,
            StatusRule::Except => !*on_list,
            _ => true,
        })
        .map(|(jid, _)| (*jid).clone())
        .collect();
    (rule, people)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(jid: &str, phone: Option<&str>) -> ContactInfo {
        ContactInfo { name: Some("Alguém".into()), phone: phone.map(str::to_owned), ..ContactInfo::new(Jid::new(jid)) }
    }

    fn book() -> Vec<ContactInfo> {
        vec![
            saved("5511900000001@s.whatsapp.net", None),
            // The same person under two addresses.
            saved("111@lid", Some("5511900000001")),
            saved("5511900000002@s.whatsapp.net", None),
            // Known only by the address that hides the number.
            saved("333@lid", None),
            saved("444@lid", Some("5511900000004")),
            // Not a person.
            saved("120363000000000001@g.us", None),
        ]
    }

    fn names(people: &[Jid]) -> Vec<&str> {
        let mut names: Vec<&str> = people.iter().map(Jid::as_str).collect();
        names.sort_unstable();
        names
    }

    #[test]
    fn the_address_book_gets_it_each_person_once() {
        let everybody = ["333@lid", "444@lid", "5511900000001@s.whatsapp.net", "5511900000002@s.whatsapp.net"];
        let (rule, people) = recipients(&StatusAudience::Contacts, &book());
        assert_eq!((rule, names(&people)), (StatusRule::Contacts, everybody.to_vec()));
        let (rule, people) = recipients(&StatusAudience::Unknown, &book());
        assert_eq!((rule, names(&people)), (StatusRule::AssumedContacts, everybody.to_vec()));
    }

    #[test]
    fn who_was_left_out_on_the_phone_is_left_out_under_any_address() {
        // Left out by the hidden address of one and the number of another.
        let out = StatusAudience::Except(vec![Jid::new("111@lid"), Jid::new("5511900000004@s.whatsapp.net")]);
        let (rule, people) = recipients(&out, &book());
        assert_eq!(rule, StatusRule::Except);
        assert_eq!(names(&people), ["333@lid", "5511900000002@s.whatsapp.net"]);
    }

    #[test]
    fn only_the_chosen_get_it_and_a_rule_not_understood_reaches_nobody() {
        let chosen = StatusAudience::Only(vec![Jid::new("5511900000002@s.whatsapp.net"), Jid::new("999@lid")]);
        let (rule, people) = recipients(&chosen, &book());
        assert_eq!((rule, names(&people)), (StatusRule::Only, vec!["5511900000002@s.whatsapp.net"]));
        assert_eq!(recipients(&StatusAudience::Unsupported, &book()), (StatusRule::Unsupported, Vec::new()));
        assert_eq!(recipients(&StatusAudience::Only(Vec::new()), &book()).1, Vec::new());
    }
}
