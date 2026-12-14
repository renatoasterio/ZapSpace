//! Linking an account: the QR code to scan or the code to type for a number, and the
//! steps that enter a Telegram account.
//!
//! The user does this with their own phone. Nothing here is
//! automatic: the account only connects when it is added or asked to start, and what
//! a step asks for is sent only when the user says so.

use eframe::egui::{self, Align2, Color32, Key, Painter, Rect, RichText, Sense, Ui, pos2, vec2};
use qrcode::{Color as QrColor, QrCode};
use zapspace_model::{
    AccountId, Channel, LinkState, LoginAsk, LoginInput, LoginProblem, LoginStep, PairingPrompt, Secret,
};
use zeroize::Zeroizing;

use super::paint;
use crate::engine::Control;
use crate::fonts;
use crate::format;
use crate::state::{AccountTab, Model};
use crate::theme::{Palette, account_color, mix, on_color};

/// The widest the steps and the code get, however wide the window is.
const COLUMN: f32 = 440.0;

/// The modules of the last QR code, so that it is built when WhatsApp rotates
/// it (every few seconds at most) and not on every frame.
#[derive(Default)]
pub struct QrCache {
    data: String,
    modules: Vec<bool>,
    width: usize,
}

impl QrCache {
    fn get(&mut self, data: &str) -> Option<(&[bool], usize)> {
        if self.data != data {
            let code = QrCode::new(data.as_bytes()).ok()?;
            self.width = code.width();
            self.modules = code.to_colors().into_iter().map(|color| color == QrColor::Dark).collect();
            self.data = data.to_owned();
        }
        Some((&self.modules, self.width))
    }
}

/// What is being typed to enter a Telegram account. It belongs to one step of one
/// account: anything else on screen wipes it.
#[derive(Default)]
pub struct Login {
    account: Option<AccountId>,
    step: Option<&'static str>,
    app_id: String,
    app_hash: Zeroizing<String>,
    phone: String,
    code: Zeroizing<String>,
    password: Zeroizing<String>,
    /// The phone number last sent: one the service banned is not sent again as it is.
    sent_phone: String,
    /// The first field takes the cursor when the step appears.
    focus: bool,
}

impl Login {
    /// Keeps what is typed only while the same step of the same account is on screen.
    fn follow(&mut self, account: AccountId, step: &'static str) {
        if self.account != Some(account) || self.step != Some(step) {
            *self = Self { account: Some(account), step: Some(step), focus: true, ..Self::default() };
        }
    }
}

/// Whether the account on screen is waiting to be linked, so that this screen replaces the conversation.
pub fn applies(model: &Model) -> bool {
    model.scope_tab().is_some_and(|tab| match tab.link {
        LinkState::Pairing(_) | LinkState::NotLinked => true,
        // A Telegram account whose session was ended has nothing to show but the way back in.
        LinkState::LoggedOut => tab.profile.channel == Channel::Telegram,
        _ => false,
    })
}

