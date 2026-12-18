//! The list of chats: which accounts it shows, the search box, the filters and the chats.
//!
//! It shows the chats of every account at once, most recent first, or the chats
//! of one account. When it mixes accounts each row says whose chat it is, with
//! the account's colour and name; when it shows one account that is said once, above.

use eframe::egui::{self, Align, Color32, Key, Layout, Rect, Response, Role, Sense, TextEdit, Ui, WidgetInfo};
use eframe::egui::{pos2, vec2};

use super::icons::{self, Icon};
use super::menu;
use super::paint;
use super::rail;
use crate::fonts;
use crate::format;
use zapspace_core::FolderChange;
use zapspace_model::{AccountId, Jid, Timestamp};

use crate::state::{AccountTab, ChatRow, Model, Scope, Show};
use crate::theme::{BROKEN, BUSY, ONLINE, Palette, account_color, mix, on_color};

const ROW_HEIGHT: f32 = 72.0;
const HEADER_HEIGHT: f32 = 70.0;
const AVATAR_RADIUS: f32 = 24.0;
/// The room an avatar takes at the left of a row.
const TEXT_LEFT: f32 = 14.0 + 2.0 * AVATAR_RADIUS + 13.0;

/// What the user asked for in the list this frame.
#[derive(Default)]
pub struct Request {
    /// Put the cursor in the search box (Cmd+F).
    pub focus_search: bool,
    /// The list is kept narrow: faces only, and a name when the pointer is on one.
    pub narrow: bool,
}

/// How wide the narrow list is: a face and its margins.
pub const NARROW_WIDTH: f32 = 14.0 + 2.0 * AVATAR_RADIUS + 14.0;

/// What the list asks the window to open.
pub enum Action {
    Manage,
    /// Start a conversation with a phone number.
    NewChat,
    /// Choose a photo or a video to publish as the status of this account.
    PostStatus(AccountId),
    /// Write a status of words for this account.
    WriteStatus(AccountId),
    /// Show who a chat of the list is with: the account's position in the tabs, and the chat.
    Details(usize, Jid),
    /// Ask before deleting a chat of the list.
    DeleteChat(usize, Jid),
    /// Ask before leaving, closing and deleting a group of the list.
    EndGroup(usize, Jid),
    /// Ask the name of a new folder of the account at this position, with this chat in it.
    NewFolder(usize, Jid),
    /// Ask a new name for a folder of the account at this position, by its id.
    RenameFolder(usize, String),
    /// Ask before deleting a folder of the account at this position.
    DeleteFolder(usize, String),
}

/// What the menu of a row asked for.
enum RowAct {
    Pin(bool),
    /// Keep quiet for so many milliseconds; `None` for good.
    Mute(Option<i64>),
    Ring,
    Read,
    Details,
    Delete,
    EndGroup,
    /// Put the chat in the folder of this id, or take it out.
    Folder(String, bool),
    NewFolder,
}

/// An hour, in milliseconds.
const HOUR: i64 = 60 * 60 * 1000;

/// What a status is made of.
#[derive(Clone, Copy)]
enum Made {
    Files,
    Words,
}

/// The room the statuses take above the chats, when anybody posted one.
const STORIES_HEIGHT: f32 = 84.0;

pub fn show(ui: &mut Ui, model: &mut Model, request: &mut Request) -> Option<Action> {
    let palette = Palette::of_ui(ui);
    let accent = model.scope_tab().map_or(palette.accent, |tab| account_color(tab.profile.color));
    // The topics of a group take the place of the chats, wide whatever the list is kept as.
    if let Some((tab, group)) = model.forum_shown() {
        let back = forum_header(ui, model, tab, &group, &palette);
        search(ui, model, request, &palette);
        let asked = rows(ui, model, &palette, false);
        if back {
            model.close_forum();
        }
        return asked;
    }
    if request.focus_search && request.narrow {
        // The search box is in the wide list.
        request.narrow = false;
        crate::theme::keep_narrow_list(false);
    }
    if request.narrow {
        if narrow_header(ui, model, &palette) {
            request.narrow = false;
            crate::theme::keep_narrow_list(false);
        }
        return rows(ui, model, &palette, true);
    }
    let (action, shrink) = header(ui, model, &palette);
    if shrink {
        request.narrow = true;
        crate::theme::keep_narrow_list(true);
    }
    attention(ui, model, &palette);
    search(ui, model, request, &palette);
    let folder = filters(ui, model, &palette, accent);
    let post = stories(ui, model, &palette);
    let asked = rows(ui, model, &palette, false);
    action.or(folder).or(asked).or(post.map(|(account, made)| match made {
        Made::Files => Action::PostStatus(account),
        Made::Words => Action::WriteStatus(account),
    }))
}

// ---------------------------------------------------------------------------
// Header
// ---------------------------------------------------------------------------

