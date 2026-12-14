//! What only some services have, as the window keeps it: who is writing right now, the
//! history asked from the service a page at a time, the buttons and commands of a
//! program, the sponsored messages of a channel.
//!
//! Nothing here talks to the engine: the model does, and tells this what happened. So
//! each rule (how long "digitando…" stays, when the service is told again that the user
//! writes, which keyboard of ready answers is the one on show) is tested with no window
//! and no account.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use zapspace_model::{AccountId, Button, Jid, Keyboard, Message, MessageId, Timestamp};
use zapspace_wa::{BotCommand, Sponsored};

/// How long "digitando…" stays after the service last said so.
pub const TYPING_SHOWN: Duration = Duration::from_secs(6);
/// The service is told that the user writes at most this often.
pub const TYPING_TOLD_EVERY: Duration = Duration::from_secs(4);
/// How long a passing notice stays.
pub const TOAST_SHOWN: Duration = Duration::from_millis(3500);

/// A chat of an account.
pub type Place = (AccountId, Jid);

/// Somebody the service said is writing. No `Debug`: it holds a person's name.
#[derive(Clone)]
struct Typist {
    who: Option<Jid>,
    name: Option<String>,
    heard: Instant,
}

/// Where the history kept by the service stands for a chat whose archive was read to its start.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Older {
    /// There may be more: it is asked for when the top is reached.
    #[default]
    Unknown,
    Asking,
    /// The service could not be asked: the user may try again.
    Failed,
    /// The service has nothing from before what is kept.
    Start,
}

/// A button of a program that was pressed and has not been answered yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pressing {
    pub place: Place,
    pub message: MessageId,
    pub data: Vec<u8>,
}

/// What is known of the commands a program takes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Commands {
    #[default]
    Unasked,
    Asked,
    Known(Vec<BotCommand>),
    /// The service could not be asked: it is asked again the next time the chat is opened.
    Failed,
}

#[derive(Default)]
pub struct Service {
    typing: HashMap<Place, Vec<Typist>>,
    /// When the other side last wrote in the chats where somebody is writing, as it was when
    /// that was heard: once it is another moment, their message has come.
    typing_since: HashMap<Place, Option<Timestamp>>,
    told_typing: Option<(Place, Instant)>,
    older: HashMap<Place, Older>,
    /// Rows put before the ones on screen since the view last looked: it moves by their height.
    older_added: usize,
    /// The same, since the service was last asked for a page.
    older_gained: usize,
    pub joining: Option<Place>,
    pub pressing: Option<Pressing>,
    commands: HashMap<Place, Commands>,
    sponsored: Option<(Place, Vec<Sponsored>)>,
    sponsored_asked: Option<Place>,
    sponsored_seen: HashSet<Vec<u8>>,
    /// The keyboards of ready answers that go away once used, and were.
    keyboards_used: HashSet<(Place, MessageId)>,
    toast: Option<(String, Instant)>,
    /// What a program wants said in a window of its own.
    pub alert: Option<String>,
    /// An address the user is asked about before it opens.
    pub open_asked: Option<String>,
}

impl Service {
    // -- who is writing ------------------------------------------------------

    /// The service said somebody is writing in a chat. `last_incoming` is when the other
    /// side last wrote there, as the archive has it now.
    pub fn heard_typing(
        &mut self,
        place: Place,
        who: Option<Jid>,
        name: Option<String>,
        last_incoming: Option<Timestamp>,
        now: Instant,
    ) {
        let typists = self.typing.entry(place.clone()).or_default();
        typists.retain(|typist| now.duration_since(typist.heard) < TYPING_SHOWN);
        if typists.is_empty() {
            self.typing_since.insert(place, last_incoming);
        }
        match typists.iter_mut().find(|typist| typist.who == who) {
            Some(typist) => {
                typist.heard = now;
                if name.is_some() {
                    typist.name = name;
                }
            }
            None => typists.push(Typist { who, name, heard: now }),
        }
    }

    /// Whether somebody is already known to be writing in a chat.
    pub fn typing_now(&self, place: &Place, now: Instant) -> bool {
        self.typing
            .get(place)
            .is_some_and(|typists| typists.iter().any(|typist| now.duration_since(typist.heard) < TYPING_SHOWN))
    }

    /// Something changed among the messages of a chat. When the other side wrote since
    /// somebody was heard writing there, what they were writing has come: nobody is any more.
    pub fn messages_changed(&mut self, place: &Place, last_incoming: Option<Timestamp>) {
        if self.typing_since.get(place).is_some_and(|since| *since != last_incoming) {
            self.typing.remove(place);
            self.typing_since.remove(place);
        }
    }

