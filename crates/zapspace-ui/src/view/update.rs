//! The band that tells of a newer version: what is out, the question, and how far the
//! download and the installation are. What it tells comes from `updater.rs`.

use eframe::egui::{self, Color32, Rect, Sense, Stroke, Ui, pos2, vec2};

use super::ZapApp;
use super::icons::{self, Icon};
use crate::fonts;
use crate::theme::{Palette, mix, on_color};
use crate::update::{self, Note, Release, System, Version};
use crate::updater::{Handed, Stage, Trouble};

/// What a button of the band does.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Act {
    /// Download and install.
    Accept,
    /// Not now: this version is not brought up again.
    Dismiss,
    /// Take the band away.
    Close,
    /// Give the download up.
    Cancel,
    /// Open this page of the project in the browser.
    Page(String),
    /// Show what changed, in a window of its own.
    Notes,
    /// Put this on the clipboard.
    Copy(String),
}

struct Button {
    label: &'static str,
    hint: &'static str,
    act: Act,
    /// The one the band is for, in the colour of the application.
    main: bool,
}

/// What the band says and offers.
struct Band {
    /// What it is about: a newer version, one on its way, or a word on the last look.
    kind: Kind,
    title: String,
    note: String,
    /// How far along the foot of the band the line goes, when something is on its way.
    progress: Option<f32>,
    /// From the right edge in.
    buttons: Vec<Button>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// A newer version is out: the band stands out.
    News,
    /// Something is going on.
    Busy,
    /// All is well.
    Fine,
    /// Something went wrong.
    Trouble,
}

fn button(label: &'static str, hint: &'static str, act: Act) -> Button {
    Button { label, hint, act, main: false }
}

fn close() -> Button {
    button("Fechar", "Tira este aviso", Act::Close)
}