/// What people posted as their status in the last day: a row of faces, each ringed in the
/// colour of the account the status came to. Before them, the button that publishes one.
/// Returns the account the user wants to publish a status of, and what of.
fn stories(ui: &mut Ui, model: &mut Model, palette: &Palette) -> Option<(AccountId, Made)> {
    let shown: Vec<usize> = (0..model.stories.len()).filter(|index| model.story_listed(*index)).collect();
    // A search brings back the statuses of whoever it names, and nothing else of the row.
    let searching = !model.search.trim().is_empty();
    if model.tabs.is_empty() || (searching && shown.is_empty()) {
        return None;
    }
    // Whose status could be posted from here: none where no account on screen has one.
    let posting: Vec<&AccountTab> = model.scope_tab().map_or_else(|| model.tabs.iter().collect(), |tab| vec![tab]);
    if shown.is_empty() && !posting.iter().any(|tab| tab.profile.channel.caps().status) {
        return None;
    }
    let mut post = None;
    let (outer, _) = ui.allocate_exact_size(vec2(ui.available_width(), STORIES_HEIGHT), Sense::hover());
    let mut strip = ui.new_child(egui::UiBuilder::new().max_rect(outer.shrink2(vec2(8.0, 0.0))));
    let mut open = None;
    egui::ScrollArea::horizontal().id_salt("stories").auto_shrink([false, false]).show(&mut strip, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            if !searching && posting.iter().any(|tab| tab.profile.channel.caps().status) {
                post = post_button(ui, model, palette);
            }
            for index in shown {
                let story = &model.stories[index];
                let Some(tab) = model.tabs.iter().find(|tab| tab.handle.id() == story.account) else {
                    continue;
                };
                let (rect, response) = ui.allocate_exact_size(vec2(66.0, STORIES_HEIGHT - 6.0), Sense::click());
                response.widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("Status de {}", story.name)));
                if !ui.is_rect_visible(rect) {
                    continue;
                }
                let painter = ui.painter();
                if response.hovered() {
                    painter.rect_filled(rect, 12.0, palette.hover);
                }
                let center = pos2(rect.center().x, rect.top() + 30.0);
                let ring = if story.items[0].message.from_me || model.story_fresh(story) {
                    egui::Stroke::new(2.2, account_color(tab.profile.color))
                } else {
                    egui::Stroke::new(1.2, palette.weak)
                };
                painter.circle_stroke(center, 25.0, ring);
                match model.faces.borrow_mut().get(ui.ctx(), &tab.handle, &story.sender) {
                    Some(texture) => paint::face(painter, center, 21.0, texture),
                    None => paint::avatar(painter, center, 21.0, story.tint, &story.initials),
                }
                let first = story.name.split_whitespace().next().unwrap_or(&story.name);
                let label = if story.items[0].message.from_me { story.name.as_str() } else { first };
                let galley =
                    paint::ellipsis_galley(painter, label, fonts::regular(11.0), palette.weak, rect.width() - 6.0);
                painter.galley(pos2(rect.center().x - galley.size().x / 2.0, rect.top() + 59.0), galley, palette.weak);
                let hint = format!("{} · {} no último dia", story.name, story.items.len());
                if response.on_hover_text(hint).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    open = Some(index);
                }
            }
        });
    });
    if let Some(index) = open {
        model.watch(index);
    }
    post
}

/// "Meu status": publishes a photo, a video or words. A small menu asks which, and, with
/// every account on show, of which account.
fn post_button(ui: &mut Ui, model: &Model, palette: &Palette) -> Option<(AccountId, Made)> {
    let (rect, response) = ui.allocate_exact_size(vec2(66.0, STORIES_HEIGHT - 6.0), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Publicar no meu status"));
    let accent = model.scope_tab().map_or(palette.accent, |tab| account_color(tab.profile.color));
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        if response.hovered() {
            painter.rect_filled(rect, 12.0, palette.hover);
        }
        let center = pos2(rect.center().x, rect.top() + 30.0);
        painter.circle_filled(center, 23.0, palette.chip_fill(accent));
        icons::draw(painter, center, 20.0, Icon::Plus, palette.chip_text(accent));
        let galley = painter.layout_no_wrap("Meu status".to_owned(), fonts::regular(11.0), palette.weak);
        painter.galley(pos2(rect.center().x - galley.size().x / 2.0, rect.top() + 59.0), galley, palette.weak);
    }
    let response = response
        .on_hover_text("Publicar uma foto, um vídeo ou um texto no seu status")
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let with_status: Vec<&AccountTab> = model.tabs.iter().filter(|tab| tab.profile.channel.caps().status).collect();
    let one = model.scope_tab().or(match with_status.as_slice() {
        [only] => Some(*only),
        _ => None,
    });
    let mut chosen = None;
    menu::dropdown(&response, palette, menu::NARROW, |ui| {
        let mut kinds = |ui: &mut Ui, account: AccountId| {
            if menu::item(ui, palette, Icon::Photo, "Foto ou vídeo") {
                chosen = Some((account, Made::Files));
            }
            if menu::item(ui, palette, Icon::Text, "Texto") {
                chosen = Some((account, Made::Words));
            }
        };
        match one {
            Some(tab) => {
                menu::note(ui, palette, "Publicar no status");
                kinds(ui, tab.handle.id());
            }
            None => {
                for (index, tab) in with_status.iter().enumerate() {
                    if index > 0 {
                        menu::rule(ui, palette);
                    }
                    menu::note(ui, palette, &tab.profile.label);
                    kinds(ui, tab.handle.id());
                }
            }
        }
    });
    chosen
}

/// The title of what is shown, the button that starts a conversation and the one that opens
/// the accounts. Returns what was asked for.
/// The top of the narrow list: whose it is, and the button that makes it wide again.
/// Returns whether that button was clicked.
fn narrow_header(ui: &mut Ui, model: &Model, palette: &Palette) -> bool {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), HEADER_HEIGHT + 8.0), Sense::hover());
    let mark = Rect::from_center_size(pos2(rect.center().x, rect.top() + 27.0), vec2(30.0, 30.0));
    let painter = ui.painter();
    match model.scope_tab() {
        Some(tab) => {
            let color = account_color(tab.profile.color);
            paint::tile(painter, mark, 10.0, color, &format::first_letter(&tab.profile.label), on_color(color));
        }
        None => {
            let colors: Vec<Color32> = model.tabs.iter().take(4).map(|tab| account_color(tab.profile.color)).collect();
            paint::mosaic(painter, mark, 10.0, palette.raised, mix(palette.raised, palette.text, 0.10), &colors);
        }
    }
    let button = Rect::from_center_size(pos2(rect.center().x, rect.top() + 61.0), vec2(34.0, 24.0));
    let response = ui.interact(button, ui.make_persistent_id("widen_list"), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Mostrar os nomes das conversas"));
    if response.hovered() {
        ui.painter().rect_filled(button, 8.0, palette.hover);
    }
    let ink = if response.hovered() { palette.text } else { palette.weak };
    icons::draw(ui.painter(), button.center(), 16.0, Icon::ChevronRight, ink);
    response.on_hover_text("Mostrar nomes e mensagens").on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

/// The top of the topics of a group: the way back to the chats, the group's face and name,
/// and how many topics it has. Returns whether the way back was taken.
fn forum_header(ui: &mut Ui, model: &Model, tab: usize, group: &Jid, palette: &Palette) -> bool {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), HEADER_HEIGHT), Sense::hover());
    let back = Rect::from_center_size(pos2(rect.left() + 26.0, rect.top() + 33.0), vec2(34.0, 34.0));
    let response = ui.interact(back, ui.make_persistent_id("forum_back"), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Voltar para as conversas"));
    if response.hovered() {
        ui.painter().rect_filled(back, 10.0, palette.hover);
    }
    let ink = if response.hovered() { palette.text } else { palette.weak };
    icons::draw(ui.painter(), back.center(), 18.0, Icon::ChevronLeft, ink);
    let account = &model.tabs[tab];
    let row = account.chats.iter().find(|row| row.chat.jid == *group);
    let center = pos2(back.right() + 8.0 + 20.0, back.center().y);
    let face = model.faces.borrow_mut().get(ui.ctx(), &account.handle, group);
    let painter = ui.painter();
    match (face, row) {
        (Some(texture), _) => paint::face(painter, center, 20.0, texture),
        (None, Some(row)) => paint::avatar(painter, center, 20.0, row.tint, &row.initials),
        (None, None) => paint::topic(painter, center, 20.0, 0),
    }
    let left = center.x + 20.0 + 11.0;
    let room = rect.right() - 14.0 - left;
    let title = row.map_or_else(|| "Grupo".to_owned(), |row| row.title.clone());
    paint::ellipsized(painter, pos2(left, center.y - 9.0), &title, fonts::bold(17.0), palette.text, room);
    let count = model.list.len();
    let topics = if count == 1 { "1 tópico".to_owned() } else { format!("{count} tópicos") };
    let under = format!("{topics} · {}", account.profile.label);
    paint::ellipsized(painter, pos2(left, center.y + 11.0), &under, fonts::regular(12.5), palette.weak, room);
    let escape = ui.input(|input| input.key_pressed(Key::Escape)) && !ui.ctx().egui_wants_keyboard_input();
    response.on_hover_text("Voltar para as conversas").on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
        || (escape && model.current_chat().is_none())
}