    /// Whether anybody is writing in a chat, as far as [`Service::messages_changed`] needs to look.
    pub fn typing_watched(&self, place: &Place) -> bool {
        self.typing_since.contains_key(place)
    }

    /// The names of who is writing in a chat now (`None` for one whose name is not known),
    /// in the order they started.
    pub fn typists(&self, place: &Place, now: Instant) -> Vec<Option<&str>> {
        self.typing
            .get(place)
            .into_iter()
            .flatten()
            .filter(|typist| now.duration_since(typist.heard) < TYPING_SHOWN)
            .map(|typist| typist.name.as_deref())
            .collect()
    }

    /// How long until the soonest "digitando…" on screen goes away by itself: when to draw again.
    pub fn typing_ends_in(&self, now: Instant) -> Option<Duration> {
        self.typing
            .values()
            .flatten()
            .filter_map(|typist| TYPING_SHOWN.checked_sub(now.duration_since(typist.heard)))
            .filter(|left| !left.is_zero())
            .min()
    }

    /// The user wrote in a chat. Says whether the service is to be told now: it is told
    /// when they start, and again only after a while of still writing.
    pub fn wrote(&mut self, place: &Place, now: Instant) -> bool {
        let lately = self
            .told_typing
            .as_ref()
            .is_some_and(|(told, at)| told == place && now.duration_since(*at) < TYPING_TOLD_EVERY);
        if lately {
            return false;
        }
        self.told_typing = Some((place.clone(), now));
        true
    }

    /// What the user wrote went out: the next thing they write is told at once.
    pub fn sent(&mut self) {
        self.told_typing = None;
    }

    // -- history kept by the service -----------------------------------------

    pub fn older(&self, place: &Place) -> Older {
        self.older.get(place).copied().unwrap_or_default()
    }

    /// The top of a chat was reached with nothing older kept here. Says whether the
    /// service is to be asked now; `again` is the user asking after a failure.
    pub fn wants_older(&mut self, place: &Place, again: bool) -> bool {
        let ask = match self.older(place) {
            Older::Unknown => true,
            Older::Failed => again,
            Older::Asking | Older::Start => false,
        };
        if ask {
            self.older.insert(place.clone(), Older::Asking);
            self.older_gained = 0;
        }
        ask
    }

    /// Rows were put before the ones on screen.
    pub fn rows_came_before(&mut self, count: usize) {
        self.older_added += count;
        self.older_gained += count;
    }

    /// How many rows were put before the ones on screen since this was last asked.
    pub fn take_older_added(&mut self) -> usize {
        std::mem::take(&mut self.older_added)
    }

    /// The service answered: whether it may have more, or that it could not be asked.
    /// `on_screen` when the chat is the one on screen, where what it gave was seen to arrive.
    pub fn older_came(&mut self, place: &Place, more: Result<bool, ()>, on_screen: bool) {
        let state = match more {
            // Nothing new on screen and "more" all the same: asking again would not end.
            Ok(true) if !on_screen || self.older_gained > 0 => Older::Unknown,
            Ok(_) => Older::Start,
            Err(()) => Older::Failed,
        };
        self.older.insert(place.clone(), state);
    }

    // -- programs ------------------------------------------------------------

    pub fn commands(&self, place: &Place) -> &Commands {
        static UNASKED: Commands = Commands::Unasked;
        self.commands.get(place).unwrap_or(&UNASKED)
    }

    /// Says whether the commands of a program are to be asked for now: once per chat.
    pub fn wants_commands(&mut self, place: &Place) -> bool {
        if *self.commands(place) != Commands::Unasked {
            return false;
        }
        self.commands.insert(place.clone(), Commands::Asked);
        true
    }

    /// What the service said of a program's commands; `None` when it could not be asked.
    pub fn commands_came(&mut self, place: Place, commands: Option<Vec<BotCommand>>) {
        self.commands.insert(place, commands.map_or(Commands::Failed, Commands::Known));
    }

    /// A chat came on screen: what could not be asked of it last time is asked again.
    pub fn chat_opened(&mut self, place: &Place) {
        if *self.commands(place) == Commands::Failed {
            self.commands.remove(place);
        }
    }