/// The band of `stage`, for a program of version `running` on `system`. None when there is
/// nothing to say.
fn band(stage: &Stage, running: Version, system: Option<System>) -> Option<Band> {
    let told = |kind: Kind, title: String, note: &str| Band {
        kind,
        title,
        note: note.to_owned(),
        progress: None,
        buttons: vec![close()],
    };
    Some(match stage {
        Stage::Quiet => return None,
        Stage::Checking => Band {
            kind: Kind::Busy,
            title: "Procurando atualização…".to_owned(),
            note: String::new(),
            progress: None,
            buttons: vec![],
        },
        Stage::UpToDate => {
            told(Kind::Fine, "O ZapSpace está atualizado.".to_owned(), &format!("A versão {running} é a mais recente."))
        }
        Stage::Unreachable => told(
            Kind::Trouble,
            "Não consegui conferir se há versão nova.".to_owned(),
            "Sem rede, ou o GitHub não respondeu. Tente de novo mais tarde.",
        ),
        Stage::Demo => told(Kind::Fine, "A demonstração não procura atualizações.".to_owned(), ""),
        Stage::Available(release) => {
            let later = button("Agora não", "Não pergunta de novo por esta versão", Act::Dismiss);
            let buttons = if release.asset.is_some() {
                let hint = match system {
                    Some(System::Mac) => "Baixa a versão nova, troca o aplicativo e abre o ZapSpace de novo",
                    Some(System::Windows) => "Baixa o instalador, fecha o ZapSpace, instala e abre de novo",
                    _ => "Baixa o pacote e abre o instalador do sistema",
                };
                vec![Button { label: "Atualizar", hint, act: Act::Accept, main: true }, later, news(release)]
            } else {
                // No file of the release is for this system: its page is what there is.
                vec![
                    Button {
                        label: "Ver no GitHub",
                        hint: "Abre a página da versão no navegador",
                        act: Act::Page(release.page.clone()),
                        main: true,
                    },
                    later,
                ]
            };
            let note =
                if release.note.is_empty() { format!("Você está na {running}.") } else { release.note.clone() };
            Band {
                kind: Kind::News,
                title: format!("Nova versão: ZapSpace {}", release.version),
                note,
                progress: None,
                buttons,
            }
        }
        Stage::Downloading { release, done } => {
            let size = release.asset.as_ref().map_or(0, |asset| asset.size);
            Band {
                kind: Kind::Busy,
                title: format!("Baixando o ZapSpace {}…", release.version),
                note: format!("{} de {}", update::megabytes(*done), update::megabytes(size)),
                progress: Some(update::fraction(*done, size)),
                buttons: vec![button("Cancelar", "Desiste de baixar; nada é instalado", Act::Cancel)],
            }
        }
        Stage::Installing(release) => Band {
            kind: Kind::Busy,
            title: format!("Instalando o ZapSpace {}…", release.version),
            note: "O arquivo baixado conferiu com o da versão.".to_owned(),
            progress: Some(1.0),
            buttons: vec![],
        },
        Stage::Leaving(release) => Band {
            kind: Kind::Fine,
            title: format!("ZapSpace {} pronto.", release.version),
            note: "Fechando para abrir a versão nova…".to_owned(),
            progress: Some(1.0),
            buttons: vec![],
        },
        Stage::Handed { release, how: Handed::Package { command } } => Band {
            kind: Kind::Fine,
            title: format!("ZapSpace {} baixado.", release.version),
            note: format!("Instale pelo programa que abriu ou, no terminal: {command}"),
            progress: None,
            buttons: vec![
                close(),
                button(
                    "Copiar comando",
                    "Copia o comando que instala o pacote pelo terminal",
                    Act::Copy(command.clone()),
                ),
            ],
        },
        Stage::Handed { release, how: Handed::DiskImage } => told(
            Kind::Fine,
            format!("ZapSpace {} baixado.", release.version),
            "Feche o ZapSpace e, na janela que abriu, arraste o novo para a pasta Aplicativos.",
        ),
        Stage::Pretended(release) => told(
            Kind::Fine,
            "Demonstração: nada foi baixado nem instalado.".to_owned(),
            &format!("De verdade, o ZapSpace {} estaria abrindo agora.", release.version),
        ),
        Stage::Failed { release, why } => Band {
            kind: Kind::Trouble,
            title: format!("Não consegui atualizar para o ZapSpace {}.", release.version),
            note: match why {
                Trouble::Network => "A rede falhou no caminho.",
                Trouble::Mismatch => "O arquivo baixado não conferiu com o da versão e foi descartado.",
                Trouble::Disk => "Não consegui gravar o arquivo no disco.",
                Trouble::Install => "O sistema não deixou instalar.",
            }
            .to_owned(),
            progress: None,
            buttons: vec![
                Button { label: "Tentar de novo", hint: "Baixa e instala outra vez", act: Act::Accept, main: true },
                button("Baixar pelo site", "Abre a página da versão no navegador", Act::Page(release.page.clone())),
                close(),
            ],
        },
    })
}

/// The button that tells what changed: in a window of the program when the release says,
/// on its page otherwise.
fn news(release: &Release) -> Button {
    if release.notes.is_empty() {
        button("Novidades", "Abre as notas da versão no navegador", Act::Page(release.page.clone()))
    } else {
        button("Novidades", "Mostra o que mudou nesta versão", Act::Notes)
    }
}

