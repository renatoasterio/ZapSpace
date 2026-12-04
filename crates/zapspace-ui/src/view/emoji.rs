//! The emojis a message can be answered with: every one of a list, to look through or
//! to search by what it is called in Portuguese.

use eframe::egui::{
    self, Color32, Context, Key, Margin, RichText, ScrollArea, Sense, Stroke, TextEdit, Ui, pos2, vec2,
};
use zapspace_model::MessageId;

use super::icons::{self, Icon};
use crate::fonts;
use crate::format;
use crate::theme::Palette;

/// A group of emojis and what each is found by: the emoji, then the words.
type Group = (&'static str, &'static [(&'static str, &'static str)]);

const GROUPS: &[Group] = &[
    (
        "Sinais e símbolos",
        &[
            ("✅", "check certo ok feito concluido deu certo verde confirmado"),
            ("☑️", "check caixa marcado certo feito"),
            ("✔️", "check certo visto ok"),
            ("❌", "x errado nao cancelar erro vermelho"),
            ("❎", "x verde negativo nao"),
            ("🚫", "proibido bloqueado bloqueio nao pode"),
            ("⛔", "proibido pare bloqueio entrada"),
            ("⚠️", "atencao aviso cuidado alerta"),
            ("❗", "exclamacao importante atencao"),
            ("‼️", "exclamacao dupla urgente"),
            ("❓", "interrogacao duvida pergunta"),
            ("💯", "cem perfeito nota dez"),
            ("🆗", "ok botao"),
            ("🆕", "novo"),
            ("🆘", "sos socorro ajuda"),
            ("🔴", "circulo vermelho bola"),
            ("🟠", "circulo laranja bola"),
            ("🟡", "circulo amarelo bola"),
            ("🟢", "circulo verde bola ok"),
            ("🔵", "circulo azul bola"),
            ("🟣", "circulo roxo bola"),
            ("⚫", "circulo preto bola"),
            ("⚪", "circulo branco bola"),
            ("🟥", "quadrado vermelho bloco"),
            ("🟧", "quadrado laranja bloco"),
            ("🟨", "quadrado amarelo bloco"),
            ("🟩", "quadrado verde bloco ok"),
            ("🟦", "quadrado azul bloco"),
            ("🟪", "quadrado roxo bloco"),
            ("⬛", "quadrado preto bloco"),
            ("⬜", "quadrado branco bloco"),
            ("🔺", "triangulo vermelho cima"),
            ("🔻", "triangulo vermelho baixo"),
            ("⬆️", "seta cima subir"),
            ("⬇️", "seta baixo descer"),
            ("➡️", "seta direita proximo"),
            ("⬅️", "seta esquerda voltar"),
            ("🔄", "setas atualizar repetir recarregar"),
            ("🔁", "repetir de novo"),
            ("➕", "mais somar adicionar"),
            ("➖", "menos subtrair"),
            ("♻️", "reciclar reciclagem"),
            ("💤", "sono dormir zzz"),
            ("💢", "raiva irritado"),
            ("💬", "balao conversa fala mensagem"),
            ("💭", "balao pensamento pensar"),
            ("🔔", "sino notificacao aviso"),
            ("🔕", "sino mudo silencio"),
            ("🎵", "nota musica"),
            ("🎶", "notas musica"),
            ("⭐", "estrela favorito"),
            ("🌟", "estrela brilhante"),
            ("✨", "brilhos brilho novo limpo"),
            ("⚡", "raio rapido energia"),
            ("🔥", "fogo quente top"),
            ("💥", "explosao boom"),
            ("💫", "tonto estrela"),
            ("💦", "gotas suor agua"),
            ("💨", "vento correndo rapido"),
        ],
    ),
    (
        "Carinhas",
        &[
            ("😀", "sorriso feliz rindo"),
            ("😃", "sorriso feliz olhos grandes"),
            ("😄", "sorriso feliz rindo olhos"),
            ("😁", "sorriso dentes feliz"),
            ("😆", "rindo muito gargalhada"),
            ("😅", "rindo suor alivio nervoso"),
            ("🤣", "rolando de rir gargalhada kkk"),
            ("😂", "chorando de rir lagrimas kkk"),
            ("🙂", "sorriso leve"),
            ("🙃", "de cabeca para baixo ironia"),
            ("😉", "piscada piscando"),
            ("😊", "sorriso timido feliz corado"),
            ("😇", "anjo santo inocente"),
            ("🥰", "apaixonado coracoes amor"),
            ("😍", "apaixonado olhos coracao amei"),
            ("🤩", "estrelas olhos uau incrivel"),
            ("😘", "beijo coracao"),
            ("😗", "beijo"),
            ("😚", "beijo olhos fechados"),
            ("😋", "delicia gostoso lingua"),
            ("😛", "lingua"),
            ("😜", "lingua piscando brincadeira"),
            ("🤪", "maluco doido louco"),
            ("😝", "lingua olhos fechados"),
            ("🤑", "dinheiro rico"),
            ("🤗", "abraco"),
            ("🤭", "ops mao na boca risada"),
            ("🤫", "silencio segredo psiu"),
            ("🤔", "pensando duvida hum"),
            ("🫡", "continencia sim senhor"),
            ("🤐", "boca fechada ziper segredo"),
            ("🤨", "sobrancelha desconfiado"),
            ("😐", "neutro sem graca"),
            ("😑", "sem expressao tedio"),
            ("😶", "sem boca mudo"),
            ("😏", "sorriso de lado malicia"),
            ("😒", "desanimado chato"),
            ("🙄", "revirando os olhos"),
            ("😬", "careta dentes tenso"),
            ("😮‍💨", "suspiro alivio ufa"),
            ("🤥", "mentira pinoquio"),
            ("😌", "aliviado tranquilo"),
            ("😔", "triste pensativo"),
            ("😪", "sono cansado"),
            ("🤤", "babando"),
            ("😴", "dormindo sono"),
            ("😷", "mascara doente"),
            ("🤒", "febre doente termometro"),
            ("🤕", "machucado curativo"),
            ("🤢", "enjoado nojo"),
            ("🤮", "vomito nojo"),
            ("🤧", "espirro gripe"),
            ("🥵", "calor quente"),
            ("🥶", "frio congelando"),
            ("🥴", "tonto bebado"),
            ("😵", "tonto"),
            ("🤯", "cabeca explodindo chocado"),
            ("🤠", "cowboy chapeu"),
            ("🥳", "festa comemorar parabens"),
            ("😎", "oculos escuros legal"),
            ("🤓", "nerd oculos"),
            ("🧐", "monoculo analisando"),
            ("😕", "confuso"),
            ("😟", "preocupado"),
            ("🙁", "triste leve"),
            ("☹️", "triste"),
            ("😮", "surpreso boca aberta uau"),
            ("😯", "surpreso"),
            ("😲", "espantado chocado"),
            ("😳", "corado vergonha"),
            ("🥺", "pidao por favor olhos"),
            ("😦", "assustado"),
            ("😧", "angustiado"),
            ("😨", "medo"),
            ("😰", "ansioso suor medo"),
            ("😥", "triste aliviado"),
            ("😢", "chorando triste lagrima"),
            ("😭", "chorando muito"),
            ("😱", "grito medo terror"),
            ("😖", "aflito"),
            ("😣", "perseverante"),
            ("😞", "decepcionado"),
            ("😓", "suor frio"),
            ("😩", "cansado exausto"),
            ("😫", "cansado demais"),
            ("🥱", "bocejo sono tedio"),
            ("😤", "bufando bravo"),
            ("😡", "bravo raiva vermelho"),
            ("😠", "bravo raiva"),
            ("🤬", "xingando palavrao"),
            ("😈", "diabinho sorrindo"),
            ("👿", "diabinho bravo"),
            ("💀", "caveira morri"),
            ("💩", "coco"),
            ("🤡", "palhaco"),
            ("👻", "fantasma"),
            ("👽", "alien et"),
            ("🤖", "robo"),
            ("😺", "gato sorrindo"),
            ("🙈", "macaco nao vejo"),
            ("🙉", "macaco nao ouco"),
            ("🙊", "macaco nao falo"),
        ],
    ),
    (
        "Mãos e pessoas",
        &[
            ("👍", "joinha positivo ok legal curti"),
            ("👎", "negativo nao curti"),
            ("👌", "ok perfeito"),
            ("🤌", "dedos juntos italiano"),
            ("✌️", "paz vitoria dois"),
            ("🤞", "dedos cruzados sorte tomara"),
            ("🤟", "te amo rock"),
            ("🤘", "rock chifres"),
            ("🤙", "hang loose me liga"),
            ("👈", "apontando esquerda"),
            ("👉", "apontando direita"),
            ("👆", "apontando cima"),
            ("👇", "apontando baixo"),
            ("☝️", "indicador um atencao"),
            ("✋", "mao pare alto"),
            ("🖐️", "mao aberta cinco"),
            ("👋", "tchau oi acenando ola"),
            ("🤚", "mao costas"),
            ("🖖", "vulcano spock"),
            ("👏", "palmas parabens aplauso"),
            ("🙌", "maos para cima viva aleluia"),
            ("🫶", "coracao com as maos amor"),
            ("👐", "maos abertas"),
            ("🤲", "maos juntas pedir"),
            ("🤝", "aperto de maos acordo fechado combinado"),
            ("🙏", "obrigado por favor rezar oracao amem"),
            ("✍️", "escrevendo assinar"),
            ("💪", "forca musculo biceps"),
            ("🦾", "braco mecanico forca"),
            ("🖕", "dedo do meio"),
            ("👀", "olhos olhando de olho"),
            ("👁️", "olho"),
            ("🧠", "cerebro inteligente"),
            ("👄", "boca labios"),
            ("💋", "beijo marca batom"),
            ("👶", "bebe"),
            ("🧒", "crianca"),
            ("👦", "menino"),
            ("👧", "menina"),
            ("🧑", "pessoa"),
            ("👨", "homem"),
            ("👩", "mulher"),
            ("🧓", "idoso"),
            ("👴", "vovo idoso"),
            ("👵", "vovo idosa"),
            ("🙅", "nao gesto negativo"),
            ("🙆", "ok gesto"),
            ("💁", "informacao"),
            ("🙋", "levantando a mao eu"),
            ("🤦", "mao no rosto facepalm"),
            ("🤷", "dar de ombros sei la tanto faz"),
            ("🙇", "reverencia desculpa"),
            ("🏃", "correndo corrida"),
            ("🚶", "andando caminhando"),
            ("💃", "dancando mulher"),
            ("🕺", "dancando homem"),
            ("👨‍💻", "programador computador trabalho"),
            ("👩‍💻", "programadora computador trabalho"),
            ("👨‍👩‍👧", "familia"),
            ("👫", "casal"),
        ],
    ),
    (
        "Corações",
        &[
            ("❤️", "coracao vermelho amor amei"),
            ("🧡", "coracao laranja"),
            ("💛", "coracao amarelo"),
            ("💚", "coracao verde"),
            ("💙", "coracao azul"),
            ("💜", "coracao roxo"),
            ("🖤", "coracao preto"),
            ("🤍", "coracao branco"),
            ("🤎", "coracao marrom"),
            ("💔", "coracao partido"),
            ("❤️‍🔥", "coracao em chamas paixao"),
            ("❤️‍🩹", "coracao curando"),
            ("💕", "dois coracoes"),
            ("💞", "coracoes girando"),
            ("💓", "coracao batendo"),
            ("💗", "coracao crescendo"),
            ("💖", "coracao brilhante"),
            ("💘", "coracao flecha cupido"),
            ("💝", "coracao laco presente"),
            ("💟", "coracao decoracao"),
        ],
    ),
    (
        "Festa e objetos",
        &[
            ("🎉", "festa confete parabens comemorar"),
            ("🎊", "confete festa"),
            ("🎂", "bolo aniversario parabens"),
            ("🎁", "presente"),
            ("🎈", "balao festa"),
            ("🏆", "trofeu campeao vitoria"),
            ("🥇", "medalha ouro primeiro"),
            ("🥈", "medalha prata segundo"),
            ("🥉", "medalha bronze terceiro"),
            ("🎯", "alvo objetivo meta na mosca"),
            ("🚀", "foguete lancamento rapido"),
            ("💡", "lampada ideia"),
            ("📌", "alfinete fixar"),
            ("📍", "local marcador endereco"),
            ("📎", "clipe anexo"),
            ("🔗", "link corrente"),
            ("📝", "anotacao nota escrever"),
            ("📄", "documento pagina"),
            ("📋", "prancheta lista"),
            ("📁", "pasta arquivos"),
            ("📦", "caixa pacote bloco encomenda"),
            ("🧱", "tijolos bloco parede"),
            ("🧊", "gelo cubo bloco"),
            ("📅", "calendario data"),
            ("⏰", "despertador hora alarme"),
            ("⏳", "ampulheta aguardando tempo"),
            ("⌛", "ampulheta tempo acabou"),
            ("📞", "telefone ligar"),
            ("📱", "celular"),
            ("💻", "notebook computador"),
            ("🖥️", "computador monitor"),
            ("⌨️", "teclado"),
            ("🖨️", "impressora"),
            ("📷", "camera foto"),
            ("🎥", "filmadora video"),
            ("🎤", "microfone"),
            ("🎧", "fone de ouvido"),
            ("📢", "megafone aviso anuncio"),
            ("📣", "megafone torcida"),
            ("✉️", "carta email envelope"),
            ("📧", "email"),
            ("💰", "dinheiro saco"),
            ("💵", "dinheiro nota dolar"),
            ("💳", "cartao credito pagamento"),
            ("🧾", "recibo nota fiscal comprovante"),
            ("💸", "dinheiro voando gasto pix"),
            ("📈", "grafico subindo crescimento"),
            ("📉", "grafico caindo queda"),
            ("📊", "grafico barras"),
            ("🔒", "cadeado fechado trancado"),
            ("🔓", "cadeado aberto"),
            ("🔑", "chave"),
            ("🔨", "martelo"),
            ("🔧", "chave de boca ferramenta conserto"),
            ("🛠️", "ferramentas manutencao"),
            ("⚙️", "engrenagem configuracao"),
            ("🧹", "vassoura limpeza"),
            ("🗑️", "lixeira lixo apagar"),
            ("🔍", "lupa buscar procurar"),
            ("💊", "remedio comprimido"),
            ("🩺", "estetoscopio medico"),
            ("🎓", "formatura capelo"),
            ("📚", "livros estudo"),
            ("✏️", "lapis"),
            ("👑", "coroa rei rainha"),
            ("💎", "diamante joia"),
        ],
    ),
    (
        "Comida e bebida",
        &[
            ("☕", "cafe xicara"),
            ("🍵", "cha"),
            ("🍺", "cerveja chopp"),
            ("🍻", "brinde cervejas"),
            ("🥂", "brinde tacas"),
            ("🍷", "vinho taca"),
            ("🍾", "champanhe comemorar"),
            ("🥤", "refrigerante copo"),
            ("💧", "gota agua"),
            ("🍕", "pizza"),
            ("🍔", "hamburguer lanche"),
            ("🍟", "batata frita"),
            ("🌭", "cachorro quente"),
            ("🥪", "sanduiche"),
            ("🌮", "taco"),
            ("🍝", "macarrao massa"),
            ("🍚", "arroz"),
            ("🍣", "sushi"),
            ("🥗", "salada"),
            ("🍖", "carne churrasco"),
            ("🍗", "frango coxa"),
            ("🥩", "carne bife churrasco"),
            ("🍳", "ovo frito"),
            ("🥐", "croissant"),
            ("🍞", "pao"),
            ("🧀", "queijo"),
            ("🍰", "bolo fatia"),
            ("🍫", "chocolate"),
            ("🍬", "bala doce"),
            ("🍭", "pirulito"),
            ("🍩", "rosquinha donut"),
            ("🍪", "biscoito cookie"),
            ("🍦", "sorvete"),
            ("🍿", "pipoca"),
            ("🍎", "maca"),
            ("🍌", "banana"),
            ("🍊", "laranja"),
            ("🍋", "limao"),
            ("🍉", "melancia"),
            ("🍇", "uva"),
            ("🍓", "morango"),
            ("🍍", "abacaxi"),
            ("🥑", "abacate"),
            ("🌽", "milho"),
            ("🥕", "cenoura"),
            ("🌶️", "pimenta"),
        ],
    ),
    (
        "Natureza e lugares",
        &[
            ("☀️", "sol dia"),
            ("🌙", "lua noite"),
            ("⛅", "nublado sol nuvem"),
            ("☁️", "nuvem"),
            ("🌧️", "chuva"),
            ("⛈️", "tempestade raio"),
            ("🌈", "arco-iris"),
            ("❄️", "neve frio floco"),
            ("🌊", "onda mar"),
            ("🌍", "mundo terra planeta"),
            ("🌹", "rosa flor"),
            ("🌸", "flor cerejeira"),
            ("🌻", "girassol flor"),
            ("🌷", "tulipa flor"),
            ("💐", "buque flores"),
            ("🌱", "broto planta"),
            ("🌳", "arvore"),
            ("🌴", "palmeira praia"),
            ("🍀", "trevo sorte"),
            ("🐶", "cachorro"),
            ("🐱", "gato"),
            ("🐭", "rato"),
            ("🐰", "coelho"),
            ("🦊", "raposa"),
            ("🐻", "urso"),
            ("🐼", "panda"),
            ("🦁", "leao"),
            ("🐮", "vaca"),
            ("🐷", "porco"),
            ("🐸", "sapo"),
            ("🐵", "macaco"),
            ("🐔", "galinha"),
            ("🐧", "pinguim"),
            ("🐦", "passaro"),
            ("🦋", "borboleta"),
            ("🐝", "abelha"),
            ("🐞", "joaninha bug"),
            ("🐢", "tartaruga devagar"),
            ("🐍", "cobra"),
            ("🐟", "peixe"),
            ("🐴", "cavalo"),
            ("🦄", "unicornio"),
            ("🏠", "casa"),
            ("🏢", "predio escritorio"),
            ("🏥", "hospital"),
            ("🏦", "banco"),
            ("🏫", "escola"),
            ("⛪", "igreja"),
            ("🏖️", "praia"),
            ("⛰️", "montanha"),
            ("🚗", "carro"),
            ("🚕", "taxi"),
            ("🚌", "onibus"),
            ("🚚", "caminhao entrega"),
            ("🏍️", "moto"),
            ("🚲", "bicicleta"),
            ("✈️", "aviao viagem"),
            ("🚢", "navio"),
            ("⛽", "gasolina posto"),
            ("🚦", "semaforo transito"),
            ("⚽", "futebol bola"),
            ("🏀", "basquete bola"),
            ("🏐", "volei bola"),
            ("🎮", "videogame controle jogo"),
            ("🎲", "dado jogo"),
            ("🇧🇷", "brasil bandeira"),
        ],
    ),
];

