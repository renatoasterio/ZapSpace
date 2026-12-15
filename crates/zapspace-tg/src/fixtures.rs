//! Things the server says, made short for the tests: the protocol's types have dozens
//! of fields and no defaults.

use grammers_client::tl;

pub fn user(id: i64, first_name: &str) -> tl::types::User {
    tl::types::User {
        is_self: false,
        contact: false,
        mutual_contact: false,
        deleted: false,
        bot: false,
        bot_chat_history: false,
        bot_nochats: false,
        verified: false,
        restricted: false,
        min: false,
        bot_inline_geo: false,
        support: false,
        scam: false,
        apply_min_photo: false,
        fake: false,
        bot_attach_menu: false,
        premium: false,
        attach_menu_enabled: false,
        bot_can_edit: false,
        close_friend: false,
        stories_hidden: false,
        stories_unavailable: false,
        contact_require_premium: false,
        bot_business: false,
        bot_has_main_app: false,
        bot_forum_view: false,
        bot_forum_can_manage_topics: false,
        bot_can_manage_bots: false,
        bot_guestchat: false,
        bot_guard: false,
        bot_forum_sidebar: false,
        id,
        access_hash: Some(id * 7),
        first_name: Some(first_name.to_owned()),
        last_name: None,
        username: None,
        phone: None,
        photo: None,
        status: None,
        bot_info_version: None,
        restriction_reason: None,
        bot_inline_placeholder: None,
        lang_code: None,
        emoji_status: None,
        usernames: None,
        stories_max_id: None,
        color: None,
        profile_color: None,
        bot_active_users: None,
        bot_verification_icon: None,
        send_paid_messages_stars: None,
        linked_community_id: None,
    }
}

/// The account itself.
pub fn me(id: i64) -> tl::types::User {
    tl::types::User { is_self: true, phone: Some("5511999990000".to_owned()), ..user(id, "Eu") }
}

pub fn group(id: i64, title: &str) -> tl::types::Chat {
    tl::types::Chat {
        creator: false,
        left: false,
        deactivated: false,
        call_active: false,
        call_not_empty: false,
        noforwards: false,
        id,
        title: title.to_owned(),
        photo: tl::enums::ChatPhoto::Empty,
        participants_count: 3,
        date: 0,
        version: 1,
        migrated_to: None,
        admin_rights: None,
        default_banned_rights: None,
    }
}

/// A channel when `broadcast`, a supergroup otherwise.
pub fn channel(id: i64, title: &str, broadcast: bool) -> tl::types::Channel {
    tl::types::Channel {
        creator: false,
        left: false,
        broadcast,
        verified: false,
        megagroup: !broadcast,
        restricted: false,
        signatures: false,
        min: false,
        scam: false,
        has_link: false,
        has_geo: false,
        slowmode_enabled: false,
        call_active: false,
        call_not_empty: false,
        fake: false,
        gigagroup: false,
        noforwards: false,
        join_to_send: false,
        join_request: false,
        forum: false,
        stories_hidden: false,
        stories_hidden_min: false,
        stories_unavailable: false,
        signature_profiles: false,
        autotranslation: false,
        broadcast_messages_allowed: false,
        monoforum: false,
        forum_tabs: false,
        in_news: false,
        forum_sidebar: false,
        id,
        access_hash: Some(id * 11),
        title: title.to_owned(),
        username: None,
        photo: tl::enums::ChatPhoto::Empty,
        date: 0,
        restriction_reason: None,
        admin_rights: None,
        banned_rights: None,
        default_banned_rights: None,
        participants_count: None,
        usernames: None,
        stories_max_id: None,
        color: None,
        profile_color: None,
        emoji_status: None,
        level: None,
        subscription_until_date: None,
        bot_verification_icon: None,
        send_paid_messages_stars: None,
        linked_monoforum_id: None,
        linked_community_id: None,
        pinned_msg_id: None,
    }
}