/// Draws the screen.
pub fn show(ui: &mut Ui, model: &Model, cache: &mut QrCache, login: &mut Login, control: &Control) {
    let palette = Palette::of_ui(ui);
    let Some(tab) = model.scope_tab() else {
        return;
    };
    if tab.profile.channel != Channel::Telegram {
        // Nothing typed to enter one account stays while another is on screen.
        *login = Login::default();
    }
    if tab.profile.channel == Channel::Telegram {
        telegram(ui, tab, &palette, cache, login, control);
        return;
    }
    let account = account_color(tab.profile.color);
    let rect = ui.available_rect_before_wrap();
    ui.allocate_rect(rect, Sense::hover());
    let painter = ui.painter().clone();
    painter.rect_filled(rect, 0.0, palette.canvas);

    let center_x = rect.center().x;
    let column = (rect.width() - 48.0).clamp(220.0, COLUMN);
    let mut y = (rect.top() + 34.0).max(rect.center().y - 290.0);

    // Whose number this is: the tile, and the name in the title.
    let mark = Rect::from_center_size(pos2(center_x, y + 22.0), vec2(44.0, 44.0));
    paint::tile(&painter, mark, 14.0, account, &format::first_letter(&tab.profile.label), on_color(account));
    y += 62.0;
    painter.text(
        pos2(center_x, y),
        Align2::CENTER_CENTER,
        format!("Vincular \"{}\"", tab.profile.label),
        fonts::bold(24.0),
        palette.text,
    );
    y += 34.0;

    match &tab.link {
        LinkState::Pairing(PairingPrompt::Qr(data)) => {
            y = steps(
                &painter,
                &palette,
                account,
                center_x,
                y,
                column,
                &[
                    "Abra o WhatsApp no celular deste número.",
                    "Toque em Configurações, depois em Aparelhos conectados, depois em Conectar um aparelho.",
                    "Aponte a câmera do celular para este código.",
                ],
            );
            y += 18.0;
            let size = 296.0_f32.min((rect.bottom() - y - 64.0).max(160.0));
            let qr_rect = Rect::from_center_size(pos2(center_x, y + size / 2.0), vec2(size, size));
            // A soft shadow, so that the white card sits on the canvas instead of cutting a hole in it.
            let shadow = egui::Shadow {
                offset: [0, 10],
                blur: 32,
                spread: 0,
                color: Color32::from_black_alpha(if palette.dark { 130 } else { 36 }),
            };
            painter.add(shadow.as_shape(qr_rect, 16.0));
            match cache.get(data) {
                Some((modules, width)) => paint::qr(&painter, qr_rect, modules, width),
                None => {
                    painter.text(
                        qr_rect.center(),
                        Align2::CENTER_CENTER,
                        "Não foi possível desenhar o código.",
                        fonts::regular(13.0),
                        palette.weak,
                    );
                }
            }
            y = qr_rect.bottom() + 18.0;
            let note = fonts::regular(12.0);
            y += paint::centered(
                &painter,
                center_x,
                y,
                "O código muda sozinho a cada poucos segundos.",
                note.clone(),
                palette.weak,
                column,
            );
            paint::centered(
                &painter,
                center_x,
                y + 2.0,
                "Este aplicativo não é o WhatsApp oficial.",
                note,
                palette.weak,
                column,
            );
        }
        LinkState::Pairing(PairingPrompt::Code(code)) => {
            y = steps(
                &painter,
                &palette,
                account,
                center_x,
                y,
                column,
                &[
                    "Abra o WhatsApp no celular deste número.",
                    "Toque em Configurações, Aparelhos conectados, Conectar um aparelho.",
                    "Escolha \"Conectar com número de telefone\" e digite o código abaixo.",
                ],
            );
            y += 34.0;
            let spaced: String = code.chars().flat_map(|ch| [ch, ' ']).collect();
            let galley =
                painter.layout_no_wrap(spaced.trim_end().to_owned(), egui::FontId::monospace(36.0), palette.text);
            let box_rect = Rect::from_center_size(pos2(center_x, y + 30.0), galley.size() + vec2(64.0, 40.0));
            painter.rect_filled(box_rect, 16.0, palette.raised);
            painter.galley(box_rect.center() - galley.size() / 2.0, galley, palette.text);
        }
        _ => {
            // Not linked and not asking to be: a button to start.
            paint::centered(
                &painter,
                center_x,
                y - 6.0,
                "Esta conta ainda não está vinculada a um celular.",
                fonts::regular(14.0),
                palette.weak,
                column,
            );
            let button_rect = Rect::from_center_size(pos2(center_x, y + 62.0), vec2(200.0, 42.0));
            let mut button_ui = ui.new_child(egui::UiBuilder::new().max_rect(button_rect));
            let button = egui::Button::new(
                egui::RichText::new("Vincular agora").font(fonts::semibold(14.5)).color(on_color(account)),
            )
            .fill(account)
            .corner_radius(21)
            .min_size(button_rect.size());
            if button_ui.add(button).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                tab.handle.start(None);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Telegram
// ---------------------------------------------------------------------------

/// What the user chose on the screen that enters a Telegram account, this frame.
enum Chose {
    Send(LoginInput),
    /// Start the account again, from the first step.
    Start,
    /// In the demo: the pretend phone reads the code.
    PretendScan,
}

/// The screen that enters a Telegram account: the code to scan, or one question at a time.
fn telegram(
    ui: &mut Ui,
    tab: &AccountTab,
    palette: &Palette,
    cache: &mut QrCache,
    login: &mut Login,
    control: &Control,
) {
    let account = account_color(tab.profile.color);
    let rect = ui.available_rect_before_wrap();
    ui.allocate_rect(rect, Sense::hover());
    let painter = ui.painter().clone();
    painter.rect_filled(rect, 0.0, palette.canvas);

    let center_x = rect.center().x;
    let column = (rect.width() - 48.0).clamp(220.0, COLUMN);
    let scanning = matches!(tab.link, LinkState::Pairing(PairingPrompt::Qr(_)));
    let mut y = (rect.top() + 34.0).max(rect.center().y - if scanning { 300.0 } else { 220.0 });

    let mark = Rect::from_center_size(pos2(center_x, y + 22.0), vec2(44.0, 44.0));
    paint::tile(&painter, mark, 14.0, account, &format::first_letter(&tab.profile.label), on_color(account));
    y += 62.0;
    painter.text(
        pos2(center_x, y),
        Align2::CENTER_CENTER,
        format!("Entrar em \"{}\"", tab.profile.label),
        fonts::bold(24.0),
        palette.text,
    );
    y += 34.0;

    let mut chose = None;
    match &tab.link {
        LinkState::Pairing(PairingPrompt::Qr(data)) => {
            login.follow(tab.handle.id(), "qr");
            y = steps(
                &painter,
                palette,
                account,
                center_x,
                y,
                column,
                &[
                    "Abra o Telegram no celular.",
                    "Toque em Configurações, depois em Dispositivos, depois em Conectar dispositivo.",
                    "Aponte a câmera do celular para este código.",
                ],
            );
            y += 14.0;
            let size = 264.0_f32.min((rect.bottom() - y - 118.0).max(150.0));
            let qr_rect = Rect::from_center_size(pos2(center_x, y + size / 2.0), vec2(size, size));
            let shadow = egui::Shadow {
                offset: [0, 10],
                blur: 32,
                spread: 0,
                color: Color32::from_black_alpha(if palette.dark { 130 } else { 36 }),
            };
            painter.add(shadow.as_shape(qr_rect, 16.0));
            match cache.get(data) {
                Some((modules, width)) => paint::qr(&painter, qr_rect, modules, width),
                None => {
                    painter.text(
                        qr_rect.center(),
                        Align2::CENTER_CENTER,
                        "Não foi possível desenhar o código.",
                        fonts::regular(13.0),
                        palette.weak,
                    );
                }
            }
            y = qr_rect.bottom() + 14.0;
            let below =
                Rect::from_min_max(pos2(center_x - column / 2.0, y), pos2(center_x + column / 2.0, rect.bottom()));
            let mut below_ui = centered_child(ui, below);
            if link(&mut below_ui, palette, "Entrar com o número de telefone").clicked() {
                chose = Some(Chose::Send(LoginInput::UsePhone));
            }
            if control.pretends()
                && link(&mut below_ui, palette, "Demonstração: ler o código com o celular de mentira").clicked()
            {
                chose = Some(Chose::PretendScan);
            }
            below_ui.add_space(4.0);
            note(&mut below_ui, palette, "O código muda sozinho de tempos em tempos.");
            note(&mut below_ui, palette, API_NOTE);
        }
        LinkState::Pairing(PairingPrompt::Ask(ask)) => {
            login.follow(tab.handle.id(), ask.step.name());
            let form = Rect::from_min_max(
                pos2(center_x - column / 2.0, y - 8.0),
                pos2(center_x + column / 2.0, rect.bottom()),
            );
            let mut form_ui = centered_child(ui, form);
            chose = question(&mut form_ui, palette, account, tab, ask, login);
        }
        state => {
            login.follow(tab.handle.id(), "out");
            let (said, label) = match state {
                LinkState::LoggedOut => (
                    "A sessão desta conta foi encerrada: pelo Telegram, ou por você em outro aparelho. As conversas \
                     que já estão neste computador continuam aqui.",
                    "Entrar de novo",
                ),
                _ => ("Esta conta ainda não entrou no Telegram.", "Entrar agora"),
            };
            let form = Rect::from_min_max(
                pos2(center_x - column / 2.0, y - 8.0),
                pos2(center_x + column / 2.0, rect.bottom()),
            );
            let mut form_ui = centered_child(ui, form);
            form_ui.label(RichText::new(said).font(fonts::regular(14.0)).color(palette.weak));
            form_ui.add_space(16.0);
            if submit(&mut form_ui, account, label, true, false).clicked() {
                chose = Some(Chose::Start);
            }
            form_ui.add_space(14.0);
            note(&mut form_ui, palette, API_NOTE);
        }
    }
    match chose {
        Some(Chose::Send(input)) => {
            if let LoginInput::Phone(phone) = &input {
                login.sent_phone.clone_from(phone);
            }
            tab.handle.login(input);
            // What was typed in secret is gone from here as soon as it is sent.
            login.app_hash = Zeroizing::default();
            login.code = Zeroizing::default();
            login.password = Zeroizing::default();
        }
        Some(Chose::Start) => tab.handle.start(None),
        Some(Chose::PretendScan) => {
            control.pretend_scan(tab.handle.id());
        }
        None => {}
    }
}

/// What every screen of the entry says at its foot: whose rules this follows.
const API_NOTE: &str = "Este aplicativo não é o Telegram oficial: ele usa a API do Telegram.";

/// One question of the entry: what is asked, where to type it, and the ways out of the step.
fn question(
    ui: &mut Ui,
    palette: &Palette,
    account: Color32,
    tab: &AccountTab,
    ask: &LoginAsk,
    login: &mut Login,
) -> Option<Chose> {
    let mut chose = None;
    let busy = ask.busy;
    // While the service asks for a wait nothing is sent, and nothing is sent again by itself
    // once it is over: the button comes back and the user decides.
    let waiting = match ask.problem {
        Some(LoginProblem::Wait(secs)) => {
            let left = format::wait_left(secs, tab.link_since.elapsed().as_secs_f64());
            (left > 0).then_some(left)
        }
        _ => None,
    };
    if waiting.is_some() {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
    }
    let enter = ui.input(|input| input.key_pressed(Key::Enter));
    let focus = std::mem::take(&mut login.focus);
    let text = |words: &str| RichText::new(words).font(fonts::regular(14.0)).color(palette.weak);
    let field = |ui: &mut Ui, text: &mut String, hint: &str, secret: bool, most: usize, wide: f32| {
        ui.add_enabled(
            !busy,
            egui::TextEdit::singleline(text)
                .font(fonts::regular(16.0))
                .password(secret)
                .hint_text(hint)
                .char_limit(most)
                .align(egui::Align2::CENTER_CENTER)
                .desired_width(wide)
                .margin(vec2(14.0, 11.0)),
        )
    };
    let wide = ui.available_width().min(320.0);

    let first;
    let mut second = None;
    let (label, ready, input) = match &ask.step {
        LoginStep::Credentials => {
            ui.label(text(
                "Informe os dados do aplicativo que você registrou em my.telegram.org, em \"API development \
                 tools\". Eles ficam cifrados neste computador e só são enviados ao Telegram.",
            ));
            ui.add_space(12.0);
            first = Some(field(ui, &mut login.app_id, "api_id", false, 12, wide));
            ui.add_space(2.0);
            second = Some(field(ui, &mut login.app_hash, "api_hash", true, 40, wide));
            let app = format::telegram_app(&login.app_id, &login.app_hash);
            if let Err(problem) = app
                && !login.app_id.trim().is_empty()
                && (problem == format::AppDataProblem::Id || !login.app_hash.trim().is_empty())
            {
                ui.label(RichText::new(format::app_data_text(problem)).font(fonts::regular(12.5)).color(palette.weak));
            }
            let input = app.ok().map(|app| LoginInput::Credentials(Secret::new(app.as_str())));
            ("Continuar", input.is_some(), input)
        }
        LoginStep::Phone => {
            ui.label(text("Digite o número de telefone da conta, com o código do país e o DDD."));
            ui.add_space(12.0);
            first = Some(field(ui, &mut login.phone, "+55 11 91234-5678", false, 24, wide));
            let digits = login.phone.chars().filter(char::is_ascii_digit).count();
            // A number the service banned is not sent again as it is.
            let refused =
                ask.problem.is_some_and(|problem| !format::login_can_retry(problem)) && login.phone == login.sent_phone;
            let ready = (8..=15).contains(&digits) && !refused;
            ("Enviar código", ready, ready.then(|| LoginInput::Phone(login.phone.trim().to_owned())))
        }
        LoginStep::Code { sent_to, via, length } => {
            ui.label(text(&format::code_sent_text(*via, sent_to)));
            ui.add_space(12.0);
            let most = length.map_or(12, usize::from);
            first = Some(field(ui, &mut login.code, "Código", false, most, wide.min(220.0)));
            let typed = login.code.trim().len();
            let ready = typed > 0 && length.is_none_or(|length| typed == usize::from(length));
            ("Entrar", ready, ready.then(|| LoginInput::Code(Secret::new(login.code.trim()))))
        }
        LoginStep::Password { hint } => {
            ui.label(text("Esta conta tem a verificação em duas etapas. Digite a senha que você criou no Telegram."));
            if let Some(hint) = hint.as_deref().filter(|hint| !hint.trim().is_empty()) {
                ui.add_space(4.0);
                ui.label(RichText::new(format!("Dica: {hint}")).font(fonts::medium(13.0)).color(palette.text));
            }
            ui.add_space(12.0);
            first = Some(field(ui, &mut login.password, "Senha", true, 256, wide));
            let ready = !login.password.is_empty();
            ("Entrar", ready, ready.then(|| LoginInput::Password(Secret::new(&**login.password))))
        }
    };
    if let (Some(first), true) = (&first, focus) {
        first.request_focus();
    }
    if let Some(problem) = ask.problem {
        ui.add_space(6.0);
        ui.label(
            RichText::new(format::login_problem_text(problem)).font(fonts::regular(13.0)).color(palette.warning_text),
        );
    }
    ui.add_space(14.0);
    let label = match waiting {
        Some(left) => format::wait_text(left),
        None if busy => "Enviando…".to_owned(),
        None => label.to_owned(),
    };
    let enabled = ready && !busy && waiting.is_none();
    // Enter answers the step only when it was pressed in one of its own fields: pressed in
    // the search of the list, or in a dialog, it is not an answer.
    let left = |field: &Option<egui::Response>| field.as_ref().is_some_and(egui::Response::lost_focus);
    let enter = enter && (left(&first) || left(&second));
    if (submit(ui, account, &label, enabled, busy).clicked() || (enter && enabled))
        && let Some(input) = input
    {
        chose = Some(Chose::Send(input));
    }
    ui.add_space(10.0);
    // The ways out of the step: never while an answer is on its way.
    if !busy {
        if !matches!(ask.step, LoginStep::Credentials) && link(ui, palette, "Entrar com QR code").clicked() {
            chose = Some(Chose::Send(LoginInput::UseQr));
        }
        if matches!(ask.step, LoginStep::Code { .. } | LoginStep::Password { .. })
            && link(ui, palette, "Recomeçar").clicked()
        {
            chose = Some(Chose::Send(LoginInput::StartOver));
        }
    }
    ui.add_space(8.0);
    note(ui, palette, API_NOTE);
    chose
}

/// A column whose lines are centred, for the widgets under the title.
fn centered_child(ui: &mut Ui, rect: Rect) -> Ui {
    let mut child =
        ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::top_down(egui::Align::Center)));
    child.spacing_mut().item_spacing.y = 6.0;
    child
}

/// The button that answers a step, in the account's colour; with a wheel while the answer travels.
fn submit(ui: &mut Ui, account: Color32, label: &str, enabled: bool, busy: bool) -> egui::Response {
    let button = egui::Button::new(RichText::new(label).font(fonts::semibold(14.5)).color(on_color(account)))
        .fill(account)
        .corner_radius(21)
        .min_size(vec2(220.0, 42.0));
    let response = ui.add_enabled(enabled, button);
    if busy {
        let wheel =
            Rect::from_center_size(pos2(response.rect.left() + 26.0, response.rect.center().y), vec2(16.0, 16.0));
        ui.put(wheel, egui::Spinner::new().size(16.0).color(on_color(account)));
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Words that are a button: another way to go on from where the screen is.
fn link(ui: &mut Ui, palette: &Palette, label: &str) -> egui::Response {
    let button = egui::Button::new(RichText::new(label).font(fonts::medium(13.5)).color(palette.link())).frame(false);
    ui.add(button).on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn note(ui: &mut Ui, palette: &Palette, text: &str) {
    ui.label(RichText::new(text).font(fonts::regular(12.0)).color(palette.weak));
}

/// The instructions, numbered because they are a sequence: a disc with the number, then the sentence.
/// Returns the height reached.
fn steps(
    painter: &Painter,
    palette: &Palette,
    account: Color32,
    center_x: f32,
    mut y: f32,
    column: f32,
    steps: &[&str],
) -> f32 {
    let left = center_x - column / 2.0;
    for (index, step) in steps.iter().enumerate() {
        let galley = painter.layout(step.to_string(), fonts::regular(13.5), palette.text, column - 38.0);
        let height = galley.size().y.max(24.0);
        let disc = pos2(left + 12.0, y + 12.0);
        painter.circle_filled(disc, 12.0, mix(palette.canvas, account, if palette.dark { 0.30 } else { 0.22 }));
        painter.text(
            disc,
            Align2::CENTER_CENTER,
            (index + 1).to_string(),
            fonts::semibold(12.5),
            palette.chip_text(account),
        );
        painter.galley(pos2(left + 38.0, y + (height - galley.size().y) / 2.0), galley, palette.text);
        y += height + 10.0;
    }
    y
}