impl ZapApp {
    /// Closes the window once the new version is in place, or its installer waits for this
    /// program to go. Called from `logic`, so that a window nobody is looking at closes too:
    /// what reopens the application gives up after a minute.
    pub(super) fn leave_for_update(&mut self, ctx: &egui::Context) {
        if !self.leaving && self.updates.leaving() {
            self.leaving = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    /// The band of a newer version, when there is something to say about one.
    pub(super) fn update_band(&mut self, ui: &mut Ui, palette: &Palette) {
        let stage = self.updates.stage();
        // A newer version shows what it brings by itself, once a run.
        if let Stage::Available(release) = &stage
            && !release.notes.is_empty()
            && self.notes_shown != Some(release.version)
        {
            self.notes_shown = Some(release.version);
            self.notes_open = true;
        }
        let Some(band) = band(&stage, self.updates.running(), System::here()) else {
            self.notes_open = false;
            return;
        };
        let tint = match band.kind {
            Kind::News | Kind::Busy => palette.accent,
            Kind::Fine => palette.accent,
            Kind::Trouble => palette.alert,
        };
        let fill = match band.kind {
            Kind::News => mix(palette.panel, tint, if palette.dark { 0.20 } else { 0.14 }),
            _ => palette.raised,
        };
        let icon = match band.kind {
            Kind::News | Kind::Busy => Icon::Download,
            Kind::Fine => Icon::Check,
            Kind::Trouble => Icon::Warning,
        };
        let mut chosen = None;
        egui::Panel::top("update")
            .exact_size(58.0)
            .frame(egui::Frame::new().fill(fill).inner_margin(egui::Margin { left: 18, right: 14, top: 8, bottom: 8 }))
            .show(ui, |ui| {
                let whole = ui.max_rect().expand2(vec2(0.0, 8.0));
                let whole = Rect::from_min_max(
                    pos2(whole.left() - 18.0, whole.top()),
                    pos2(whole.right() + 14.0, whole.bottom()),
                );
                // A strip of colour at the left edge, and a line under the band.
                ui.painter().rect_filled(Rect::from_min_size(whole.left_top(), vec2(4.0, whole.height())), 0.0, tint);
                ui.painter().line_segment([whole.left_bottom(), whole.right_bottom()], Stroke::new(1.0, palette.line));
                if let Some(progress) = band.progress {
                    // How far it is, along the foot of the band.
                    let mut foot = Rect::from_min_max(pos2(whole.left(), whole.bottom() - 3.0), whole.max);
                    ui.painter().rect_filled(foot, 0.0, palette.line);
                    foot.set_width(whole.width() * progress.clamp(0.0, 1.0));
                    ui.painter().rect_filled(foot, 0.0, palette.accent);
                }
                // The buttons take their room first, from the right; the words get the rest.
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    for button in &band.buttons {
                        let (icon, fill) = if button.main { (None, Some(palette.accent)) } else { (None, None) };
                        let icon = match button.act {
                            Act::Notes => Some(Icon::Info),
                            _ => icon,
                        };
                        if super::band_button(ui, palette, icon, button.label, fill, button.hint) {
                            chosen = Some(button.act.clone());
                        }
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 12.0;
                        let (mark, _) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::hover());
                        let center = mark.center();
                        if band.kind == Kind::News {
                            // A ring that breathes, so that the band is seen.
                            let beat = crate::theme::beat(ui.ctx(), 1.6);
                            ui.painter().circle_stroke(
                                center,
                                18.0 + 4.0 * beat,
                                Stroke::new(2.0, tint.gamma_multiply(0.45 * (1.0 - beat))),
                            );
                        }
                        ui.painter().circle_filled(center, 18.0, tint);
                        icons::draw(ui.painter(), center, 18.0, icon, on_color(tint));
                        ui.vertical(|ui| {
                            ui.add_space(1.0);
                            ui.spacing_mut().item_spacing.y = 1.0;
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&band.title).font(fonts::semibold(14.5)).color(palette.text),
                                )
                                .truncate(),
                            );
                            if !band.note.is_empty() {
                                // What does not fit is cut, and read whole under the pointer.
                                let note =
                                    egui::RichText::new(&band.note).font(fonts::regular(12.5)).color(palette.weak);
                                ui.add(egui::Label::new(note).truncate()).on_hover_text(&band.note);
                            }
                        });
                    });
                });
            });
        if let Stage::Available(release) = &stage
            && self.notes_open
            && let Some(act) = notes_window(ui.ctx(), palette, release, self.updates.running())
        {
            self.notes_open = false;
            chosen = chosen.or(act);
        }
        match chosen {
            Some(Act::Accept) => self.updates.accept(),
            Some(Act::Dismiss) => self.updates.dismiss(),
            Some(Act::Close) => self.updates.close(),
            Some(Act::Cancel) => self.updates.cancel(),
            Some(Act::Notes) => self.notes_open = true,
            // Only ever a page of the project's releases, and only when the user asks.
            Some(Act::Page(page)) => ui.ctx().open_url(egui::OpenUrl::new_tab(page)),
            Some(Act::Copy(text)) => ui.ctx().copy_text(text),
            None => {}
        }
    }
}