pub fn peer_user(id: i64) -> tl::enums::Peer {
    tl::types::PeerUser { user_id: id }.into()
}

pub fn peer_chat(id: i64) -> tl::enums::Peer {
    tl::types::PeerChat { chat_id: id }.into()
}

pub fn peer_channel(id: i64) -> tl::enums::Peer {
    tl::types::PeerChannel { channel_id: id }.into()
}

/// A message that arrived in `peer`, sent at second `1_700_000_000 + id`.
pub fn message(id: i32, peer: tl::enums::Peer, text: &str) -> tl::types::Message {
    tl::types::Message {
        out: false,
        mentioned: false,
        media_unread: false,
        silent: false,
        post: false,
        from_scheduled: false,
        legacy: false,
        edit_hide: false,
        pinned: false,
        noforwards: false,
        invert_media: false,
        offline: false,
        video_processing_pending: false,
        paid_suggested_post_stars: false,
        paid_suggested_post_ton: false,
        id,
        from_id: None,
        from_boosts_applied: None,
        from_rank: None,
        peer_id: peer,
        saved_peer_id: None,
        fwd_from: None,
        via_bot_id: None,
        via_business_bot_id: None,
        guestchat_via_from: None,
        reply_to: None,
        date: 1_700_000_000 + id,
        message: text.to_owned(),
        media: None,
        reply_markup: None,
        entities: None,
        views: None,
        forwards: None,
        replies: None,
        edit_date: None,
        post_author: None,
        grouped_id: None,
        reactions: None,
        restriction_reason: None,
        ttl_period: None,
        quick_reply_shortcut_id: None,
        effect: None,
        factcheck: None,
        report_delivery_until_date: None,
        paid_message_stars: None,
        suggested_post: None,
        schedule_repeat_period: None,
        summary_from_language: None,
        rich_message: None,
    }
}

pub fn service(id: i32, peer: tl::enums::Peer, action: tl::enums::MessageAction) -> tl::types::MessageService {
    tl::types::MessageService {
        out: false,
        mentioned: false,
        media_unread: false,
        reactions_are_possible: false,
        silent: false,
        post: false,
        legacy: false,
        id,
        from_id: None,
        peer_id: peer,
        saved_peer_id: None,
        reply_to: None,
        date: 1_700_000_000 + id,
        action,
        reactions: None,
        ttl_period: None,
    }
}

/// The header of a message that answers `to`.
pub fn answering(to: i32) -> tl::types::MessageReplyHeader {
    tl::types::MessageReplyHeader {
        reply_to_scheduled: false,
        forum_topic: false,
        quote: false,
        reply_to_ephemeral: false,
        reply_to_msg_id: Some(to),
        reply_to_peer_id: None,
        reply_from: None,
        reply_media: None,
        reply_to_top_id: None,
        quote_text: None,
        quote_entities: None,
        quote_offset: None,
        todo_item_id: None,
        poll_option: None,
        quote_rich: None,
    }
}

pub fn notify(mute_until: Option<i32>) -> tl::enums::PeerNotifySettings {
    tl::types::PeerNotifySettings {
        show_previews: None,
        silent: None,
        mute_until,
        ios_sound: None,
        android_sound: None,
        other_sound: None,
        stories_muted: None,
        stories_hide_sender: None,
        stories_ios_sound: None,
        stories_android_sound: None,
        stories_other_sound: None,
    }
    .into()
}

pub fn dialog(peer: tl::enums::Peer, top_message: i32) -> tl::types::Dialog {
    tl::types::Dialog {
        pinned: false,
        unread_mark: false,
        view_forum_as_messages: false,
        peer,
        top_message,
        read_inbox_max_id: top_message,
        read_outbox_max_id: 0,
        unread_count: 0,
        unread_mentions_count: 0,
        unread_reactions_count: 0,
        unread_poll_votes_count: 0,
        notify_settings: notify(None),
        pts: None,
        draft: None,
        folder_id: None,
        ttl_period: None,
    }
}

