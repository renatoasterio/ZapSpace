use serde::{Deserialize, Serialize};

/// Which messaging service an account talks to.
///
/// An account belongs to one channel for life: it decides which backend runs it
/// and what the window offers in its conversations.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    /// A WhatsApp number, linked as a companion device.
    #[default]
    WhatsApp,
    /// A personal Telegram account, through Telegram's own API.
    Telegram,
}

impl Channel {
    pub fn is_whatsapp(&self) -> bool {
        matches!(self, Self::WhatsApp)
    }

    /// What this channel can do, so the window never offers what the service refuses.
    pub fn caps(self) -> &'static Capabilities {
        match self {
            Self::WhatsApp => &WHATSAPP,
            Self::Telegram => &TELEGRAM,
        }
    }
}

/// What a channel supports. Everything the window shows or hides by channel is
/// decided here, in one table, and not by asking which channel it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capabilities {
    /// Voice and video calls with a person.
    pub calls: bool,
    /// Calls that ring for everybody of a group.
    pub group_calls: bool,
    /// What people post for a day.
    pub status: bool,
    /// Sending someone's contact as a card.
    pub contact_card: bool,
    pub stickers: bool,
    /// Privacy and the other settings kept by the service.
    pub remote_settings: bool,
    /// The largest file the service takes, in bytes.
    pub max_upload: Option<u64>,
    /// The longest text of one message, in characters.
    pub max_text: Option<usize>,
    /// Whether the service tells that somebody is writing, and wants to be told.
    pub typing: bool,
    /// Whether what is older than what is kept here can be asked from the service,
    /// a page at a time.
    pub history_on_demand: bool,
    /// Whether a conversation is started by the name somebody chose on the service
    /// ("@name"), and not by a phone number.
    pub start_by_handle: bool,
    /// Programs that answer in a conversation, with buttons and commands.
    pub bots: bool,
    /// Conversations only their owners write in, which anybody may follow.
    pub channels: bool,
    /// Folders the account sorts its chats into, kept by the service on every device.
    pub folders: bool,
    /// Whether the service itself makes the page of a web address in a text: it is the
    /// service that visits the site, and it is asked what the page looks like. Where it
    /// does not, whoever sends the text visits the site and sends the page along.
    pub link_pages: bool,
    /// A photo, a video or an audio that whoever receives it opens a single time.
    pub view_once: bool,
}

const WHATSAPP: Capabilities = Capabilities {
    calls: true,
    group_calls: true,
    status: true,
    contact_card: true,
    stickers: true,
    remote_settings: true,
    max_upload: None,
    max_text: None,
    typing: false,
    history_on_demand: false,
    start_by_handle: false,
    bots: false,
    channels: false,
    folders: true,
    link_pages: false,
    view_once: true,
};

const TELEGRAM: Capabilities = Capabilities {
    calls: true,
    group_calls: false,
    status: false,
    contact_card: false,
    stickers: false,
    remote_settings: false,
    max_upload: Some(2000 * 1024 * 1024),
    max_text: Some(4096),
    typing: true,
    history_on_demand: true,
    start_by_handle: true,
    bots: true,
    channels: true,
    folders: true,
    link_pages: true,
    view_once: false,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Serialize, Deserialize)]
    struct Holder {
        #[serde(default)]
        channel: Channel,
    }

    #[test]
    fn a_record_without_a_channel_is_whatsapp() {
        let holder: Holder = serde_json::from_str("{}").unwrap();
        assert_eq!(holder.channel, Channel::WhatsApp);
    }

    #[test]
    fn whatsapp_is_written_by_its_name_and_has_no_limits() {
        let text = serde_json::to_string(&Holder { channel: Channel::WhatsApp }).unwrap();
        assert_eq!(text, r#"{"channel":"whatsapp"}"#);
        assert_eq!(serde_json::from_str::<Holder>(&text).unwrap().channel, Channel::WhatsApp);

        let whatsapp = Channel::WhatsApp.caps();
        assert!(
            whatsapp.calls && whatsapp.group_calls && whatsapp.status && whatsapp.remote_settings && whatsapp.stickers
        );
        assert_eq!((whatsapp.max_upload, whatsapp.max_text), (None, None));
    }

    #[test]
    fn telegram_is_written_by_its_name_and_only_it_has_bots_and_channels() {
        let text = serde_json::to_string(&Holder { channel: Channel::Telegram }).unwrap();
        assert_eq!(text, r#"{"channel":"telegram"}"#);
        assert_eq!(serde_json::from_str::<Holder>(&text).unwrap().channel, Channel::Telegram);

        let telegram = Channel::Telegram.caps();
        assert!(telegram.typing && telegram.history_on_demand);
        assert!(telegram.bots && telegram.channels && telegram.start_by_handle);
        assert!(telegram.calls && !telegram.group_calls && !telegram.status && !telegram.remote_settings);
        assert_eq!(telegram.max_text, Some(4096));
        let caps = Channel::WhatsApp.caps();
        assert!(!caps.bots && !caps.channels && !caps.start_by_handle && !caps.history_on_demand && !caps.typing);
        assert!(!Channel::Telegram.is_whatsapp());
    }
}