/// What changed in the newer version, in a window over the rest. Some when it closes: with
/// what was chosen in it, if anything.
fn notes_window(ctx: &egui::Context, palette: &Palette, release: &Release, running: Version) -> Option<Option<Act>> {
    let frame = egui::Frame::new()
        .fill(palette.panel)
        .stroke(Stroke::new(1.0, palette.line))
        .corner_radius(18)
        .inner_margin(egui::Margin::same(26))
        .shadow(egui::Shadow { offset: [0, 14], blur: 40, spread: 0, color: Color32::from_black_alpha(120) });
    let mut chosen = None;
    let shown = egui::Modal::new(egui::Id::unique("release-notes")).frame(frame).show(ctx, |ui| {
        ui.set_width(460.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 14.0;
            let (mark, _) = ui.allocate_exact_size(vec2(48.0, 48.0), Sense::hover());
            ui.painter().rect_filled(mark, 14.0, palette.accent);
            icons::draw(ui.painter(), mark.center(), 24.0, Icon::Download, on_color(palette.accent));
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                let words = ui.painter().layout_no_wrap(
                    "NOVA VERSÃO".to_owned(),
                    fonts::semibold(10.5),
                    on_color(palette.accent),
                );
                let (pill, _) = ui.allocate_exact_size(words.size() + vec2(16.0, 6.0), Sense::hover());
                ui.painter().rect_filled(pill, pill.height() / 2.0, palette.accent);
                ui.painter().galley(pill.center() - words.size() / 2.0, words, on_color(palette.accent));
                ui.label(
                    egui::RichText::new(format!("ZapSpace {}", release.version))
                        .font(fonts::bold(20.0))
                        .color(palette.text),
                );
                ui.label(
                    egui::RichText::new(format!("Você está na {running}. Veja o que mudou."))
                        .font(fonts::regular(12.5))
                        .color(palette.weak),
                );
            });
        });
        ui.add_space(16.0);
        egui::Frame::new().fill(palette.raised).corner_radius(14).inner_margin(egui::Margin::symmetric(16, 14)).show(
            ui,
            |ui| {
                ui.set_width(ui.available_width());
                egui::ScrollArea::vertical().max_height(320.0).auto_shrink([false, true]).show(ui, |ui| {
                    notes_list(ui, palette, &release.notes);
                });
            },
        );
        ui.add_space(16.0);
        ui.horizontal(|ui| {
            if super::band_button(
                ui,
                palette,
                Some(Icon::Arrow),
                "Ver no GitHub",
                None,
                "Abre a página da versão no navegador",
            ) {
                chosen = Some(Some(Act::Page(release.page.clone())));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if release.asset.is_some() {
                    let main = super::band_button(
                        ui,
                        palette,
                        Some(Icon::Download),
                        "Atualizar agora",
                        Some(palette.accent),
                        "Baixa e instala a versão nova",
                    );
                    if main {
                        chosen = Some(Some(Act::Accept));
                    }
                }
                if super::band_button(ui, palette, None, "Depois", None, "Fecha esta janela; o aviso continua no topo")
                {
                    chosen = Some(None);
                }
            });
        });
    });
    if shown.should_close() && chosen.is_none() {
        chosen = Some(None);
    }
    chosen
}

