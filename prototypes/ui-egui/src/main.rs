//! A throwaway egui window with ZapSpace's minimal screen, built only to be
//! measured. See ../README.md for the screen, the scenarios and how the numbers
//! are taken.

mod data;
mod probe;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, Color32, FontId, Rect, Sense, Ui, pos2, vec2};

// The timeline every prototype follows, in seconds since the process started.
const SCROLL_FROM: f64 = 2.0;
const SCROLL_TO: f64 = 8.0;
const CPU_CHECKPOINTS: [f64; 4] = [2.0, 8.0, 10.0, 18.0];
const SHOT_AT: f64 = 9.0;

const ROW_HEIGHT: f32 = 64.0;
const GAP: f32 = 6.0;
const DAY_HEIGHT: f32 = 30.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scenario {
    /// Tabs and the chat list; no conversation open.
    List,
    /// A conversation of 5,000 messages open at its latest message.
    Chat,
    /// As `Chat`, then the whole conversation scrolls past once.
    Scroll,
}

struct Args {
    scenario: Scenario,
    exit_after: Option<f64>,
    shot: Option<String>,
    /// Keeps the window above the others, so that it is never covered while it is measured.
    float: bool,
    /// Hides the window at this second and drops the conversation. egui cannot close a window and keep the process alive.
    hide_at: Option<f64>,
    /// Prints to stderr why each frame after the scripted scrolling happened. For debugging.
    why: bool,
    /// One frame in flight instead of two, which asks Metal for fewer drawables.
    low_latency: bool,
    /// Where the window opens, in points from the top left corner of the main display.
    at: Option<[f32; 2]>,
}

fn parse_args() -> Args {
    let mut args = Args {
        scenario: Scenario::Chat,
        exit_after: None,
        shot: None,
        float: false,
        hide_at: None,
        why: false,
        low_latency: false,
        at: None,
    };
    let mut words = std::env::args().skip(1);
    while let Some(word) = words.next() {
        match word.as_str() {
            "--scenario" => {
                args.scenario = match words.next().as_deref() {
                    Some("list") => Scenario::List,
                    Some("chat") => Scenario::Chat,
                    Some("scroll") => Scenario::Scroll,
                    other => panic!("unknown scenario {other:?}"),
                }
            }
            "--exit-after" => args.exit_after = words.next().and_then(|seconds| seconds.parse().ok()),
            "--shot" => args.shot = words.next(),
            "--float" => args.float = true,
            "--hide-at" => args.hide_at = words.next().and_then(|seconds| seconds.parse().ok()),
            "--why" => args.why = true,
            "--low-latency" => args.low_latency = true,
            "--at" => {
                let text = words.next().unwrap_or_default();
                let (x, y) = text.split_once(',').unwrap_or_else(|| panic!("--at wants X,Y, got {text:?}"));
                args.at = Some([x.parse().expect("--at X"), y.parse().expect("--at Y")]);
            }
            other => panic!("unknown argument {other}"),
        }
    }
    args
}

