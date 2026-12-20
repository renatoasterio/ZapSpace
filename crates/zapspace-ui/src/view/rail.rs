//! The rail of accounts along the left edge: "all accounts" on top, then one
//! tile per number, then the buttons that add and manage them.
//!
//! The tile is how the user knows which number they are in, so it carries the
//! account's own colour, the first letter of its name, a dot for the state of
//! the connection and a counter for what is unread; the name is written under it.

use eframe::egui::{self, Color32, CornerRadius, Rect, Response, Role, Sense, Stroke, StrokeKind, Ui, WidgetInfo};
use eframe::egui::{pos2, vec2};
use zapspace_model::LinkState;

use super::icons::{self, Icon};
use super::menu;
use super::paint;
use crate::fonts;
use crate::format;
use crate::state::{AccountTab, Model, Scope};
use crate::theme::{BROKEN, BUSY, Look, ONLINE, Palette, account_color, mix, on_color};

/// How wide the rail is.
pub const WIDTH: f32 = 76.0;
/// Room for one tile and its name.
const ITEM_HEIGHT: f32 = 74.0;
const TILE: f32 = 46.0;
const RADIUS: f32 = 15.0;

/// What the rail asks the window to open.
pub enum Action {
    Add,
    Manage,
    Edit(usize),
    /// What the account is set to on WhatsApp.
    Settings(usize),
    /// The history of calls of the account at this position.
    Calls(usize),
    Remove(usize),
    /// Say why the account at this position among the ones that did not open is not
    /// working, and offer to remove it.
    Broken(usize),
    /// Stop telling of the messages of the account at this position, or tell of them again.
    Quiet(usize, bool),
    /// The same, for every account at once.
    QuietAll(bool),
}

pub fn show(ui: &mut Ui, model: &mut Model) -> Option<Action> {
    let palette = Palette::of_ui(ui);
    let full = ui.available_rect_before_wrap();
    ui.allocate_rect(full, Sense::hover());
    let bottom_height = 3.0 * ITEM_HEIGHT + 14.0;
    let top = Rect::from_min_max(full.min + vec2(0.0, 6.0), pos2(full.max.x, full.max.y - bottom_height));
    let bottom = Rect::from_min_max(pos2(full.min.x, full.max.y - bottom_height), full.max);

    let mut go = None;
    let mut action = None;

    let mut accounts_ui = ui.new_child(egui::UiBuilder::new().max_rect(top));
    accounts_ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
    egui::ScrollArea::vertical()
        .id_salt("rail")
        .auto_shrink([false, false])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .show(&mut accounts_ui, |ui| {
            let (all, menu) = all_accounts(ui, model, &palette);
            if all.clicked() {
                go = Some(Scope::All);
            }
            if let Some(chosen) = menu {
                action = Some(chosen);
            }
            for index in 0..model.tabs.len() {
                let (response, menu) = account(ui, model, index, &palette);
                if response.clicked() {
                    go = Some(Scope::Account(index));
                }
                if let Some(chosen) = menu {
                    action = Some(chosen);
                }
            }
            for index in 0..model.broken.len() {
                if broken_account(ui, model, index, &palette).clicked() {
                    action = Some(Action::Broken(index));
                }
            }
        });

    let mut controls_ui = ui.new_child(egui::UiBuilder::new().max_rect(bottom));
    controls_ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
    controls_ui.painter().line_segment(
        [pos2(bottom.left() + 18.0, bottom.top() + 2.0), pos2(bottom.right() - 18.0, bottom.top() + 2.0)],
        Stroke::new(1.0, palette.line),
    );
    controls_ui.add_space(8.0);
    if control(&mut controls_ui, Icon::Plus, "Adicionar", "Adicionar um número ou uma conta do Telegram", &palette)
        .clicked()
    {
        action = Some(Action::Add);
    }
    if control(&mut controls_ui, Icon::Sliders, "Contas", "Gerenciar as contas", &palette).clicked() {
        action = Some(Action::Manage);
    }
    let looks = control(&mut controls_ui, Icon::Theme, "Tema", "Escolher a aparência da janela", &palette);
    let now = Look::current();
    let mut wanted = None;
    menu::dropdown(&looks, &palette, menu::NARROW, |ui| {
        menu::note(ui, &palette, "Aparência");
        for look in Look::ALL {
            if menu::choice(ui, &palette, look.name(), look == now, true) {
                wanted = Some(look);
                ui.close();
            }
        }
    });
    if let Some(look) = wanted.filter(|look| *look != now) {
        crate::theme::set_look(ui.ctx(), look);
    }

    if let Some(scope) = go {
        model.set_scope(scope);
    }
    action
}