/// Returns what the window is asked to open, and whether the list was asked to go narrow.
fn header(ui: &mut Ui, model: &Model, palette: &Palette) -> (Option<Action>, bool) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), HEADER_HEIGHT), Sense::hover());
    let button = Rect::from_center_size(pos2(rect.right() - 30.0, rect.top() + 33.0), vec2(34.0, 34.0));
    let start = button.translate(vec2(-38.0, 0.0));
    let started = {
        let started = ui.interact(start, ui.make_persistent_id("new_chat"), Sense::click());
        started.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Nova conversa"));
        if started.hovered() {
            ui.painter().rect_filled(start, 10.0, palette.hover);
        }
        icons::draw(
            ui.painter(),
            start.center(),
            17.0,
            Icon::Plus,
            if started.hovered() { palette.text } else { palette.weak },
        );
        // Where people go by a name they chose, a conversation starts from the name too.
        let by_name = model.scope_tab().is_some_and(|tab| tab.profile.channel.caps().start_by_handle);
        let hint = if by_name { "Nova conversa com um @nome ou um número" } else { "Nova conversa com um número" };
        started.on_hover_text(hint).on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
    };
    let narrow = start.translate(vec2(-38.0, 0.0));
    let narrowed = ui.interact(narrow, ui.make_persistent_id("narrow_list"), Sense::click());
    narrowed.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Encolher a lista de conversas"));
    if narrowed.hovered() {
        ui.painter().rect_filled(narrow, 10.0, palette.hover);
    }
    icons::draw(
        ui.painter(),
        narrow.center(),
        17.0,
        Icon::ChevronLeft,
        if narrowed.hovered() { palette.text } else { palette.weak },
    );
    let narrowed = narrowed
        .on_hover_text("Encolher: mostrar só as fotos, sem nomes nem mensagens")
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked();
    let response = ui.interact(button, ui.make_persistent_id("manage_accounts"), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Gerenciar as contas"));
    let painter = ui.painter();
    if response.hovered() {
        painter.rect_filled(button, 10.0, palette.hover);
    }
    icons::draw(
        painter,
        button.center(),
        20.0,
        Icon::Sliders,
        if response.hovered() { palette.text } else { palette.weak },
    );

    let mark = Rect::from_min_size(pos2(rect.left() + 18.0, rect.top() + 12.0), vec2(30.0, 30.0));
    let (title, dot, status, detail) = match model.scope_tab() {
        Some(tab) => {
            let color = account_color(tab.profile.color);
            paint::tile(painter, mark, 10.0, color, &format::first_letter(&tab.profile.label), on_color(color));
            let (dot, status) = account_status(tab, palette);
            (tab.profile.label.clone(), dot, status, tab.profile.phone.as_deref().map(format::pretty_digits))
        }
        None => {
            let colors: Vec<Color32> = model.tabs.iter().take(4).map(|tab| account_color(tab.profile.color)).collect();
            paint::mosaic(painter, mark, 10.0, palette.raised, mix(palette.raised, palette.text, 0.10), &colors);
            let (dot, status) = all_status(model);
            ("Todas as contas".to_owned(), dot, status, None)
        }
    };
    let left = mark.right() + 11.0;
    let room = narrow.left() - 8.0 - left;
    paint::ellipsized(painter, pos2(left, mark.center().y), &title, fonts::bold(20.0), palette.text, room);

    // The line under the title: a dot for the state, what it says, and the phone in a quieter colour.
    let y = rect.top() + 56.0;
    painter.circle_filled(pos2(rect.left() + 22.0, y), 3.5, dot);
    let taken = paint::ellipsized(
        painter,
        pos2(rect.left() + 32.0, y),
        &status,
        fonts::regular(12.5),
        palette.weak,
        rect.right() - 60.0 - rect.left(),
    );
    if let Some(detail) = detail {
        let at = rect.left() + 32.0 + taken + 12.0;
        let quiet = mix(palette.weak, palette.panel, 0.3);
        paint::ellipsized(painter, pos2(at, y), &detail, fonts::regular(12.5), quiet, rect.right() - 14.0 - at);
    }
    let managed =
        response.on_hover_text("Gerenciar as contas").on_hover_cursor(egui::CursorIcon::PointingHand).clicked();
    (if started { Some(Action::NewChat) } else { managed.then_some(Action::Manage) }, narrowed)
}