fn main() -> eframe::Result {
    let args = parse_args();
    let started = Instant::now();
    let frames = Arc::new(AtomicU64::new(0));
    let name = match args.scenario {
        Scenario::List => "list",
        Scenario::Chat => "chat",
        Scenario::Scroll => "scroll",
    };
    println!(r#"{{"event":"start","toolkit":"egui","scenario":"{name}","pid":{}}}"#, std::process::id());
    spawn_monitor(started, args.exit_after, frames.clone());

    let mut viewport =
        egui::ViewportBuilder::default().with_inner_size([1100.0, 720.0]).with_title("ZapSpace: protótipo egui");
    if args.float {
        viewport = viewport.with_always_on_top();
    }
    if let Some(at) = args.at {
        viewport = viewport.with_position(at);
    }
    let mut options = eframe::NativeOptions { viewport, ..Default::default() };
    if args.low_latency {
        options.wgpu_options.surface = eframe::egui_wgpu::SurfaceConfig::LOW_LATENCY;
    }
    eframe::run_native(
        "ZapSpace protótipo egui",
        options,
        Box::new(move |_| Ok(Box::new(Proto::new(args, started, frames)))),
    )
}

/// Prints the CPU time at fixed moments and ends the process on time, from a
/// thread of its own so that neither depends on the window being redrawn.
fn spawn_monitor(started: Instant, exit_after: Option<f64>, frames: Arc<AtomicU64>) {
    std::thread::spawn(move || {
        let wait_until = |seconds: f64| {
            let target = started + Duration::from_secs_f64(seconds);
            std::thread::sleep(target.saturating_duration_since(Instant::now()));
        };
        for checkpoint in CPU_CHECKPOINTS {
            wait_until(checkpoint);
            let (user, system) = probe::cpu_micros();
            println!(
                r#"{{"event":"cpu","t":{checkpoint},"user_us":{user},"sys_us":{system},"frames":{}}}"#,
                frames.load(Ordering::Relaxed)
            );
        }
        if let Some(end) = exit_after {
            wait_until(end);
            println!(r#"{{"event":"exit"}}"#);
            std::process::exit(0);
        }
    });
}

struct Open {
    chat: usize,
    messages: Vec<data::Message>,
    /// Height of each message as last laid out; zero means "not seen yet".
    heights: Vec<f32>,
    /// The wrap width `heights` were measured for.
    wrap: f32,
}

struct Proto {
    args: Args,
    started: Instant,
    frames: Arc<AtomicU64>,
    first_frame_logged: bool,
    shot_requested: bool,
    hidden: bool,
    account: usize,
    chats: Vec<data::Chat>,
    open: Option<Open>,
    composer: String,
    search: String,
    last_total: f32,
    last_view: f32,
}

impl Proto {
    fn new(args: Args, started: Instant, frames: Arc<AtomicU64>) -> Self {
        let mut proto = Self {
            args,
            started,
            frames,
            first_frame_logged: false,
            shot_requested: false,
            hidden: false,
            account: 0,
            chats: data::chats(0),
            open: None,
            composer: String::new(),
            search: String::new(),
            last_total: 0.0,
            last_view: 0.0,
        };
        if proto.args.scenario != Scenario::List {
            proto.open_chat(0);
        }
        proto
    }

    fn open_chat(&mut self, chat: usize) {
        let messages = data::conversation(self.account, chat, data::MESSAGES_PER_CHAT);
        println!(
            r#"{{"event":"opened","messages":{},"checksum":"{:016x}"}}"#,
            messages.len(),
            data::checksum(&messages)
        );
        let heights = vec![0.0; messages.len()];
        self.open = Some(Open { chat, messages, heights, wrap: 0.0 });
    }

    fn switch_account(&mut self, account: usize) {
        if account != self.account {
            self.account = account;
            self.chats = data::chats(account);
            self.open = None;
        }
    }

    /// Wakes the window up when the scenario needs it to move, and takes the
    /// screenshot. Outside those moments nothing asks for a redraw.
    fn drive(&mut self, ctx: &egui::Context, t: f64) {
        if self.args.scenario == Scenario::Scroll {
            if t < SCROLL_FROM {
                ctx.request_repaint_after(Duration::from_secs_f64(SCROLL_FROM - t + 0.01));
            } else if t <= SCROLL_TO + 0.5 {
                ctx.request_repaint();
            }
        }
        if let Some(at) = self.args.hide_at {
            if self.hidden {
            } else if t >= at {
                // What a chat app that keeps running in the background would do: the
                // window goes away and the UI lets go of what only the window needed.
                self.hidden = true;
                self.open = None;
                self.chats = Vec::new();
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            } else {
                ctx.request_repaint_after(Duration::from_secs_f64(at - t + 0.01));
            }
        }
        if let Some(path) = self.args.shot.clone() {
            if !self.shot_requested && t >= SHOT_AT {
                self.shot_requested = true;
                ctx.request_screenshot(move |image| {
                    let [width, height] = image.resolution();
                    let mut file = format!("P6\n{width} {height}\n255\n").into_bytes();
                    for pixel in image.pixels() {
                        file.extend_from_slice(&[pixel.r(), pixel.g(), pixel.b()]);
                    }
                    let _ = std::fs::write(&path, file);
                });
                ctx.request_repaint();
            } else if !self.shot_requested {
                ctx.request_repaint_after(Duration::from_secs_f64((SHOT_AT - t).max(0.0) + 0.01));
            }
        }
    }

    fn tabs(&mut self, ui: &mut Ui) {
        let mut clicked = None;
        ui.horizontal_centered(|ui| {
            for (index, account) in data::ACCOUNTS.iter().enumerate() {
                let (rect, response) = ui.allocate_exact_size(vec2(220.0, 42.0), Sense::click());
                let painter = ui.painter();
                if self.account == index {
                    painter.rect_filled(rect, 8.0, ui.visuals().selection.bg_fill.gamma_multiply(0.35));
                } else if response.hovered() {
                    painter.rect_filled(rect, 8.0, ui.visuals().widgets.hovered.weak_bg_fill);
                }
                let [r, g, b] = account.color;
                painter.circle_filled(pos2(rect.left() + 18.0, rect.center().y), 6.0, Color32::from_rgb(r, g, b));
                painter.text(
                    pos2(rect.left() + 34.0, rect.center().y - 8.0),
                    Align2::LEFT_CENTER,
                    account.label,
                    FontId::proportional(14.0),
                    ui.visuals().strong_text_color(),
                );
                painter.text(
                    pos2(rect.left() + 34.0, rect.center().y + 9.0),
                    Align2::LEFT_CENTER,
                    account.phone,
                    FontId::proportional(11.0),
                    ui.visuals().weak_text_color(),
                );
                if account.unread > 0 {
                    let center = pos2(rect.right() - 20.0, rect.center().y);
                    painter.circle_filled(center, 10.0, Color32::from_rgb(0x25, 0xD3, 0x66));
                    painter.text(
                        center,
                        Align2::CENTER_CENTER,
                        account.unread,
                        FontId::proportional(11.0),
                        Color32::BLACK,
                    );
                }
                if response.clicked() {
                    clicked = Some(index);
                }
            }
        });
        if let Some(index) = clicked {
            self.switch_account(index);
        }
    }

    fn chat_list(&mut self, ui: &mut Ui) {
        ui.add_space(8.0);
        ui.add(
            egui::TextEdit::singleline(&mut self.search)
                .hint_text("Pesquisar ou começar uma nova conversa")
                .desired_width(f32::INFINITY),
        );
        ui.add_space(6.0);
        ui.spacing_mut().item_spacing.y = 0.0;
        let mut clicked = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(
            ui,
            ROW_HEIGHT,
            self.chats.len(),
            |ui, range| {
                for index in range {
                    let chat = &self.chats[index];
                    let (rect, response) =
                        ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::click());
                    let painter = ui.painter();
                    if self.open.as_ref().is_some_and(|open| open.chat == index) {
                        painter.rect_filled(rect, 0.0, ui.visuals().selection.bg_fill.gamma_multiply(0.4));
                    } else if response.hovered() {
                        painter.rect_filled(rect, 0.0, ui.visuals().widgets.hovered.weak_bg_fill);
                    }
                    let [r, g, b] = chat.color;
                    let avatar = pos2(rect.left() + 32.0, rect.center().y);
                    painter.circle_filled(avatar, 20.0, Color32::from_rgb(r, g, b));
                    painter.text(
                        avatar,
                        Align2::CENTER_CENTER,
                        &chat.initials,
                        FontId::proportional(14.0),
                        Color32::WHITE,
                    );
                    let left = rect.left() + 64.0;
                    painter.text(
                        pos2(left, rect.top() + 20.0),
                        Align2::LEFT_CENTER,
                        &chat.name,
                        FontId::proportional(15.0),
                        ui.visuals().strong_text_color(),
                    );
                    painter.text(
                        pos2(rect.right() - 12.0, rect.top() + 20.0),
                        Align2::RIGHT_CENTER,
                        &chat.time,
                        FontId::proportional(11.0),
                        ui.visuals().weak_text_color(),
                    );
                    let weak = ui.visuals().weak_text_color();
                    let preview = painter.layout_no_wrap(chat.preview.clone(), FontId::proportional(13.0), weak);
                    let clip = Rect::from_min_max(
                        pos2(left, rect.top() + 30.0),
                        pos2(rect.right() - 48.0, rect.bottom() - 4.0),
                    );
                    painter.with_clip_rect(clip).galley(pos2(left, rect.top() + 34.0), preview, weak);
                    if chat.unread > 0 {
                        let badge = pos2(rect.right() - 24.0, rect.bottom() - 18.0);
                        painter.circle_filled(badge, 10.0, Color32::from_rgb(0x25, 0xD3, 0x66));
                        painter.text(
                            badge,
                            Align2::CENTER_CENTER,
                            chat.unread,
                            FontId::proportional(11.0),
                            Color32::BLACK,
                        );
                    }
                    if response.clicked() {
                        clicked = Some(index);
                    }
                }
            },
        );
        if let Some(index) = clicked {
            self.open_chat(index);
        }
    }

    fn conversation(&mut self, ui: &mut Ui, t: f64) {
        let Some(chat) = self.open.as_ref().map(|open| open.chat) else {
            ui.centered_and_justified(|ui| ui.label("Selecione uma conversa"));
            return;
        };
        let header = &self.chats[chat];
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::hover());
            let [r, g, b] = header.color;
            ui.painter().circle_filled(rect.center(), 18.0, Color32::from_rgb(r, g, b));
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                &header.initials,
                FontId::proportional(13.0),
                Color32::WHITE,
            );
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.label(egui::RichText::new(&header.name).strong());
                ui.label(egui::RichText::new("online").small().weak());
            });
        });
        ui.separator();
        egui::Panel::bottom("composer").exact_size(52.0).show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                let width = ui.available_width() - 76.0;
                ui.add_sized(
                    [width, 32.0],
                    egui::TextEdit::singleline(&mut self.composer).hint_text("Digite uma mensagem"),
                );
                if ui.button("Enviar").clicked() {
                    self.composer.clear();
                }
            });
        });
        self.messages(ui, t);
    }

    fn messages(&mut self, ui: &mut Ui, t: f64) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        let width = ui.available_width();
        let bubble_max = (width * 0.62).clamp(220.0, 640.0);
        if (open.wrap - bubble_max).abs() > 0.5 {
            open.heights.fill(0.0);
            open.wrap = bubble_max;
        }
        let mut area =
            egui::ScrollArea::vertical().auto_shrink([false, false]).stick_to_bottom(true).id_salt("messages");
        if self.args.scenario == Scenario::Scroll && (SCROLL_FROM..=SCROLL_TO + 0.5).contains(&t) {
            let progress = ((t - SCROLL_FROM) / (SCROLL_TO - SCROLL_FROM)).clamp(0.0, 1.0) as f32;
            area = area.vertical_scroll_offset((self.last_total - self.last_view).max(0.0) * progress);
        }
        let output = area.show_viewport(ui, |ui, viewport| draw_messages(ui, viewport, open, bubble_max));
        self.last_total = output.content_size.y;
        self.last_view = output.inner_rect.height();
    }
}