    /// A keyboard of ready answers that goes away once used was used.
    pub fn keyboard_used(&mut self, place: Place, message: MessageId) {
        self.keyboards_used.insert((place, message));
    }

    /// The keyboard of ready answers on show in a chat, given its messages from the newest
    /// back: the one of the last message of the other side that says anything of it.
    pub fn keyboard<'m>(
        &self,
        place: &Place,
        newest_first: impl Iterator<Item = &'m Message>,
    ) -> Option<(&'m MessageId, &'m [Vec<Button>])> {
        let (message, keyboard) = newest_first
            .filter(|message| !message.from_me)
            .find_map(|message| Some((message, message.extra.as_ref()?.keyboard.as_ref()?)))?;
        match keyboard {
            Keyboard::Hide => None,
            Keyboard::Show { rows, once } => {
                let used = *once && self.keyboards_used.contains(&(place.clone(), message.id.clone()));
                (!used && rows.iter().any(|row| !row.is_empty())).then_some((&message.id, rows.as_slice()))
            }
        }
    }

    // -- sponsored messages --------------------------------------------------

    /// A channel came on screen. Says whether its sponsored messages are to be asked
    /// for now: once each time it is opened.
    pub fn wants_sponsored(&mut self, place: &Place) -> bool {
        if self.sponsored_asked.as_ref() == Some(place) {
            return false;
        }
        self.sponsored_asked = Some(place.clone());
        self.sponsored = None;
        true
    }

    /// The chat on screen is not a channel that is asked about: what was shown is forgotten.
    pub fn leave_sponsored(&mut self) {
        self.sponsored_asked = None;
        self.sponsored = None;
    }

    pub fn sponsored_came(&mut self, place: Place, posts: Vec<Sponsored>) {
        if self.sponsored_asked.as_ref() == Some(&place) {
            self.sponsored = Some((place, posts));
        }
    }

    pub fn sponsored(&self, place: &Place) -> &[Sponsored] {
        match &self.sponsored {
            Some((of, posts)) if of == place => posts,
            _ => &[],
        }
    }

    /// A sponsored message is on screen. Says whether the service is to be told: once for each.
    pub fn sponsored_shown(&mut self, token: &[u8]) -> bool {
        self.sponsored_seen.insert(token.to_vec())
    }

    // -- passing notices -----------------------------------------------------

    pub fn say(&mut self, text: impl Into<String>, now: Instant) {
        self.toast = Some((text.into(), now));
    }

    /// The passing notice on show, and for how much longer.
    pub fn toast(&self, now: Instant) -> Option<(&str, Duration)> {
        let (text, since) = self.toast.as_ref()?;
        let left = TOAST_SHOWN.checked_sub(now.duration_since(*since))?;
        (!left.is_zero()).then_some((text.as_str(), left))
    }

    // -- when things change under it ------------------------------------------

    /// The service gave a message sent from here an id of its own.
    pub fn renamed(&mut self, place: &Place, from: &MessageId, to: &MessageId) {
        if let Some(pressing) = &mut self.pressing
            && pressing.place == *place
            && pressing.message == *from
        {
            pressing.message = to.clone();
        }
        if self.keyboards_used.remove(&(place.clone(), from.clone())) {
            self.keyboards_used.insert((place.clone(), to.clone()));
        }
    }

    /// An account is gone: nothing of it is kept.
    pub fn forget_account(&mut self, account: AccountId) {
        self.typing.retain(|place, _| place.0 != account);
        self.typing_since.retain(|place, _| place.0 != account);
        self.older.retain(|place, _| place.0 != account);
        self.commands.retain(|place, _| place.0 != account);
        self.keyboards_used.retain(|(place, _)| place.0 != account);
        let of = |place: &Place| place.0 == account;
        if self.told_typing.as_ref().is_some_and(|(place, _)| of(place)) {
            self.told_typing = None;
        }
        if self.joining.as_ref().is_some_and(of) {
            self.joining = None;
        }
        if self.pressing.as_ref().is_some_and(|pressing| of(&pressing.place)) {
            self.pressing = None;
        }
        if self.sponsored_asked.as_ref().is_some_and(of) {
            self.leave_sponsored();
        }
    }
}

/// The commands of a program that what is typed can still become: all of them for a lone
/// "/", fewer as more is typed, none once there is a space or anything that is not the
/// start of a message that is only a command.
pub fn commands_for<'c>(draft: &str, commands: &'c [BotCommand]) -> Vec<&'c BotCommand> {
    let Some(typed) = draft.strip_prefix('/') else {
        return Vec::new();
    };
    if typed.chars().any(|ch| ch.is_whitespace()) {
        return Vec::new();
    }
    let typed = typed.to_lowercase();
    commands.iter().filter(|command| command.command.to_lowercase().starts_with(&typed)).collect()
}