/// The dot and the phrase under the title of an account's list.
fn account_status(tab: &AccountTab, palette: &Palette) -> (Color32, String) {
    let dot = rail::state_color(&tab.link, palette);
    let text = match tab.history {
        Some(percent) if matches!(tab.link, zapspace_model::LinkState::Connecting) => {
            format!("Sincronizando o histórico: {percent}%")
        }
        _ => format::status_label(tab.profile.channel, &tab.link).to_owned(),
    };
    (dot, text)
}

fn all_status(model: &Model) -> (Color32, String) {
    let total = model.tabs.len();
    let online = model.tabs.iter().filter(|tab| tab.link.is_online()).count();
    let dot = match (online, total) {
        (0, _) => BROKEN,
        (online, total) if online == total => ONLINE,
        _ => BUSY,
    };
    let plural = |count: usize| if count == 1 { "" } else { "s" };
    let text = if online == total {
        format!("{total} conta{} conectada{}", plural(total), plural(total))
    } else {
        format!("{online} de {total} conta{} conectada{}", plural(total), plural(online))
    };
    (dot, text)
}

/// Strips for the accounts that wait for the user, so that they are not forgotten while the list is on all accounts.
fn attention(ui: &mut Ui, model: &mut Model, palette: &Palette) {
    if model.scope != Scope::All {
        return;
    }
    let mut go = None;
    for index in model.needing_attention().into_iter().take(2) {
        let tab = &model.tabs[index];
        let (outer, _) = ui.allocate_exact_size(vec2(ui.available_width(), 56.0), Sense::hover());
        let strip = outer.shrink2(vec2(14.0, 3.0));
        let response = ui.interact(strip, ui.make_persistent_id(("attention", index)), Sense::click());
        let status = format::status_label(tab.profile.channel, &tab.link);
        response.widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("{}: {status}", tab.profile.label)));
        let painter = ui.painter();
        let fill = if response.hovered() { mix(palette.warning, palette.warning_text, 0.12) } else { palette.warning };
        painter.rect_filled(strip, 12.0, fill);
        painter.circle_filled(pos2(strip.left() + 18.0, strip.center().y), 5.5, account_color(tab.profile.color));
        let open = painter.layout_no_wrap("Abrir".to_owned(), fonts::semibold(12.5), palette.warning_text);
        let open_width = open.size().x;
        painter.galley(
            pos2(strip.right() - 16.0 - open_width, strip.center().y - open.size().y / 2.0),
            open,
            palette.warning_text,
        );
        let room = strip.width() - 34.0 - open_width - 30.0;
        paint::ellipsized(
            painter,
            pos2(strip.left() + 34.0, strip.center().y - 9.0),
            &tab.profile.label,
            fonts::semibold(13.5),
            palette.warning_text,
            room,
        );
        paint::ellipsized(
            painter,
            pos2(strip.left() + 34.0, strip.center().y + 9.0),
            status,
            fonts::regular(12.0),
            mix(palette.warning, palette.warning_text, 0.8),
            room,
        );
        if response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            go = Some(index);
        }
    }
    if let Some(index) = go {
        model.set_scope(Scope::Account(index));
    }
}

// ---------------------------------------------------------------------------
// Search and filters
// ---------------------------------------------------------------------------

fn search(ui: &mut Ui, model: &mut Model, request: &mut Request, palette: &Palette) {
    let (outer, _) = ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::hover());
    let field = outer.shrink2(vec2(14.0, 3.0));
    let painter = ui.painter();
    painter.rect_filled(field, 11.0, palette.raised);
    icons::draw(painter, pos2(field.left() + 19.0, field.center().y), 16.0, Icon::Search, palette.weak);

    let edit_area =
        Rect::from_min_max(pos2(field.left() + 36.0, field.top()), pos2(field.right() - 34.0, field.bottom()));
    let mut edit_ui =
        ui.new_child(egui::UiBuilder::new().max_rect(edit_area).layout(Layout::left_to_right(Align::Center)));
    let edit = TextEdit::singleline(&mut model.search)
        .hint_text("Pesquisar conversas")
        .font(fonts::regular(14.0))
        .desired_width(edit_area.width())
        .frame(egui::Frame::NONE);
    let response = edit_ui.add(edit);
    if response.changed() {
        model.search_changed();
    }
    if std::mem::take(&mut request.focus_search) {
        response.request_focus();
    }
    if response.has_focus() && ui.input(|input| input.key_pressed(Key::Escape)) {
        model.search.clear();
        model.search_changed();
        response.surrender_focus();
    }
    if !model.search.is_empty() {
        let clear = Rect::from_center_size(pos2(field.right() - 17.0, field.center().y), vec2(26.0, 26.0));
        let click = ui.interact(clear, ui.make_persistent_id("clear_search"), Sense::click());
        click.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Limpar a pesquisa"));
        let tone = if click.hovered() { palette.text } else { palette.weak };
        icons::draw(ui.painter(), clear.center(), 13.0, Icon::Close, tone);
        if click.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            model.search.clear();
            model.search_changed();
        }
    }
}

/// One chip of the line above the list: a way of narrowing it, or a folder of an account.
enum Chip {
    Show(Show),
    Folder(usize, String),
}