/// The lines of the notes: titles, items after a dot of the application's colour, paragraphs.
fn notes_list(ui: &mut Ui, palette: &Palette, notes: &[Note]) {
    for (index, note) in notes.iter().enumerate() {
        match note {
            Note::Heading(words) => {
                if index > 0 {
                    ui.add_space(10.0);
                }
                ui.label(egui::RichText::new(words).font(fonts::semibold(14.5)).color(palette.text));
                ui.add_space(2.0);
            }
            Note::Item(words) => {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    let (dot, _) = ui.allocate_exact_size(vec2(8.0, 18.0), Sense::hover());
                    ui.painter().circle_filled(pos2(dot.center().x, dot.top() + 9.0), 3.0, palette.accent);
                    ui.add(
                        egui::Label::new(egui::RichText::new(words).font(fonts::regular(13.5)).color(palette.text))
                            .wrap(),
                    );
                });
            }
            Note::Text(words) => {
                ui.add(
                    egui::Label::new(egui::RichText::new(words).font(fonts::regular(13.5)).color(palette.weak)).wrap(),
                );
                ui.add_space(4.0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::update::Release;

    fn version(text: &str) -> Version {
        Version::parse(text).expect("a version")
    }

    fn acts(band: &Band) -> Vec<&Act> {
        band.buttons.iter().map(|button| &button.act).collect()
    }

    #[test]
    fn nothing_to_say_is_no_band() {
        assert!(band(&Stage::Quiet, version("0.2.0"), Some(System::Mac)).is_none());
    }

    #[test]
    fn a_newer_version_asks_before_anything_else() {
        let release = Release::pretend(version("0.3.0"), Some(System::Mac));
        let page = release.page.clone();
        let band = band(&Stage::Available(release), version("0.2.0"), Some(System::Mac)).expect("a band");
        assert_eq!(band.title, "Nova versão: ZapSpace 0.3.0");
        assert_eq!(band.kind, Kind::News);
        // The notes came with the release: they are shown here, not on the page.
        assert_eq!(acts(&band), [&Act::Accept, &Act::Dismiss, &Act::Notes]);
        let _ = page;
        assert!(band.buttons[0].main && band.progress.is_none());
    }

    #[test]
    fn a_system_with_no_file_is_sent_to_the_page() {
        let release = Release::pretend(version("0.3.0"), None);
        let page = release.page.clone();
        let band = band(&Stage::Available(release), version("0.2.0"), None).expect("a band");
        assert_eq!(acts(&band), [&Act::Page(page), &Act::Dismiss]);
        assert_eq!(band.buttons[0].label, "Ver no GitHub");
    }

    #[test]
    fn a_download_tells_how_far_it_is_and_can_be_given_up() {
        let release = Release::pretend(version("0.3.0"), Some(System::Linux));
        let half = release.asset.as_ref().expect("a package").size / 2;
        let band =
            band(&Stage::Downloading { release, done: half }, version("0.2.0"), Some(System::Linux)).expect("a band");
        assert_eq!(band.note, "9,3 MB de 18,5 MB");
        assert_eq!(band.progress, Some(0.5));
        assert_eq!(acts(&band), [&Act::Cancel]);
    }

    #[test]
    fn the_command_for_the_terminal_can_be_copied() {
        let release = Release::pretend(version("0.3.0"), Some(System::Linux));
        let command = "sudo apt install '/home/ana/Downloads/zapspace_0.3.0_amd64.deb'".to_owned();
        let stage = Stage::Handed { release, how: Handed::Package { command: command.clone() } };
        let band = band(&stage, version("0.2.0"), Some(System::Linux)).expect("a band");
        assert!(band.note.ends_with(&command));
        assert_eq!(acts(&band), [&Act::Close, &Act::Copy(command)]);
    }
}