/// A command as it is sent: with its "/".
pub fn command_words(command: &BotCommand) -> String {
    format!("/{}", command.command.trim_start_matches('/'))
}

#[cfg(test)]
mod tests {
    use zapspace_model::{ButtonAction, DeliveryStatus, Extra, MessageKind};

    use super::*;

    fn place(chat: &str) -> Place {
        (AccountId::from_u128(7), Jid::new(chat))
    }

    const FRIEND: &str = "7001@user.tg";
    const GROUP: &str = "7100@super.tg";
    const BOT: &str = "7300@user.tg";

    fn secs(count: u64) -> Duration {
        Duration::from_secs(count)
    }

    #[test]
    fn somebody_writing_is_shown_for_a_few_seconds_and_then_no_more() {
        let mut service = Service::default();
        let (friend, start) = (place(FRIEND), Instant::now());
        assert!(service.typists(&friend, start).is_empty());
        service.heard_typing(friend.clone(), None, None, None, start);
        assert_eq!(service.typists(&friend, start + secs(1)), [None]);
        assert_eq!(service.typing_ends_in(start + secs(1)), Some(secs(5)));
        assert_eq!(service.typists(&friend, start + secs(5)), [None]);
        assert!(service.typists(&friend, start + TYPING_SHOWN).is_empty());
        assert_eq!(service.typing_ends_in(start + TYPING_SHOWN), None);
        // Nobody of another chat is writing.
        assert!(service.typists(&place(GROUP), start + secs(1)).is_empty());
    }

    #[test]
    fn hearing_it_again_keeps_it_on_show_and_does_not_count_the_person_twice() {
        let mut service = Service::default();
        let (group, start) = (place(GROUP), Instant::now());
        let bruno = Some(Jid::new("7002@user.tg"));
        service.heard_typing(group.clone(), bruno.clone(), Some("Bruno".into()), None, start);
        service.heard_typing(group.clone(), bruno, None, None, start + secs(4));
        assert_eq!(service.typists(&group, start + secs(8)), [Some("Bruno")]);
        service.heard_typing(
            group.clone(),
            Some(Jid::new("7003@user.tg")),
            Some("Carla".into()),
            None,
            start + secs(8),
        );
        assert_eq!(service.typists(&group, start + secs(9)), [Some("Bruno"), Some("Carla")]);
        // Bruno was last heard at 4 s: at 11 s only Carla still writes.
        assert_eq!(service.typists(&group, start + secs(11)), [Some("Carla")]);
    }

    #[test]
    fn what_they_were_writing_arriving_ends_it_and_a_delivery_mark_does_not() {
        let mut service = Service::default();
        let (friend, start) = (place(FRIEND), Instant::now());
        let before = Some(Timestamp::from_secs(100));
        service.heard_typing(friend.clone(), None, None, before, start);
        assert!(service.typing_watched(&friend));
        // A mark on a message of ours: the other side wrote nothing new.
        service.messages_changed(&friend, before);
        assert_eq!(service.typists(&friend, start + secs(1)), [None]);
        service.messages_changed(&friend, Some(Timestamp::from_secs(130)));
        assert!(service.typists(&friend, start + secs(1)).is_empty());
        assert!(!service.typing_watched(&friend));
    }

    #[test]
    fn the_service_is_told_the_user_writes_when_they_start_and_then_only_now_and_then() {
        let mut service = Service::default();
        let (friend, start) = (place(FRIEND), Instant::now());
        assert!(service.wrote(&friend, start));
        assert!(!service.wrote(&friend, start + secs(1)));
        assert!(!service.wrote(&friend, start + secs(3)));
        assert!(service.wrote(&friend, start + TYPING_TOLD_EVERY));
        // Another chat is another matter, and after sending the next letter is told at once.
        assert!(service.wrote(&place(GROUP), start + secs(5)));
        service.sent();
        assert!(service.wrote(&place(GROUP), start + secs(6)));
    }