/// The chips that narrow the list, then the folders of the accounts in view. When they do not
/// fit, the line slides sideways under the wheel. A folder's own menu renames or deletes it.
fn filters(ui: &mut Ui, model: &mut Model, palette: &Palette, accent: Color32) -> Option<Action> {
    let unread = model.unread_in_scope();
    let mut chips = vec![
        (Chip::Show(Show::Everything), "Tudo".to_owned(), model.folder.is_none() && model.show == Show::Everything),
        (
            Chip::Show(Show::Unread),
            if unread > 0 { format!("Não lidas {}", format::badge_text(unread)) } else { "Não lidas".to_owned() },
            model.folder.is_none() && model.show == Show::Unread,
        ),
        (Chip::Show(Show::Groups), "Grupos".to_owned(), model.folder.is_none() && model.show == Show::Groups),
    ];
    // Offered where an account in view has groups in a community, and while it is chosen.
    let tabs = match model.scope {
        Scope::All => 0..model.tabs.len(),
        Scope::Account(index) => index..(index + 1).min(model.tabs.len()),
    };
    if model.show == Show::Communities || model.tabs[tabs].iter().any(|tab| !tab.communities.is_empty()) {
        chips.push((
            Chip::Show(Show::Communities),
            "Comunidades".to_owned(),
            model.folder.is_none() && model.show == Show::Communities,
        ));
    }
    // With more than one account in view, a folder carries the colour of its own.
    let mixed = model.scope == Scope::All && model.tabs.len() > 1;
    let shown = model.folder_shown().map(|(tab, folder)| (tab, folder.id.clone()));
    for (tab, folder) in model.folders_in_scope() {
        let selected = shown.as_ref().is_some_and(|(at, id)| *at == tab && *id == folder.id);
        chips.push((Chip::Folder(tab, folder.id.clone()), folder.name.clone(), selected));
    }
    let mut chosen = None;
    let mut asked = None;
    // The wheel of a mouse turns up and down: over this line it slides it sideways.
    let line = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), 42.0));
    let over = ui.rect_contains_pointer(line);
    let output = egui::ScrollArea::horizontal()
        .id_salt("filters")
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .show(ui, |ui| {
            let turned = ui.input(|input| input.smooth_scroll_delta.y);
            if over && turned != 0.0 {
                ui.scroll_with_delta(vec2(turned, 0.0));
                ui.input_mut(|input| input.smooth_scroll_delta.y = 0.0);
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.add_space(6.0);
                for (index, (chip, label, selected)) in chips.iter().enumerate() {
                    let (color, fill) = if *selected {
                        (palette.chip_text(accent), palette.chip_fill(accent))
                    } else {
                        (palette.weak, palette.raised)
                    };
                    let dot = match chip {
                        Chip::Folder(tab, _) if mixed => Some(account_color(model.tabs[*tab].profile.color)),
                        _ => None,
                    };
                    let font = if *selected { fonts::semibold(13.0) } else { fonts::medium(13.0) };
                    let galley = ui.painter().layout_no_wrap(label.clone(), font, color);
                    let lead = if dot.is_some() { 14.0 } else { 0.0 };
                    let (rect, response) =
                        ui.allocate_exact_size(vec2(galley.size().x + 28.0 + lead, 42.0), Sense::click());
                    let rect = Rect::from_center_size(rect.center(), vec2(rect.width(), 30.0));
                    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
                    response.widget_info(|| WidgetInfo::selected(Role::Button, true, *selected, label.clone()));
                    let fill = if response.hovered() && !*selected { palette.selected } else { fill };
                    ui.painter().rect_filled(rect, 15.0, fill);
                    if let Some(dot) = dot {
                        ui.painter().circle_filled(pos2(rect.left() + 17.0, rect.center().y), 4.0, dot);
                    }
                    let at = pos2(
                        rect.center().x + lead / 2.0 - galley.size().x / 2.0,
                        rect.center().y - galley.size().y / 2.0,
                    );
                    ui.painter().galley(at, galley, color);
                    if response.clicked() {
                        chosen = Some(index);
                    }
                    if let Chip::Folder(tab, id) = chip {
                        menu::context(&response, palette, menu::NARROW, |ui| {
                            if menu::item(ui, palette, Icon::Pencil, "Renomear pasta…") {
                                asked = Some(Action::RenameFolder(*tab, id.clone()));
                                ui.close();
                            }
                            if menu::danger(ui, palette, Icon::Trash, "Apagar pasta…") {
                                asked = Some(Action::DeleteFolder(*tab, id.clone()));
                                ui.close();
                            }
                        });
                    }
                }
                ui.add_space(6.0);
            });
        });
    // Where more of the line is hidden, its edge fades into the panel.
    let (shown, whole, offset) = (output.inner_rect, output.content_size.x, output.state.clamped_offset().x);
    let painter = ui.painter_at(shown);
    let fade = |from: f32, to: f32| {
        let mut mesh = egui::Mesh::default();
        let rect = Rect::from_x_y_ranges(from.min(to)..=from.max(to), shown.y_range());
        let (left, right) = if from < to {
            (palette.panel.gamma_multiply(0.0), palette.panel)
        } else {
            (palette.panel, palette.panel.gamma_multiply(0.0))
        };
        mesh.colored_vertex(rect.left_top(), left);
        mesh.colored_vertex(rect.right_top(), right);
        mesh.colored_vertex(rect.right_bottom(), right);
        mesh.colored_vertex(rect.left_bottom(), left);
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(0, 2, 3);
        painter.add(mesh);
    };
    if offset + shown.width() < whole - 1.0 {
        fade(shown.right() - 32.0, shown.right());
    }
    if offset > 1.0 {
        fade(shown.left() + 32.0, shown.left());
    }
    match chosen.map(|index| &chips[index].0) {
        Some(Chip::Show(show)) => model.set_show(*show),
        Some(Chip::Folder(tab, id)) => model.set_folder(*tab, id),
        None => {}
    }
    asked
}

// ---------------------------------------------------------------------------
// Rows
// ---------------------------------------------------------------------------