/// Allocates one item of the rail and paints what every item has: the bar at the edge that says
/// "you are here" (a short one that grows on hover, a tall one when selected). Returns where the tile goes.
fn item(ui: &mut Ui, selected: bool, palette: &Palette, accent: Color32) -> (Response, Rect) {
    let (rect, response) = ui.allocate_exact_size(vec2(WIDTH, ITEM_HEIGHT), Sense::click());
    let tile = Rect::from_center_size(pos2(rect.center().x, rect.top() + 6.0 + TILE / 2.0), vec2(TILE, TILE));
    if ui.is_rect_visible(rect) {
        let target = if selected {
            30.0
        } else if response.hovered() {
            14.0
        } else {
            0.0
        };
        let height = ui.ctx().animate_value_with_time(response.id.with("bar"), target, 0.12);
        if height > 0.5 {
            let bar = Rect::from_center_size(pos2(rect.left() + 2.0, tile.center().y), vec2(4.0, height));
            let round = CornerRadius { nw: 0, sw: 0, ne: 2, se: 2 };
            ui.painter().rect_filled(bar, round, if selected { palette.text } else { mix(palette.rail, accent, 0.7) });
        }
    }
    (response.on_hover_cursor(egui::CursorIcon::PointingHand), tile)
}

/// The name under a tile, centred and cut with "…" when it does not fit.
fn name(ui: &Ui, tile: Rect, text: &str, selected: bool, palette: &Palette) {
    let color = if selected { palette.text } else { palette.weak };
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), fonts::medium(10.5), color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(WIDTH - 10.0);
    let galley = ui.painter().layout_job(job);
    ui.painter().galley(pos2(tile.center().x - galley.size().x / 2.0, tile.bottom() + 6.0), galley, color);
}

fn selection_ring(ui: &Ui, tile: Rect, color: Color32) {
    if Look::current() == Look::Neon && ui.visuals().dark_mode {
        // The tile breathes: a halo that swells and fades.
        let turn = crate::theme::beat(ui.ctx(), 2.6);
        let swell = 0.5 - 0.5 * (turn * std::f32::consts::TAU).cos();
        for (step, strength) in [(1.0_f32, 0.34), (2.0, 0.20), (3.0, 0.10)] {
            let glow = color.gamma_multiply(strength * (0.45 + 0.55 * swell));
            let out = 3.5 + step * (2.0 + 1.5 * swell);
            ui.painter().rect_stroke(tile.expand(out), RADIUS + out, Stroke::new(2.0, glow), StrokeKind::Outside);
        }
    }
    ui.painter().rect_stroke(tile.expand(3.5), RADIUS + 3.5, Stroke::new(2.0, color), StrokeKind::Outside);
}

/// The tile that stands for every account at once.
fn all_accounts(ui: &mut Ui, model: &Model, palette: &Palette) -> (Response, Option<Action>) {
    let selected = model.scope == Scope::All;
    let (response, tile) = item(ui, selected, palette, palette.text);
    response.widget_info(|| WidgetInfo::selected(Role::Tab, true, selected, "Todas as contas"));
    if ui.is_rect_visible(tile) {
        let colors: Vec<Color32> = model.tabs.iter().take(4).map(|tab| account_color(tab.profile.color)).collect();
        let base = if response.hovered() { palette.selected } else { palette.raised };
        paint::mosaic(ui.painter(), tile, RADIUS, base, mix(base, palette.text, 0.10), &colors);
        if selected {
            selection_ring(ui, tile, palette.text);
        }
        name(ui, tile, "Todas", selected, palette);
        let unread = model.unread_chats();
        if unread > 0 {
            badge(ui, tile, unread, palette);
        }
        if model.messages_silent {
            quiet_mark(ui, tile, palette);
        }
    }
    let mut about = match model.unread_chats() {
        0 => "Todas as contas".to_owned(),
        1 => "Todas as contas\n1 conversa não lida".to_owned(),
        count => format!("Todas as contas\n{count} conversas não lidas"),
    };
    if model.messages_silent {
        about.push_str("\nNotificações desligadas em todas as contas");
    }
    let response = response.on_hover_text(about);
    let mut chosen = None;
    menu::context(&response, palette, menu::WIDE, |ui| {
        let (icon, words) = if model.messages_silent {
            (Icon::Bell, "Ativar notificações de todas as contas")
        } else {
            (Icon::Muted, "Silenciar notificações de todas as contas")
        };
        if menu::item(ui, palette, icon, words) {
            chosen = Some(Action::QuietAll(!model.messages_silent));
            ui.close();
        }
    });
    (response, chosen)
}