    #[test]
    fn older_history_is_asked_once_at_a_time_until_the_service_has_no_more() {
        let mut service = Service::default();
        let friend = place(FRIEND);
        assert_eq!(service.older(&friend), Older::Unknown);
        assert!(service.wants_older(&friend, false));
        assert_eq!(service.older(&friend), Older::Asking);
        assert!(!service.wants_older(&friend, false), "one page at a time");
        service.rows_came_before(30);
        service.older_came(&friend, Ok(true), true);
        assert_eq!(service.take_older_added(), 30);
        assert_eq!(service.take_older_added(), 0);
        assert!(service.wants_older(&friend, false));
        service.rows_came_before(12);
        service.older_came(&friend, Ok(false), true);
        assert_eq!(service.older(&friend), Older::Start);
        assert!(!service.wants_older(&friend, false));
        assert!(!service.wants_older(&friend, true));
    }

    #[test]
    fn a_page_that_could_not_be_asked_for_waits_for_the_user_to_try_again() {
        let mut service = Service::default();
        let friend = place(FRIEND);
        assert!(service.wants_older(&friend, false));
        service.older_came(&friend, Err(()), true);
        assert_eq!(service.older(&friend), Older::Failed);
        assert!(!service.wants_older(&friend, false), "never again by itself");
        assert!(service.wants_older(&friend, true));
        // "More" with nothing new on screen would be asked for ever: it is the start.
        service.older_came(&friend, Ok(true), true);
        assert_eq!(service.older(&friend), Older::Start);
        // Of a chat that is not on screen, what the service says is all there is to go by.
        let group = place(GROUP);
        assert!(service.wants_older(&group, false));
        service.older_came(&group, Ok(true), false);
        assert_eq!(service.older(&group), Older::Unknown);
    }

    fn command(name: &str) -> BotCommand {
        BotCommand { command: name.to_owned(), description: format!("faz {name}") }
    }

    #[test]
    fn the_commands_offered_are_the_ones_the_typing_can_still_become() {
        let all = [command("start"), command("pedidos"), command("pagar"), command("ajuda")];
        let names = |draft: &str| -> Vec<&str> {
            commands_for(draft, &all).into_iter().map(|command| command.command.as_str()).collect()
        };
        assert_eq!(names("/"), ["start", "pedidos", "pagar", "ajuda"]);
        assert_eq!(names("/p"), ["pedidos", "pagar"]);
        assert_eq!(names("/PE"), ["pedidos"]);
        assert!(names("/x").is_empty());
        assert!(names("/pedidos agora").is_empty());
        assert!(names("oi /p").is_empty());
        assert!(names("").is_empty());
        assert_eq!(command_words(&all[1]), "/pedidos");
        assert_eq!(command_words(&command("/start")), "/start");
    }

    #[test]
    fn the_commands_of_a_program_are_asked_for_once() {
        let mut service = Service::default();
        let bot = place(BOT);
        assert!(service.wants_commands(&bot));
        assert!(!service.wants_commands(&bot));
        service.commands_came(bot.clone(), Some(vec![command("start")]));
        assert_eq!(*service.commands(&bot), Commands::Known(vec![command("start")]));
        assert!(!service.wants_commands(&bot));
        // One that could not be asked is asked again the next time its chat is opened, not before.
        let other = place("7301@user.tg");
        assert!(service.wants_commands(&other));
        service.commands_came(other.clone(), None);
        assert!(!service.wants_commands(&other));
        service.chat_opened(&other);
        assert!(service.wants_commands(&other));
        service.chat_opened(&bot);
        assert!(!service.wants_commands(&bot), "what is known is kept");
    }

    fn said(id: &str, from_me: bool, keyboard: Option<Keyboard>) -> Message {
        Message {
            id: MessageId::new(id),
            chat: Jid::new(BOT),
            sender: Jid::new(BOT),
            sender_name: None,
            from_me,
            timestamp: Timestamp::from_secs(1),
            kind: MessageKind::Text,
            text: Some("texto".into()),
            status: DeliveryStatus::Delivered,
            edited: false,
            forwarded: false,
            media: None,
            raw: None,
            quote: None,
            extra: keyboard.map(|keyboard| Extra { keyboard: Some(keyboard), ..Extra::default() }),
        }
    }

    fn keys(once: bool) -> Keyboard {
        let button = |text: &str| Button { text: text.to_owned(), action: ButtonAction::Say };
        Keyboard::Show { rows: vec![vec![button("Sim"), button("Não")]], once }
    }