/// What the picker remembers between frames.
#[derive(Default)]
pub struct State {
    /// The message being answered, while the list is open.
    of: Option<MessageId>,
    query: String,
    focused: bool,
}

impl State {
    /// Opens the list for a message.
    pub fn open(&mut self, of: MessageId) {
        *self = Self { of: Some(of), ..Self::default() };
    }

    pub fn is_open(&self) -> bool {
        self.of.is_some()
    }
}

/// Shows the list while it is open. Returns the message and the emoji once one is chosen.
pub fn show(ctx: &Context, state: &mut State) -> Option<(MessageId, &'static str)> {
    state.of.as_ref()?;
    let palette = Palette::of(ctx.global_style().visuals.dark_mode);
    let frame = egui::Frame::new()
        .fill(palette.panel)
        .stroke(Stroke::new(1.0, palette.line))
        .corner_radius(18)
        .inner_margin(Margin::same(18))
        .shadow(egui::Shadow { offset: [0, 14], blur: 40, spread: 0, color: Color32::from_black_alpha(120) });
    let mut chosen = None;
    let mut close = false;
    let modal = egui::Modal::new(egui::Id::unique("emoji-list")).frame(frame).show(ctx, |ui| {
        ui.set_width(396.0);
        ui.spacing_mut().item_spacing.y = 8.0;
        ui.horizontal(|ui| {
            ui.label(RichText::new("Reagir com").font(fonts::semibold(16.0)).color(palette.text));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (rect, click) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::click());
                if click.hovered() {
                    ui.painter().rect_filled(rect, 9.0, palette.hover);
                }
                icons::draw(ui.painter(), rect.center(), 12.0, Icon::Close, palette.weak);
                close |= click.on_hover_text("Fechar (Esc)").clicked();
            });
        });
        egui::Frame::new().fill(palette.raised).corner_radius(11).inner_margin(Margin::symmetric(12, 7)).show(
            ui,
            |ui| {
                let edit = TextEdit::singleline(&mut state.query)
                    .hint_text("Procurar: certo, coração, festa…")
                    .font(fonts::regular(14.0))
                    .desired_width(f32::INFINITY)
                    .frame(egui::Frame::NONE);
                let response = ui.add(edit);
                if !state.focused || ui.memory(|memory| memory.focused().is_none()) {
                    state.focused = true;
                    response.request_focus();
                }
            },
        );
        let wanted = format::fold(state.query.trim());
        let words: Vec<&str> = wanted.split_whitespace().collect();
        let mut any = false;
        ScrollArea::vertical().max_height(330.0).auto_shrink([false, false]).show(ui, |ui| {
            for (title, emojis) in GROUPS {
                let found: Vec<&'static str> = emojis
                    .iter()
                    .filter(|(emoji, names)| words.iter().all(|word| names.contains(word) || emoji == word))
                    .map(|(emoji, _)| *emoji)
                    .collect();
                if found.is_empty() {
                    continue;
                }
                any = true;
                ui.label(RichText::new(*title).font(fonts::medium(12.0)).color(palette.weak));
                if let Some(emoji) = grid(ui, &found, &palette) {
                    chosen = Some(emoji);
                }
                ui.add_space(4.0);
            }
            if !any {
                ui.add_space(24.0);
                ui.vertical_centered(|ui| {
                    ui.label(
                        RichText::new("Nenhum emoji com esse nome.").font(fonts::regular(13.5)).color(palette.weak),
                    );
                });
            }
        });
    });
    close |= modal.should_close() || ctx.input(|input| input.key_pressed(Key::Escape));
    let picked = chosen.and_then(|emoji| state.of.clone().map(|of| (of, emoji)));
    if close || picked.is_some() {
        *state = State::default();
    }
    picked
}