/// The mark of a tile whose messages are not told of: a struck bell at the corner the
/// other marks leave free.
fn quiet_mark(ui: &Ui, tile: Rect, palette: &Palette) {
    let mark = tile.left_top() + vec2(2.0, 2.0);
    ui.painter().circle_filled(mark, 9.0, palette.rail);
    icons::draw(ui.painter(), mark, 12.0, Icon::Muted, palette.weak);
}

/// The tile of an account that did not open: faded, with a red mark. A click says why.
fn broken_account(ui: &mut Ui, model: &Model, index: usize, palette: &Palette) -> Response {
    let account = &model.broken[index];
    let color = account_color(account.color);
    let (response, tile) = item(ui, false, palette, color);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("{}, não abriu", account.label)));
    if ui.is_rect_visible(tile) {
        let fill = mix(palette.rail, palette.muted_tile(color), if response.hovered() { 0.75 } else { 0.45 });
        let letter = format::first_letter(&account.label);
        paint::tile(ui.painter(), tile, RADIUS, fill, &letter, palette.weak);
        name(ui, tile, &account.label, false, palette);
        let mark = tile.right_bottom() - vec2(2.0, 2.0);
        paint::dot(ui.painter(), mark, 7.0, palette.alert, palette.rail);
        ui.painter().text(mark, egui::Align2::CENTER_CENTER, "!", fonts::bold(11.0), Color32::WHITE);
    }
    response.on_hover_text(format!("{}\nNão abriu: clique para ver por quê", account.label))
}

/// The tile of the account at `index`, and what its menu asked for.
fn account(ui: &mut Ui, model: &Model, index: usize, palette: &Palette) -> (Response, Option<Action>) {
    let tab = &model.tabs[index];
    let selected = model.scope == Scope::Account(index);
    let color = account_color(tab.profile.color);
    let (response, tile) = item(ui, selected, palette, color);
    let status = format::status_label(tab.profile.channel, &tab.link);
    response.widget_info(|| {
        let unread = if tab.unread.chats > 0 { format!(", {} não lida(s)", tab.unread.chats) } else { String::new() };
        WidgetInfo::selected(Role::Tab, true, selected, format!("{}, {}{unread}", tab.profile.label, status))
    });
    if ui.is_rect_visible(tile) {
        let fill = if selected {
            color
        } else if response.hovered() {
            mix(palette.muted_tile(color), color, 0.5)
        } else {
            palette.muted_tile(color)
        };
        let letter = format::first_letter(&tab.profile.label);
        paint::tile(ui.painter(), tile, RADIUS, fill, &letter, on_color(fill));
        if selected {
            selection_ring(ui, tile, color);
        }
        name(ui, tile, &tab.profile.label, selected, palette);
        paint::dot(
            ui.painter(),
            tile.right_bottom() - vec2(2.0, 2.0),
            5.0,
            state_color(&tab.link, palette),
            palette.rail,
        );
        if tab.unread.chats > 0 {
            badge(ui, tile, tab.unread.chats, palette);
        }
        if model.mixed_channels() {
            // Which service the account is of, at the corner the state leaves free.
            let mark = tile.left_bottom() + vec2(2.0, -2.0);
            ui.painter().circle_filled(mark, 9.0, palette.rail);
            super::brand::draw(ui.painter(), mark, 14.0, tab.profile.channel);
        }
        if tab.profile.quiet || model.messages_silent {
            quiet_mark(ui, tile, palette);
        }
    }
    let response = response.on_hover_text(hover_text(tab, model.messages_silent));
    let mut chosen = None;
    menu::context(&response, palette, menu::NARROW, |ui| {
        if !tab.link.is_online() && menu::item(ui, palette, Icon::Play, "Conectar") {
            tab.handle.start(None);
            ui.close();
        }
        if !matches!(tab.link, LinkState::Stopped) && menu::item(ui, palette, Icon::Pause, "Pausar (deixa de receber)")
        {
            tab.handle.stop();
            ui.close();
        }
        menu::rule(ui, palette);
        let (icon, words) = if tab.profile.quiet {
            (Icon::Bell, "Ativar notificações")
        } else {
            (Icon::Muted, "Silenciar notificações")
        };
        if menu::item(ui, palette, icon, words) {
            chosen = Some(Action::Quiet(index, !tab.profile.quiet));
            ui.close();
        }
        if tab.profile.channel.caps().calls && menu::item(ui, palette, Icon::Phone, "Ligações…") {
            chosen = Some(Action::Calls(index));
            ui.close();
        }
        if tab.profile.channel.caps().remote_settings
            && menu::item(ui, palette, Icon::Gear, "Configurações do WhatsApp…")
        {
            chosen = Some(Action::Settings(index));
            ui.close();
        }
        if menu::item(ui, palette, Icon::Pencil, "Editar nome, cor e som…") {
            chosen = Some(Action::Edit(index));
            ui.close();
        }
        menu::rule(ui, palette);
        if menu::danger(ui, palette, Icon::Trash, "Remover conta…") {
            chosen = Some(Action::Remove(index));
            ui.close();
        }
    });
    (response, chosen)
}

