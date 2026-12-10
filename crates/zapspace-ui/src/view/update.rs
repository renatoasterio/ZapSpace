//! The band that tells of a newer version: what is out, the question, and how far the
//! download and the installation are. What it tells comes from `updater.rs`.

use eframe::egui::{self, Ui};

use super::ZapApp;
use crate::fonts;
use crate::theme::Palette;
use crate::update::{self, System, Version};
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
    title: String,
    note: String,
    /// How far along the foot of the band the line goes, when something is on its way.
    progress: Option<f32>,
    /// From the right edge in.
    buttons: Vec<Button>,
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
    let told =
        |title: String, note: &str| Band { title, note: note.to_owned(), progress: None, buttons: vec![close()] };
    Some(match stage {
        Stage::Quiet => return None,
        Stage::Checking => {
            Band {
                title: "Procurando atualização…".to_owned(), note: String::new(), progress: None, buttons: vec![]
            }
        }
        Stage::UpToDate => {
            told("O ZapSpace está atualizado.".to_owned(), &format!("A versão {running} é a mais recente."))
        }
        Stage::Unreachable => told(
            "Não consegui conferir se há versão nova.".to_owned(),
            "Sem rede, ou o GitHub não respondeu. Tente de novo mais tarde.",
        ),
        Stage::Demo => told("A demonstração não procura atualizações.".to_owned(), ""),
        Stage::Available(release) => {
            let later = button("Agora não", "Não pergunta de novo por esta versão", Act::Dismiss);
            let buttons = if release.asset.is_some() {
                let hint = match system {
                    Some(System::Mac) => "Baixa a versão nova, troca o aplicativo e abre o ZapSpace de novo",
                    Some(System::Windows) => "Baixa o instalador, fecha o ZapSpace, instala e abre de novo",
                    _ => "Baixa o pacote e abre o instalador do sistema",
                };
                vec![
                    Button { label: "Atualizar", hint, act: Act::Accept, main: true },
                    later,
                    button("Novidades", "Abre as notas da versão no navegador", Act::Page(release.page.clone())),
                ]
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
            Band { title: format!("ZapSpace {} disponível", release.version), note, progress: None, buttons }
        }
        Stage::Downloading { release, done } => {
            let size = release.asset.as_ref().map_or(0, |asset| asset.size);
            Band {
                title: format!("Baixando o ZapSpace {}…", release.version),
                note: format!("{} de {}", update::megabytes(*done), update::megabytes(size)),
                progress: Some(update::fraction(*done, size)),
                buttons: vec![button("Cancelar", "Desiste de baixar; nada é instalado", Act::Cancel)],
            }
        }
        Stage::Installing(release) => Band {
            title: format!("Instalando o ZapSpace {}…", release.version),
            note: "O arquivo baixado conferiu com o da versão.".to_owned(),
            progress: Some(1.0),
            buttons: vec![],
        },
        Stage::Leaving(release) => Band {
            title: format!("ZapSpace {} pronto.", release.version),
            note: "Fechando para abrir a versão nova…".to_owned(),
            progress: Some(1.0),
            buttons: vec![],
        },
        Stage::Handed { release, how: Handed::Package { command } } => Band {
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
            format!("ZapSpace {} baixado.", release.version),
            "Feche o ZapSpace e, na janela que abriu, arraste o novo para a pasta Aplicativos.",
        ),
        Stage::Pretended(release) => told(
            "Demonstração: nada foi baixado nem instalado.".to_owned(),
            &format!("De verdade, o ZapSpace {} estaria abrindo agora.", release.version),
        ),
        Stage::Failed { release, why } => Band {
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
        let Some(band) = band(&stage, self.updates.running(), System::here()) else {
            return;
        };
        let mut chosen = None;
        egui::Panel::top("update")
            .exact_size(46.0)
            .frame(egui::Frame::new().fill(palette.raised).inner_margin(egui::Margin::symmetric(16, 6)))
            .show(ui, |ui| {
                if let Some(progress) = band.progress {
                    // How far it is, along the foot of the band.
                    let whole = ui.max_rect().expand2(egui::vec2(16.0, 6.0));
                    let mut foot = egui::Rect::from_min_max(egui::pos2(whole.left(), whole.bottom() - 2.0), whole.max);
                    ui.painter().rect_filled(foot, 0.0, palette.line);
                    foot.set_width(whole.width() * progress.clamp(0.0, 1.0));
                    ui.painter().rect_filled(foot, 0.0, palette.accent);
                }
                // The buttons take their room first, from the right; the words get the rest.
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    for button in &band.buttons {
                        let widget = if button.main {
                            egui::Button::new(
                                egui::RichText::new(button.label)
                                    .font(fonts::semibold(13.0))
                                    .color(egui::Color32::WHITE),
                            )
                            .fill(palette.accent)
                        } else {
                            egui::Button::new(button.label)
                        };
                        if ui.add(widget).on_hover_text(button.hint).clicked() {
                            chosen = Some(button.act.clone());
                        }
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        let (dot, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                        ui.painter().circle_filled(dot.center(), 5.0, palette.accent);
                        ui.label(egui::RichText::new(&band.title).font(fonts::semibold(13.5)).color(palette.text));
                        if !band.note.is_empty() {
                            // What does not fit is cut, and read whole under the pointer.
                            let note = egui::RichText::new(&band.note).font(fonts::regular(12.5)).color(palette.weak);
                            ui.add(egui::Label::new(note).truncate()).on_hover_text(&band.note);
                        }
                    });
                });
            });
        match chosen {
            Some(Act::Accept) => self.updates.accept(),
            Some(Act::Dismiss) => self.updates.dismiss(),
            Some(Act::Close) => self.updates.close(),
            Some(Act::Cancel) => self.updates.cancel(),
            // Only ever a page of the project's releases, and only when the user asks.
            Some(Act::Page(page)) => ui.ctx().open_url(egui::OpenUrl::new_tab(page)),
            Some(Act::Copy(text)) => ui.ctx().copy_text(text),
            None => {}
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
        assert_eq!(band.title, "ZapSpace 0.3.0 disponível");
        assert_eq!(acts(&band), [&Act::Accept, &Act::Dismiss, &Act::Page(page)]);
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