fn rows(ui: &mut Ui, model: &mut Model, palette: &Palette, narrow: bool) -> Option<Action> {
    if model.list.is_empty() {
        if !narrow {
            empty(ui, model, palette);
        }
        return None;
    }
    // The topics of a group are all of the one account the group is of.
    let mixed = model.scope == Scope::All && model.tabs.len() > 1 && model.forum.is_none();
    let mut open = None;
    let mut asked = None;
    let now = Timestamp::now();
    ui.spacing_mut().item_spacing.y = 0.0;
    egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(
        ui,
        if narrow { ROW_HEIGHT - 8.0 } else { ROW_HEIGHT },
        model.list.len(),
        |ui, range| {
            for position in range {
                let entry = model.list[position];
                let (tab, row) = model.entry(entry);
                // A group with topics is where the topic on screen is.
                let selected = model.is_open(entry.tab, &row.chat.jid)
                    || model
                        .current_chat()
                        .is_some_and(|(open, jid)| open == entry.tab && jid.forum().as_ref() == Some(&row.chat.jid));
                let face = model.faces.borrow_mut().get(ui.ctx(), &tab.handle, &row.chat.jid);
                let response = if narrow {
                    // Named only to whoever puts the pointer on the face.
                    let named =
                        if mixed { format!("{} · {}", row.title, tab.profile.label) } else { row.title.clone() };
                    paint_face_row(ui, tab, row, face, selected, mixed, palette).on_hover_text(named)
                } else {
                    let typing = model.typing_in(tab.handle.id(), &row.chat.jid);
                    paint_row(ui, tab, row, face, selected, mixed, typing.as_deref(), palette)
                };
                if response.clicked() {
                    open = Some((entry.tab, row.chat.jid.clone()));
                }
                menu::context(&response, palette, menu::WIDE, |ui| {
                    if let Some(act) = row_menu(ui, tab, row, face, now, palette) {
                        asked = Some((entry.tab, row.chat.jid.clone(), act));
                        ui.close();
                    }
                });
            }
        },
    );
    if let Some((tab, jid)) = open {
        let forum = model.tabs[tab].chats.iter().any(|row| row.chat.jid == jid && is_forum(&row.chat));
        if forum { model.open_forum(tab, &jid) } else { model.open_chat(tab, &jid) }
    }
    let (tab, jid, act) = asked?;
    match act {
        RowAct::Pin(pinned) => model.pin_chat(tab, &jid, pinned),
        RowAct::Mute(millis) => model.mute_chat(tab, &jid, millis),
        RowAct::Ring => model.unmute_chat(tab, &jid),
        RowAct::Read => model.mark_chat_read(tab, &jid),
        RowAct::Details => return Some(Action::Details(tab, jid)),
        RowAct::Delete => return Some(Action::DeleteChat(tab, jid)),
        RowAct::EndGroup => return Some(Action::EndGroup(tab, jid)),
        RowAct::Folder(id, inside) => model.change_folder(tab, FolderChange::Chat { id, chat: jid, inside }),
        RowAct::NewFolder => return Some(Action::NewFolder(tab, jid)),
    }
    None
}

/// A group whose talk is sorted into topics, which opens as their list.
fn is_forum(chat: &zapspace_model::Chat) -> bool {
    chat.flags.has(zapspace_model::ChatFlags::FORUM) && !chat.jid.is_topic() && chat.jid.is_telegram()
}

/// The face of a chat: its picture, else its initials; a topic of a group has a sign of its own.
fn paint_face(painter: &egui::Painter, center: egui::Pos2, radius: f32, row: &ChatRow, face: Option<egui::TextureId>) {
    match face {
        _ if row.chat.jid.is_topic() => paint::topic(painter, center, radius, row.tint),
        Some(texture) => paint::face(painter, center, radius, texture),
        None => paint::avatar(painter, center, radius, row.tint, &row.initials),
    }
}

/// The menu of a chat in the list, on a right click: who it is, then what can be done to it
/// without opening it. Muting is one line of three choices, not three lines.
fn row_menu(
    ui: &mut Ui,
    tab: &AccountTab,
    row: &ChatRow,
    face: Option<egui::TextureId>,
    now: Timestamp,
    palette: &Palette,
) -> Option<RowAct> {
    let chat = &row.chat;
    let group = chat.is_group;
    // A topic is silenced and read on its own; the rest is its group's.
    let topic = chat.jid.is_topic();
    let mut act = None;

    menu_head(ui, tab, row, face, palette);
    menu::rule(ui, palette);
    if chat.unread > 0 && menu::item(ui, palette, Icon::Check, "Marcar como lida") {
        act = Some(RowAct::Read);
    }
    let (pin_label, pinned) = if chat.pinned { ("Desafixar", false) } else { ("Fixar no topo", true) };
    if !topic && menu::item(ui, palette, Icon::Pin, pin_label) {
        act = Some(RowAct::Pin(pinned));
    }
    let details = match format::chat_kind(chat) {
        Some("Canal") => "Dados do canal",
        Some("Bot") => "Dados do bot",
        _ if group => "Dados do grupo",
        _ => "Dados do contato",
    };
    if !topic && menu::item(ui, palette, Icon::Info, details) {
        act = Some(RowAct::Details);
    }
    // A topic with nothing unread has nothing above the silencing.
    if !topic || chat.unread > 0 {
        menu::rule(ui, palette);
    }
    if chat.is_muted(now) {
        if menu::item(ui, palette, Icon::Bell, "Reativar som") {
            act = Some(RowAct::Ring);
        }
    } else if let Some(millis) = mute_choices(ui, palette) {
        act = Some(RowAct::Mute(millis));
    }
    if topic {
        return act;
    }
    // The folders of the account, each ticked when the chat is in it.
    if tab.profile.channel.caps().folders {
        menu::rule(ui, palette);
        menu::note(ui, palette, "Pastas");
        for folder in &tab.folders {
            let inside = folder.holds(chat, now);
            if menu::choice(ui, palette, &folder.name, inside, true) {
                act = Some(RowAct::Folder(folder.id.clone(), !inside));
            }
        }
        if menu::item(ui, palette, Icon::Folder, "Nova pasta…") {
            act = Some(RowAct::NewFolder);
        }
    }
    menu::rule(ui, palette);
    // It cannot be undone: the window asks first, and says what goes with it.
    if menu::danger(ui, palette, Icon::Trash, "Apagar conversa…") {
        act = Some(RowAct::Delete);
    }
    // Leaving, closing and deleting a group, in one go: asked first too.
    // Where the service has no such thing, deleting the conversation is what leaves the group.
    let ends = group && tab.profile.channel != zapspace_model::Channel::Telegram;
    if ends && menu::danger(ui, palette, Icon::Close, "Sair e excluir grupo…") {
        act = Some(RowAct::EndGroup);
    }
    act
}