    #[test]
    fn the_keyboard_on_show_is_the_one_of_the_programs_last_word_about_it() {
        let service = Service::default();
        let bot = place(BOT);
        let shown = |messages: &[Message]| {
            service.keyboard(&bot, messages.iter()).map(|(id, rows)| (id.as_str().to_owned(), rows.len()))
        };
        let at = |id: &str, rows: usize| Some((id.to_owned(), rows));
        // Newest first: what the user wrote and a later plain message leave the keyboard there.
        let thread = [said("4", true, None), said("3", false, None), said("2", false, Some(keys(false)))];
        assert_eq!(shown(&thread), at("2", 1));
        let hidden = [said("5", false, Some(Keyboard::Hide)), said("2", false, Some(keys(false)))];
        assert_eq!(shown(&hidden), None);
        assert_eq!(shown(&[said("1", false, None)]), None);
        // One written by the account itself says nothing of the keyboard.
        assert_eq!(shown(&[said("9", true, Some(keys(false)))]), None);
    }

    #[test]
    fn a_keyboard_for_one_answer_goes_away_once_used() {
        let mut service = Service::default();
        let bot = place(BOT);
        let thread = [said("2", false, Some(keys(true)))];
        assert!(service.keyboard(&bot, thread.iter()).is_some());
        service.keyboard_used(bot.clone(), MessageId::new("2"));
        assert!(service.keyboard(&bot, thread.iter()).is_none());
        // One that stays is not hidden by being used.
        let stays = [said("3", false, Some(keys(false)))];
        service.keyboard_used(bot.clone(), MessageId::new("3"));
        assert!(service.keyboard(&bot, stays.iter()).is_some());
    }

    #[test]
    fn sponsored_messages_are_asked_for_on_opening_and_each_is_reported_seen_once() {
        let mut service = Service::default();
        let channel = place("7200@channel.tg");
        let post = Sponsored {
            token: b"t1".to_vec(),
            title: "Loja".into(),
            text: "Oferta".into(),
            spans: Vec::new(),
            url: "https://example.com".into(),
            button: "Ver".into(),
            recommended: false,
            sponsor: None,
        };
        assert!(service.wants_sponsored(&channel));
        assert!(!service.wants_sponsored(&channel), "once while it is on screen");
        // An answer about a channel that is not the one on screen is dropped.
        service.sponsored_came(place("7201@channel.tg"), vec![post.clone()]);
        assert!(service.sponsored(&channel).is_empty());
        service.sponsored_came(channel.clone(), vec![post]);
        assert_eq!(service.sponsored(&channel).len(), 1);
        assert!(service.sponsored_shown(b"t1"));
        assert!(!service.sponsored_shown(b"t1"));
        // Leaving and coming back asks again, and what was shown is not kept meanwhile.
        service.leave_sponsored();
        assert!(service.sponsored(&channel).is_empty());
        assert!(service.wants_sponsored(&channel));
    }

    #[test]
    fn a_passing_notice_passes() {
        let mut service = Service::default();
        let start = Instant::now();
        assert!(service.toast(start).is_none());
        service.say("Pedido confirmado", start);
        assert_eq!(service.toast(start + secs(1)).map(|(text, _)| text), Some("Pedido confirmado"));
        assert!(service.toast(start + TOAST_SHOWN).is_none());
    }

    #[test]
    fn a_button_waiting_for_its_answer_follows_the_message_to_its_new_id() {
        let mut service = Service::default();
        let bot = place(BOT);
        service.pressing = Some(Pressing { place: bot.clone(), message: MessageId::new("local"), data: b"x".to_vec() });
        service.keyboard_used(bot.clone(), MessageId::new("local"));
        service.renamed(&bot, &MessageId::new("local"), &MessageId::new("812"));
        assert_eq!(service.pressing.as_ref().map(|pressing| pressing.message.as_str()), Some("812"));
        let thread = [said("812", false, Some(keys(true)))];
        assert!(service.keyboard(&bot, thread.iter()).is_none(), "still the keyboard that was used");
    }

    #[test]
    fn nothing_is_kept_of_an_account_that_is_gone() {
        let mut service = Service::default();
        let (bot, now) = (place(BOT), Instant::now());
        service.heard_typing(bot.clone(), None, None, None, now);
        service.wants_older(&bot, false);
        service.wants_commands(&bot);
        service.joining = Some(bot.clone());
        service.forget_account(bot.0);
        assert!(service.typists(&bot, now).is_empty());
        assert_eq!(service.older(&bot), Older::Unknown);
        assert_eq!(*service.commands(&bot), Commands::Unasked);
        assert!(service.joining.is_none());
    }
}