/// The emojis of a group, eight to a line. Returns the one clicked.
fn grid(ui: &mut Ui, emojis: &[&'static str], palette: &Palette) -> Option<&'static str> {
    const CELL: f32 = 46.0;
    const ACROSS: usize = 8;
    let lines = emojis.len().div_ceil(ACROSS);
    let (rect, _) = ui.allocate_exact_size(vec2(CELL * ACROSS as f32, CELL * lines as f32), Sense::hover());
    let mut chosen = None;
    for (index, emoji) in emojis.iter().enumerate() {
        let corner = pos2(rect.left() + (index % ACROSS) as f32 * CELL, rect.top() + (index / ACROSS) as f32 * CELL);
        let cell = egui::Rect::from_min_size(corner, vec2(CELL, CELL));
        if !ui.is_rect_visible(cell) {
            continue;
        }
        let click = ui.interact(cell, ui.scope_id().with(("emoji", *emoji)), Sense::click());
        if click.hovered() {
            ui.painter().rect_filled(cell.shrink(2.0), 10.0, palette.hover);
        }
        ui.painter().text(cell.center(), egui::Align2::CENTER_CENTER, *emoji, fonts::regular(25.0), palette.text);
        if click.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            chosen = Some(*emoji);
        }
    }
    chosen
}

#[cfg(test)]
mod tests {
    use super::GROUPS;

    #[test]
    fn every_emoji_is_there_once_and_is_found_by_plain_words() {
        let mut seen = std::collections::HashSet::new();
        for (_, emojis) in GROUPS {
            for (emoji, names) in *emojis {
                assert!(seen.insert(*emoji), "{emoji} is listed twice");
                assert!(!names.is_empty() && *names == crate::format::fold(names), "{emoji}: {names}");
            }
        }
        assert!(seen.len() > 300);
        let found = |word: &str| {
            GROUPS.iter().flat_map(|(_, emojis)| emojis.iter()).any(|(e, n)| *e == "✅" && n.contains(word))
        };
        assert!(found("check") && found("verde") && found("deu certo"));
    }
}