/// The colour of the dot on a tile: green when it works, amber while it is on its way, red when it needs the user.
pub fn state_color(link: &LinkState, palette: &Palette) -> Color32 {
    match link {
        LinkState::Online => ONLINE,
        LinkState::Connecting | LinkState::Reconnecting { .. } | LinkState::Pairing(_) => BUSY,
        LinkState::Stopped => palette.weak,
        _ => BROKEN,
    }
}

fn badge(ui: &Ui, tile: Rect, count: u32, palette: &Palette) {
    let text = format::badge_text(count);
    let painter = ui.painter();
    let galley = painter.layout_no_wrap(text.clone(), fonts::semibold(11.0), Color32::WHITE);
    let width = (galley.size().x + 12.0).max(20.0);
    let ring = Rect::from_min_size(pos2(tile.right() + 8.0 - width, tile.top() - 4.0), vec2(width, 20.0)).expand(2.5);
    painter.rect_filled(ring, 12.5, palette.rail);
    paint::pill(painter, pos2(tile.right() + 8.0, tile.top() + 6.0), &text, palette.alert, Color32::WHITE);
}

fn hover_text(tab: &AccountTab, all_quiet: bool) -> String {
    let mut text = tab.profile.label.clone();
    if tab.profile.channel != zapspace_model::Channel::WhatsApp {
        text.push('\n');
        text.push_str(format::channel_name(tab.profile.channel));
    }
    if let Some(phone) = tab.profile.phone.as_deref() {
        text.push('\n');
        text.push_str(&format::pretty_digits(phone));
    }
    text.push('\n');
    text.push_str(&match tab.history {
        Some(percent) if matches!(tab.link, LinkState::Connecting) => format!("Sincronizando o histórico: {percent}%"),
        _ => format::status_label(tab.profile.channel, &tab.link).to_owned(),
    });
    if tab.unread.chats > 0 {
        text.push_str(&format!("\n{} conversa(s) não lida(s), {} mensagem(ns)", tab.unread.chats, tab.unread.messages));
    }
    if all_quiet {
        text.push_str("\nNotificações desligadas em todas as contas");
    } else if tab.profile.quiet {
        text.push_str("\nNotificações desligadas");
    }
    text
}

/// A button of the bottom of the rail.
fn control(ui: &mut Ui, icon: Icon, label: &str, hint: &str, palette: &Palette) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(WIDTH, ITEM_HEIGHT), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, hint));
    let tile = Rect::from_center_size(pos2(rect.center().x, rect.top() + 6.0 + TILE / 2.0), vec2(TILE, TILE));
    if ui.is_rect_visible(rect) {
        let fill = if response.hovered() { palette.selected } else { palette.raised };
        let painter = ui.painter();
        painter.rect_filled(tile, RADIUS, fill);
        icons::draw(painter, tile.center(), 22.0, icon, if response.hovered() { palette.text } else { palette.weak });
        name(ui, tile, label, false, palette);
    }
    response.on_hover_text(hint).on_hover_cursor(egui::CursorIcon::PointingHand)
}