/// What the server tells of an account's second-step password.
pub fn password(hint: Option<&str>) -> tl::enums::account::Password {
    tl::types::account::Password {
        has_recovery: false,
        has_secure_values: false,
        has_password: true,
        current_algo: Some(tl::enums::PasswordKdfAlgo::Unknown),
        srp_b: Some(vec![1; 256]),
        srp_id: Some(1),
        hint: hint.map(str::to_owned),
        email_unconfirmed_pattern: None,
        new_algo: tl::enums::PasswordKdfAlgo::Unknown,
        new_secure_algo: tl::enums::SecurePasswordKdfAlgo::Unknown,
        secure_random: vec![2; 32],
        pending_reset_date: None,
        login_email_pattern: None,
    }
    .into()
}

pub fn authorization(user: tl::types::User) -> tl::enums::auth::Authorization {
    tl::types::auth::Authorization {
        setup_password_required: false,
        otherwise_relogin_days: None,
        tmp_sessions: None,
        future_auth_token: None,
        user: user.into(),
    }
    .into()
}

pub fn state() -> tl::enums::updates::State {
    tl::types::updates::State { pts: 10, qts: 0, date: 1_700_000_000, seq: 1, unread_count: 0 }.into()
}

pub fn photo(id: i64) -> tl::types::Photo {
    tl::types::Photo {
        has_stickers: false,
        id,
        access_hash: id * 3,
        file_reference: vec![1, 2, 3],
        date: 0,
        sizes: vec![
            tl::types::PhotoCachedSize { r#type: "s".to_owned(), w: 90, h: 60, bytes: vec![0xff, 0xd8, 0xff] }.into(),
            tl::types::PhotoSize { r#type: "m".to_owned(), w: 320, h: 213, size: 20_000 }.into(),
            tl::types::PhotoSizeProgressive { r#type: "y".to_owned(), w: 1280, h: 853, sizes: vec![9_000, 180_000] }
                .into(),
        ],
        video_sizes: None,
        dc_id: 2,
    }
}

/// The page the service made of an address, with a photo when `photo` names one.
pub fn web_page(url: &str, title: &str, photo: Option<i64>) -> tl::enums::MessageMedia {
    let page = tl::types::WebPage {
        has_large_media: false,
        video_cover_photo: false,
        id: 900,
        url: url.to_owned(),
        display_url: url.trim_start_matches("https://").to_owned(),
        hash: 0,
        r#type: Some("article".to_owned()),
        site_name: Some("Exemplo".to_owned()),
        title: Some(title.to_owned()).filter(|title| !title.is_empty()),
        description: Some("Receita de pão, passo a passo.".to_owned()),
        photo: photo.map(|id| self::photo(id).into()),
        embed_url: None,
        embed_type: None,
        embed_width: None,
        embed_height: None,
        duration: None,
        author: None,
        document: None,
        cached_page: None,
        attributes: None,
    };
    tl::types::MessageMediaWebPage {
        force_large_media: false,
        force_small_media: false,
        manual: false,
        safe: false,
        webpage: page.into(),
    }
    .into()
}

pub fn document(id: i64, mime: &str, attributes: Vec<tl::enums::DocumentAttribute>) -> tl::types::Document {
    tl::types::Document {
        id,
        access_hash: id * 5,
        file_reference: vec![9, 8, 7],
        date: 0,
        mime_type: mime.to_owned(),
        size: 4_096,
        thumbs: None,
        video_thumbs: None,
        dc_id: 4,
        attributes,
    }
}

/// Everything the service says of somebody when asked, with the commands a program takes.
pub fn user_full(id: i64, commands: Option<Vec<(&str, &str)>>) -> tl::enums::users::UserFull {
    let settings = tl::types::PeerSettings {
        report_spam: false,
        add_contact: false,
        block_contact: false,
        share_contact: false,
        need_contacts_exception: false,
        report_geo: false,
        autoarchived: false,
        invite_members: false,
        request_chat_broadcast: false,
        business_bot_paused: false,
        business_bot_can_reply: false,
        geo_distance: None,
        request_chat_title: None,
        request_chat_date: None,
        business_bot_id: None,
        business_bot_manage_url: None,
        charge_paid_message_stars: None,
        registration_month: None,
        phone_country: None,
        name_change_date: None,
        photo_change_date: None,
    };
    let bot_info = commands.map(|commands| {
        let commands = commands
            .into_iter()
            .map(|(command, description)| {
                tl::types::BotCommand {
                    ephemeral: false,
                    command: command.to_owned(),
                    description: description.to_owned(),
                }
                .into()
            })
            .collect();
        tl::types::BotInfo {
            has_preview_medias: false,
            user_id: Some(id),
            description: None,
            description_photo: None,
            description_document: None,
            commands: Some(commands),
            menu_button: None,
            privacy_policy_url: None,
            app_settings: None,
            verifier_settings: None,
        }
        .into()
    });
    let full = tl::types::UserFull {
        blocked: false,
        phone_calls_available: false,
        phone_calls_private: false,
        can_pin_message: false,
        has_scheduled: false,
        video_calls_available: false,
        voice_messages_forbidden: false,
        translations_disabled: false,
        stories_pinned_available: false,
        blocked_my_stories_from: false,
        wallpaper_overridden: false,
        contact_require_premium: false,
        read_dates_private: false,
        sponsored_enabled: false,
        can_view_revenue: false,
        bot_can_manage_emoji_status: false,
        display_gifts_button: false,
        noforwards_my_enabled: false,
        noforwards_peer_enabled: false,
        unofficial_security_risk: false,
        id,
        about: None,
        settings: settings.into(),
        personal_photo: None,
        profile_photo: None,
        fallback_photo: None,
        notify_settings: notify(None),
        bot_info,
        pinned_msg_id: None,
        common_chats_count: 0,
        folder_id: None,
        ttl_period: None,
        theme: None,
        private_forward_name: None,
        bot_group_admin_rights: None,
        bot_broadcast_admin_rights: None,
        wallpaper: None,
        stories: None,
        business_work_hours: None,
        business_location: None,
        business_greeting_message: None,
        business_away_message: None,
        business_intro: None,
        birthday: None,
        personal_channel_id: None,
        personal_channel_message: None,
        stargifts_count: None,
        starref_program: None,
        bot_verification: None,
        send_paid_messages_stars: None,
        disallowed_gifts: None,
        stars_rating: None,
        stars_my_pending_rating: None,
        stars_my_pending_rating_date: None,
        main_tab: None,
        saved_music: None,
        note: None,
        bot_manager_id: None,
        wallet_card: None,
        share_theme: None,
    };
    tl::types::users::UserFull { full_user: full.into(), chats: Vec::new(), users: Vec::new() }.into()
}

/// Everything the service says of a small group when asked, with who is in it.
pub fn chat_full(id: i64, users: Vec<tl::enums::User>) -> tl::enums::messages::ChatFull {
    let full = tl::types::ChatFull {
        can_set_username: false,
        has_scheduled: false,
        translations_disabled: false,
        has_welcome_messages: false,
        id,
        about: String::new(),
        participants: tl::types::ChatParticipants { chat_id: id, participants: Vec::new(), version: 1 }.into(),
        chat_photo: None,
        notify_settings: notify(None),
        exported_invite: None,
        bot_info: None,
        pinned_msg_id: None,
        folder_id: None,
        call: None,
        ttl_period: None,
        groupcall_default_join_as: None,
        theme_emoticon: None,
        requests_pending: None,
        recent_requesters: None,
        available_reactions: None,
        reactions_limit: None,
    };
    tl::types::messages::ChatFull { full_chat: full.into(), chats: Vec::new(), users }.into()
}