/// The top of the menu: the face, the name, and whose chat it is.
fn menu_head(ui: &mut Ui, tab: &AccountTab, row: &ChatRow, face: Option<egui::TextureId>, palette: &Palette) {
    const RADIUS: f32 = 17.0;
    let (rect, _) = ui.allocate_exact_size(vec2(menu::WIDE, 52.0), Sense::hover());
    let painter = ui.painter();
    let center = pos2(rect.left() + 10.0 + RADIUS, rect.center().y);
    paint_face(painter, center, RADIUS, row, face);
    let left = rect.left() + 10.0 + 2.0 * RADIUS + 11.0;
    let room = rect.right() - left - 8.0;
    let name = paint::ellipsis_galley(painter, &row.title, fonts::semibold(14.5), palette.text, room);
    painter.galley(pos2(left, rect.center().y - 18.0), name, palette.text);
    let kind = if row.chat.jid.is_topic() {
        "Tópico"
    } else if row.chat.is_group {
        "Grupo"
    } else {
        "Conversa"
    };
    let account = account_color(tab.profile.color);
    let under = format!("{kind} · {}", tab.profile.label);
    painter.circle_filled(pos2(left + 4.0, rect.center().y + 9.0), 4.0, account);
    let line = paint::ellipsis_galley(painter, &under, fonts::regular(12.0), palette.weak, room - 14.0);
    painter.galley(pos2(left + 13.0, rect.center().y + 1.5), line, palette.weak);
}

/// "Silenciar", and beside it for how long, as three small buttons on one line.
/// Returns the choice: so many milliseconds, or `None` for good.
fn mute_choices(ui: &mut Ui, palette: &Palette) -> Option<Option<i64>> {
    let (rect, _) = ui.allocate_exact_size(vec2(menu::WIDE, 30.0), Sense::hover());
    let painter = ui.painter();
    let icon_ink = mix(palette.weak, palette.text, 0.3);
    icons::draw(painter, pos2(rect.left() + 21.0, rect.center().y), 17.0, Icon::Muted, icon_ink);
    painter.text(
        pos2(rect.left() + 44.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        "Silenciar",
        fonts::regular(14.0),
        palette.text,
    );
    let choices = [("8 horas", Some(8 * HOUR)), ("1 semana", Some(7 * 24 * HOUR)), ("Sempre", None)];
    let (gap, side) = (6.0, 10.0);
    let width = (menu::WIDE - 2.0 * side - 2.0 * gap) / 3.0;
    let (row, _) = ui.allocate_exact_size(vec2(menu::WIDE, 32.0), Sense::hover());
    let mut chosen = None;
    for (index, (label, millis)) in choices.into_iter().enumerate() {
        let left = row.left() + side + index as f32 * (width + gap);
        let chip = Rect::from_min_size(pos2(left, row.top() + 2.0), vec2(width, 28.0));
        let response = ui.interact(chip, ui.scope_id().with(("mute", index)), Sense::click());
        response.widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("Silenciar: {label}")));
        let painter = ui.painter();
        let fill = if response.hovered() { palette.selected } else { palette.hover };
        painter.rect_filled(chip, 8.0, fill);
        painter.text(chip.center(), egui::Align2::CENTER_CENTER, label, fonts::regular(12.5), palette.text);
        if response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            chosen = Some(millis);
        }
    }
    ui.add_space(4.0);
    chosen
}

fn empty(ui: &mut Ui, model: &Model, palette: &Palette) {
    let waiting = model.scope_tab().filter(|tab| tab.chats.is_empty());
    let (title, detail) = if !model.search.trim().is_empty() {
        ("Nada encontrado".to_owned(), "Tente outro nome ou parte da última mensagem.".to_owned())
    } else if model.show == Show::Unread {
        ("Nenhuma conversa não lida".to_owned(), "Você está em dia.".to_owned())
    } else if model.show == Show::Groups {
        ("Nenhum grupo".to_owned(), "Os grupos dos seus números aparecem aqui.".to_owned())
    } else if model.show == Show::Communities {
        ("Nenhuma comunidade".to_owned(), "Os grupos das comunidades dos seus números aparecem aqui.".to_owned())
    } else if let Some(percent) = waiting.and_then(|tab| tab.history) {
        (format!("Sincronizando o histórico: {percent}%"), "As conversas aparecem aqui conforme chegam.".to_owned())
    } else if let Some(tab) = waiting.filter(|tab| tab.profile.channel == zapspace_model::Channel::Telegram) {
        if tab.link.needs_attention() || matches!(tab.link, zapspace_model::LinkState::Pairing(_)) {
            ("Conta ainda não conectada".to_owned(), "As conversas aparecem aqui depois de entrar na conta.".to_owned())
        } else {
            ("Nenhuma conversa ainda".to_owned(), "As conversas do Telegram aparecem aqui conforme chegam.".to_owned())
        }
    } else if waiting.is_some_and(|tab| tab.link.needs_attention()) {
        ("Conta ainda não vinculada".to_owned(), "As conversas aparecem aqui depois de vincular o celular.".to_owned())
    } else {
        ("Nenhuma conversa ainda".to_owned(), "Quando o celular enviar o histórico, ele aparece aqui.".to_owned())
    };
    ui.add_space(48.0);
    ui.vertical_centered(|ui| {
        ui.label(egui::RichText::new(title).font(fonts::semibold(15.0)).color(palette.text));
        ui.add_space(4.0);
        ui.label(egui::RichText::new(detail).font(fonts::regular(13.0)).color(palette.weak));
    });
}