/// Lays out and paints only the messages inside `viewport`. The heights of the
/// others are estimated until they have been on screen once.
fn draw_messages(ui: &mut Ui, viewport: Rect, open: &mut Open, bubble_max: f32) {
    let font = FontId::proportional(14.0);
    let small = FontId::proportional(10.5);
    let text_color = ui.visuals().text_color();
    let weak = ui.visuals().weak_text_color();
    let (mine_fill, theirs_fill) = if ui.visuals().dark_mode {
        (Color32::from_rgb(0x00, 0x5C, 0x4B), Color32::from_rgb(0x2A, 0x39, 0x42))
    } else {
        (Color32::from_rgb(0xD9, 0xFD, 0xD3), Color32::WHITE)
    };

    let count = open.messages.len();
    let inner = bubble_max - 24.0;
    let mut tops = Vec::with_capacity(count + 1);
    let mut y = 8.0_f32;
    for index in 0..count {
        tops.push(y);
        y += if open.heights[index] > 0.0 {
            open.heights[index]
        } else {
            let message = &open.messages[index];
            let lines = (message.text.chars().count() as f32 * 7.2 / inner).ceil().max(1.0);
            8.0 + 18.0 * lines + 2.0 + 14.0 + 6.0 + GAP + if message.day.is_some() { DAY_HEIGHT } else { 0.0 }
        };
    }
    tops.push(y);
    let width = ui.available_width();
    let (_, area) = ui.allocate_space(vec2(width, y + 8.0));
    let origin = area.min;
    let painter = ui.painter().clone();

    let first = tops[..count].partition_point(|&top| top < viewport.min.y).saturating_sub(1);
    for index in first..count {
        if tops[index] > viewport.max.y {
            break;
        }
        let message = &open.messages[index];
        let mut top = origin.y + tops[index];
        let mut height = 0.0;
        if let Some(day) = message.day {
            let label = painter.layout_no_wrap(format!("Dia {day}"), small.clone(), weak);
            let pill = Rect::from_center_size(pos2(origin.x + width / 2.0, top + 12.0), label.size() + vec2(20.0, 8.0));
            painter.rect_filled(pill, 8.0, ui.visuals().widgets.noninteractive.weak_bg_fill);
            painter.galley(pill.center() - label.size() / 2.0, label, weak);
            top += DAY_HEIGHT;
            height += DAY_HEIGHT;
        }
        let galley = painter.layout(message.text.clone(), font.clone(), text_color, inner);
        let stamp = if message.mine { format!("{}  ✓✓", message.time) } else { message.time.clone() };
        let stamp = painter.layout_no_wrap(stamp, small.clone(), weak);
        let bubble_width = galley.size().x.max(stamp.size().x) + 24.0;
        let bubble_height = 8.0 + galley.size().y + 2.0 + stamp.size().y + 6.0;
        let left = if message.mine { origin.x + width - 12.0 - bubble_width } else { origin.x + 12.0 };
        painter.rect_filled(
            Rect::from_min_size(pos2(left, top), vec2(bubble_width, bubble_height)),
            10.0,
            if message.mine { mine_fill } else { theirs_fill },
        );
        let text_height = galley.size().y;
        let stamp_width = stamp.size().x;
        painter.galley(pos2(left + 12.0, top + 8.0), galley, text_color);
        painter.galley(pos2(left + bubble_width - 12.0 - stamp_width, top + 10.0 + text_height), stamp, weak);
        height += bubble_height + GAP;
        open.heights[index] = height;
    }
}

impl eframe::App for Proto {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.frames.fetch_add(1, Ordering::Relaxed);
        let t = self.started.elapsed().as_secs_f64();
        if !self.first_frame_logged {
            self.first_frame_logged = true;
            println!(r#"{{"event":"first_frame","ms":{:.1}}}"#, probe::since_process_start());
        }
        let ctx = ui.ctx().clone();
        if self.args.why && t > SCROLL_TO + 1.5 {
            let events = ctx.input(|input| input.raw.events.len());
            eprintln!("frame t={t:.2} events={events} causes={:?}", ctx.repaint_causes());
        }
        self.drive(&ctx, t);

        egui::Panel::top("tabs").exact_size(54.0).show(ui, |ui| self.tabs(ui));
        egui::Panel::left("chats").default_size(340.0).resizable(true).show(ui, |ui| self.chat_list(ui));
        egui::CentralPanel::default().show(ui, |ui| self.conversation(ui, t));
    }
}