/// A chat in the narrow list: its face, and how much is unread.
fn paint_face_row(
    ui: &mut Ui,
    tab: &AccountTab,
    row: &ChatRow,
    face: Option<egui::TextureId>,
    selected: bool,
    mixed: bool,
    palette: &Palette,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT - 8.0), Sense::click());
    let chat = &row.chat;
    response.widget_info(|| {
        let unread = if chat.unread > 0 { format!(", {} não lida(s)", chat.unread) } else { String::new() };
        WidgetInfo::labeled(Role::Button, true, format!("{}{unread}", row.title))
    });
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let painter = ui.painter();
    let account = account_color(tab.profile.color);
    let background = if selected {
        palette.selected
    } else if response.hovered() {
        palette.hover
    } else {
        palette.panel
    };
    if background != palette.panel {
        painter.rect_filled(rect, 0.0, background);
    }
    let avatar = rect.center();
    paint_face(painter, avatar, AVATAR_RADIUS, row, face);
    if mixed {
        paint::dot(painter, avatar + vec2(17.5, 17.5), 6.0, account, background);
    }
    if chat.unread > 0 {
        let fill = if chat.muted_until.is_some() { palette.weak } else { account };
        paint::pill(
            painter,
            pos2(rect.right() - 5.0, avatar.y - AVATAR_RADIUS + 5.0),
            &format::badge_text(chat.unread),
            fill,
            on_color(fill),
        );
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

#[allow(clippy::too_many_arguments)]
fn paint_row(
    ui: &mut Ui,
    tab: &AccountTab,
    row: &ChatRow,
    face: Option<egui::TextureId>,
    selected: bool,
    mixed: bool,
    typing: Option<&str>,
    palette: &Palette,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::click());
    let chat = &row.chat;
    response.widget_info(|| {
        let unread = if chat.unread > 0 { format!(", {} não lida(s)", chat.unread) } else { String::new() };
        let whose = if mixed { format!(", {}", tab.profile.label) } else { String::new() };
        WidgetInfo::labeled(Role::Button, true, format!("{}{unread}{whose}. {}", row.title, row.preview))
    });
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let painter = ui.painter();
    let account = account_color(tab.profile.color);
    let background = if selected {
        palette.selected
    } else if response.hovered() {
        palette.hover
    } else {
        palette.panel
    };
    if background != palette.panel {
        painter.rect_filled(rect, 0.0, background);
    }

    let avatar = pos2(rect.left() + 14.0 + AVATAR_RADIUS, rect.center().y);
    paint_face(painter, avatar, AVATAR_RADIUS, row, face);
    if mixed {
        // Whose chat it is, even before reading the name: the account's colour on the avatar's corner.
        paint::dot(painter, avatar + vec2(17.5, 17.5), 6.0, account, background);
    }

    let left = rect.left() + TEXT_LEFT;
    let unread = chat.unread > 0;
    let muted = chat.muted_until.is_some();
    // A group of a community says which, in a small line over its name.
    let community = tab.community_of(&chat.jid).map(|(community, _)| community.name.as_deref().unwrap_or("Comunidade"));
    let (first_line, second_line) = match community {
        Some(_) => (rect.top() + 34.0, rect.top() + 55.0),
        None => (rect.top() + 27.0, rect.top() + 50.0),
    };
    if let Some(name) = community {
        let room = rect.right() - 14.0 - left;
        paint::ellipsized(painter, pos2(left, rect.top() + 15.0), name, fonts::medium(10.5), palette.weak, room);
    }

    // First line, right side: the time, in the account's colour when there is something new, and the account's name.
    let stamp_color = if unread && !muted { account } else { palette.weak };
    let stamp = painter.layout_no_wrap(row.stamp.clone(), fonts::regular(11.5), stamp_color);
    let stamp_width = stamp.size().x;
    painter.galley(pos2(rect.right() - 14.0 - stamp_width, first_line - stamp.size().y / 2.0), stamp, stamp_color);
    let mut title_right = rect.right() - 14.0 - stamp_width - 10.0;
    let title_font = if unread { fonts::semibold(15.5) } else { fonts::medium(15.5) };
    if mixed {
        // The name comes first: the account's chip takes only the room the name leaves, and goes
        // away when that is too little (the colour on the avatar still says whose chat it is).
        let title_width = painter.layout_no_wrap(row.title.clone(), title_font.clone(), palette.text).size().x;
        let free = title_right - left - title_width - 8.0 - 14.0;
        let widest = free.min(78.0);
        if widest >= 34.0 {
            let mut job = egui::text::LayoutJob::simple_singleline(
                tab.profile.label.clone(),
                fonts::medium(10.5),
                palette.chip_text(account),
            );
            job.wrap = egui::text::TextWrapping::truncate_at_width(widest);
            let label = painter.layout_job(job);
            let chip = Rect::from_center_size(
                pos2(title_right - (label.size().x + 14.0) / 2.0, first_line),
                vec2(label.size().x + 14.0, 18.0),
            );
            painter.rect_filled(chip, 9.0, palette.chip_fill(account));
            painter.galley(chip.center() - label.size() / 2.0, label, palette.chip_text(account));
            title_right = chip.left() - 8.0;
        }
    }
    paint::ellipsized(painter, pos2(left, first_line), &row.title, title_font, palette.text, title_right - left);

    // Second line, right side: the counter, then the marks; the last message takes what is left.
    let mut right = rect.right() - 14.0;
    if unread {
        let fill = if muted { palette.weak } else { account };
        let taken =
            paint::pill(painter, pos2(right, second_line), &format::badge_text(chat.unread), fill, on_color(fill));
        right = taken.left() - 8.0;
    }
    // In the list of every account, a chat that is not of WhatsApp says which service it is of.
    let foreign = mixed && tab.profile.channel != zapspace_model::Channel::WhatsApp;
    // What kind of chat it is, where the service has more kinds than people and groups.
    let channel = chat.jid.is_channel();
    let program = !channel && chat.flags.has(zapspace_model::ChatFlags::BOT);
    // A closed topic: only who runs the group writes in it.
    let closed = chat.jid.is_topic() && chat.flags.has(zapspace_model::ChatFlags::READ_ONLY);
    if foreign {
        super::brand::draw(painter, pos2(right - 7.0, second_line), 14.0, tab.profile.channel);
        right -= 21.0;
    }
    for (shown, icon) in [
        (chat.pinned, Icon::Pin),
        (muted, Icon::Muted),
        (channel, Icon::Megaphone),
        (program, Icon::Robot),
        (is_forum(chat), Icon::Hash),
        (closed, Icon::Lock),
    ] {
        if shown {
            icons::draw(painter, pos2(right - 6.0, second_line), 13.0, icon, palette.weak);
            right -= 20.0;
        }
    }
    let preview_color = if unread { mix(palette.weak, palette.text, 0.55) } else { palette.weak };
    match typing {
        // Somebody is writing there: said in the place of the last message, for as long as it lasts.
        Some(typing) => {
            paint::ellipsized(
                painter,
                pos2(left, second_line),
                typing,
                fonts::medium(13.5),
                palette.link(),
                right - left,
            );
        }
        None => {
            paint::ellipsized(
                painter,
                pos2(left, second_line),
                &row.preview,
                fonts::regular(13.5),
                preview_color,
                right - left,
            );
        }
    }

    painter.line_segment(
        [pos2(left, rect.bottom() - 0.5), pos2(rect.right(), rect.bottom() - 0.5)],
        egui::Stroke::new(1.0, palette.line),
    );
    response
}
