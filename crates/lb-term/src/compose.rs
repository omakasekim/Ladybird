//! Text written as base char and marks (`e` + U+0301, or the jamo of a Korean syllable, as macOS writes
//! file names) and the same text as single chars compare equal once both are composed. Used by the
//! search in a pane (`search.rs`) and in all panes (lb-server).
//!
//! This is the composing half of Unicode's NFC (UAX #15). Chars that NFC replaces by others even
//! without a mark behind them (U+212B, the CJK compatibility ideographs) stay what they are, so
//! whatever a search found before it still finds.
//!
//! The tables are Unicode 17.0 (`UnicodeData.txt`, `CompositionExclusions.txt`), as Python's
//! `unicodedata` has them.

use std::borrow::Cow;
use std::sync::LazyLock;

use unicode_width::UnicodeWidthChar;

/// Whether `c` can melt into a char before it. Quick, and says yes to a few that cannot.
#[inline(always)]
pub(crate) fn may_join(c: char) -> bool {
    let c = c as u32;
    c >= 0x300
        && matches!(
            c,
            0x300..=0x345 | 0x653..=0x655 | 0x93c..=0xddf | 0x102e | 0x1161..=0x11c2 | 0x1b35
                | 0x3099..=0x309a | 0x110ba..=0x16d67
        )
}

fn class(c: char) -> u8 {
    let u = c as u32;
    if u < 0x300 {
        return 0;
    }
    let i = CLASSES.partition_point(|r| r.1 < u);
    CLASSES.get(i).filter(|r| r.0 <= u).map_or(0, |r| r.2)
}

/// The char that `a` and `b` make together.
fn pair(a: char, b: char) -> Option<char> {
    let (x, y) = (a as u32, b as u32);
    if (0x1100..=0x1112).contains(&x) && (0x1161..=0x1175).contains(&y) {
        return char::from_u32(0xac00 + ((x - 0x1100) * 21 + y - 0x1161) * 28);
    }
    if (0xac00..=0xd7a3).contains(&x)
        && (x - 0xac00).is_multiple_of(28)
        && (0x11a8..=0x11c2).contains(&y)
    {
        return char::from_u32(x + y - 0x11a7);
    }
    let i = PAIRS
        .composed
        .binary_search_by_key(&(b, a), |p| (p.0, p.1))
        .ok()?;
    Some(PAIRS.composed[i].2)
}

/// The two chars that make `c`, for all but Korean syllables.
fn split(c: char) -> Option<(char, char)> {
    // No accent on its own has parts in these tables, and most chars come before the first one.
    if c < '\u{c0}' || matches!(c as u32, 0x300..=0x36f | 0x3400..=0xd7a3) {
        return None;
    }
    let i = PAIRS.parts.binary_search_by_key(&c, |p| p.0).ok()?;
    let (_, first, second) = PAIRS.parts[i];
    Some((first, second))
}

/// [`COMPOSED`] in the orders it is looked up in.
struct Pairs {
    /// `(second, first, composed)`.
    composed: Vec<(char, char, char)>,
    /// `(composed, first, second)`.
    parts: Vec<(char, char, char)>,
}

static PAIRS: LazyLock<Pairs> = LazyLock::new(|| {
    let mut composed = Vec::with_capacity(1000);
    for (second, list) in COMPOSED {
        let mut chars = list.chars();
        while let (Some(first), Some(both)) = (chars.next(), chars.next()) {
            composed.push((*second, first, both));
        }
    }
    composed.sort_unstable();
    let mut parts: Vec<_> = composed.iter().map(|p| (p.2, p.1, p.0)).collect();
    parts.sort_unstable();
    Pairs { composed, parts }
});

/// Take `c` apart as far as it goes.
fn push_split(c: char, out: &mut Vec<char>) {
    match split(c) {
        Some((first, second)) => {
            push_split(first, out);
            out.push(second);
        }
        None => out.push(c),
    }
}

/// `base` and the marks behind it, composed, into `out`. The first char is the new base; marks it
/// has no single char with follow.
fn merge(base: char, marks: &[char], out: &mut Vec<char>) {
    out.clear();
    push_split(base, out);
    for &m in marks {
        push_split(m, out);
    }
    for run in out[1..].chunk_by_mut(|a, b| class(*a) != 0 && class(*b) != 0) {
        run.sort_by_key(|c| class(*c));
    }
    // Where the char is that marks melt into, and the class of the last mark that stayed behind it:
    // one of the same class or a higher one is in the way of the next.
    let mut head = 0;
    let mut before = None;
    let mut kept = 1;
    for i in 1..out.len() {
        let c = out[i];
        let k = class(c);
        if before.is_none_or(|b| b < k)
            && let Some(both) = pair(out[head], c)
        {
            out[head] = both;
            continue;
        }
        if k == 0 {
            head = kept;
            before = None;
        } else {
            before = Some(k);
        }
        out[kept] = c;
        kept += 1;
    }
    out.truncate(kept);
}

/// What a cell with `base` and `marks` compares as.
pub(crate) fn base_of(base: char, marks: &[char]) -> char {
    match marks {
        _ if !marks.iter().copied().any(may_join) => base,
        [m] if base.is_ascii() || ('\u{1100}'..='\u{1112}').contains(&base) => {
            pair(base, *m).unwrap_or(base)
        }
        _ => {
            let mut out = Vec::with_capacity(8);
            merge(base, marks, &mut out);
            out[0]
        }
    }
}

/// `s` composed. Borrowed, at the cost of one look at every char, when nothing changes.
///
/// ```
/// use lb_term::compose::text;
/// assert_eq!(text("\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af}.txt").0, "한글.txt");
/// ```
pub fn text(s: &str) -> (Cow<'_, str>, Origin) {
    let mut origin = Origin(Vec::new());
    if s.is_ascii() || !s.chars().any(may_join) {
        return (Cow::Borrowed(s), origin);
    }
    let mut out = String::with_capacity(s.len());
    let mut marks = Vec::new();
    let mut merged = Vec::new();
    let mut it = s.char_indices().peekable();
    while let Some((at, base)) = it.next() {
        marks.clear();
        while let Some((_, m)) = it.next_if(|(_, c)| may_join(*c) || class(*c) != 0) {
            marks.push(m);
        }
        if marks.is_empty() {
            out.push(base);
            continue;
        }
        merge(base, &marks, &mut merged);
        origin.0.push((out.len(), at));
        out.extend(&merged);
        let next = it.peek().map_or(s.len(), |(i, _)| *i);
        origin.0.push((out.len(), next));
    }
    (Cow::Owned(out), origin)
}

/// Where the bytes of a composed text were in the text it was made of.
pub struct Origin(Vec<(usize, usize)>);

impl Origin {
    /// The place in the old text of byte `at` of the new one; for the end of a match with `end`,
    /// which takes the marks of its last char along.
    pub fn of(&self, at: usize, end: bool) -> usize {
        // Pairs of (new, old): the start and the end of every composed char with its marks.
        let i = self.0.partition_point(|p| p.0 <= at);
        let Some(&(new, old)) = i.checked_sub(1).map(|i| &self.0[i]) else {
            return at;
        };
        if i % 2 == 1 && at > new {
            // Between a char and marks that stayed behind it.
            return if end { self.0[i].1 } else { old };
        }
        old + (at - new)
    }
}

/// A search pattern composed. With `cells`, for a search that sees one char of every cell, marks
/// that stay behind a letter go away: such a search cannot see them, and never matched them.
///
/// Everything else of a regular expression keeps its meaning: a letter behind a backslash and marks
/// written as an escape are left alone.
pub fn pattern(p: &str, cells: bool) -> Cow<'_, str> {
    let mark = |c: char| {
        if cells {
            c.width() == Some(0) && !c.is_ascii()
        } else {
            may_join(c) || class(c) != 0
        }
    };
    if p.is_ascii() || !p.chars().any(mark) {
        return Cow::Borrowed(p);
    }
    let mut out = String::with_capacity(p.len());
    let mut marks = Vec::new();
    let mut merged = Vec::new();
    let mut it = p.chars().peekable();
    let (mut escaped, mut sets) = (false, 0u32);
    while let Some(c) = it.next() {
        let literal = !escaped && (c.is_alphanumeric() || !c.is_ascii()) && !mark(c);
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '[' => sets += 1,
            ']' => sets = sets.saturating_sub(1),
            _ => {}
        }
        marks.clear();
        if literal {
            while let Some(m) = it.next_if(|m| mark(*m)) {
                marks.push(m);
            }
        }
        if marks.is_empty() {
            out.push(c);
            continue;
        }
        merge(c, &marks, &mut merged);
        if cells && sets == 0 {
            merged.truncate(1);
        }
        out.extend(&merged);
    }
    Cow::Owned(out)
}

/// `(second, "first composed first composed …")`, sorted by the second char.
#[rustfmt::skip]
const COMPOSED: &[(char, &str)] = &[
    ('\u{300}', "AÀEÈIÌOÒUÙaàeèiìoòuùÜǛüǜNǸnǹЕЀИЍеѐиѝĒḔēḕŌṐōṑWẀwẁÂẦâầĂẰăằÊỀêềÔỒôồƠỜơờƯỪưừYỲyỳἀἂἁἃἈἊἉἋἐἒἑἓἘἚἙἛἠἢἡἣἨἪἩἫἰἲἱἳἸἺἹἻὀὂὁὃὈὊὉὋὐὒὑὓὙὛὠὢὡὣὨὪὩὫαὰεὲηὴιὶοὸυὺωὼΑᾺΕῈΗῊ᾿῍ϊῒΙῚ῾῝ϋῢΥῪ¨῭ΟῸΩῺ"),
    ('\u{301}', "AÁEÉIÍOÓUÚYÝaáeéiíoóuúyýCĆcćLĹlĺNŃnńRŔrŕSŚsśZŹzźÜǗüǘGǴgǵÅǺåǻÆǼæǽØǾøǿ¨΅ΑΆΕΈΗΉΙΊΟΌΥΎΩΏϊΐαάεέηήιίϋΰοόυύωώϒϓГЃКЌгѓкќÇḈçḉĒḖēḗÏḮïḯKḰkḱMḾmḿÕṌõṍŌṒōṓPṔpṕŨṸũṹWẂwẃÂẤâấĂẮăắÊẾêếÔỐôốƠỚơớƯỨưứἀἄἁἅἈἌἉἍἐἔἑἕἘἜἙἝἠἤἡἥἨἬἩἭἰἴἱἵἸἼἹἽὀὄὁὅὈὌὉὍὐὔὑὕὙὝὠὤὡὥὨὬὩὭ᾿῎῾῞"),
    ('\u{302}', "AÂEÊIÎOÔUÛaâeêiîoôuûCĈcĉGĜgĝHĤhĥJĴjĵSŜsŝWŴwŵYŶyŷZẐzẑẠẬạậẸỆẹệỌỘọộ"),
    ('\u{303}', "AÃNÑOÕaãnñoõIĨiĩUŨuũVṼvṽÂẪâẫĂẴăẵEẼeẽÊỄêễÔỖôỗƠỠơỡƯỮưữYỸyỹ"),
    ('\u{304}', "AĀaāEĒeēIĪiīOŌoōUŪuūÜǕüǖÄǞäǟȦǠȧǡÆǢæǣǪǬǫǭÖȪöȫÕȬõȭȮȰȯȱYȲyȳИӢиӣУӮуӯGḠgḡḶḸḷḹṚṜṛṝαᾱΑᾹιῑΙῙυῡΥῩ"),
    ('\u{306}', "AĂaăEĔeĕGĞgğIĬiĭOŎoŏUŬuŭУЎИЙийуўЖӁжӂАӐаӑЕӖеӗȨḜȩḝẠẶạặαᾰΑᾸιῐΙῘυῠΥῨ"),
    ('\u{307}', "CĊcċEĖeėGĠgġIİZŻzżAȦaȧOȮoȯBḂbḃDḊdḋFḞfḟHḢhḣMṀmṁNṄnṅPṖpṗRṘrṙSṠsṡŚṤśṥŠṦšṧṢṨṣṩTṪtṫWẆwẇXẊxẋYẎyẏſẛ\u{105d2}\u{105c9}\u{105da}\u{105e4}"),
    ('\u{308}', "AÄEËIÏOÖUÜaäeëiïoöuüyÿYŸΙΪΥΫιϊυϋϒϔЕЁІЇеёіїАӒаӓӘӚәӛЖӜжӝЗӞзӟИӤиӥОӦоӧӨӪөӫЭӬэӭУӰуӱЧӴчӵЫӸыӹHḦhḧÕṎõṏŪṺūṻWẄwẅXẌxẍtẗ"),
    ('\u{309}', "AẢaảÂẨâẩĂẲăẳEẺeẻÊỂêểIỈiỉOỎoỏÔỔôổƠỞơởUỦuủƯỬưửYỶyỷ"),
    ('\u{30a}', "AÅaåUŮuůwẘyẙ"),
    ('\u{30b}', "OŐoőUŰuűУӲуӳ"),
    ('\u{30c}', "CČcčDĎdďEĚeěLĽlľNŇnňRŘrřSŠsšTŤtťZŽzžAǍaǎIǏiǐOǑoǒUǓuǔÜǙüǚGǦgǧKǨkǩƷǮʒǯjǰHȞhȟ"),
    ('\u{30f}', "AȀaȁEȄeȅIȈiȉOȌoȍRȐrȑUȔuȕѴѶѵѷ"),
    ('\u{311}', "AȂaȃEȆeȇIȊiȋOȎoȏRȒrȓUȖuȗ"),
    ('\u{313}', "αἀΑἈεἐΕἘηἠΗἨιἰΙἸοὀΟὈυὐωὠΩὨρῤ"),
    ('\u{314}', "αἁΑἉεἑΕἙηἡΗἩιἱΙἹοὁΟὉυὑΥὙωὡΩὩρῥΡῬ"),
    ('\u{31b}', "OƠoơUƯuư"),
    ('\u{323}', "BḄbḅDḌdḍHḤhḥKḲkḳLḶlḷMṂmṃNṆnṇRṚrṛSṢsṣTṬtṭVṾvṿWẈwẉZẒzẓAẠaạEẸeẹIỊiịOỌoọƠỢơợUỤuụƯỰưựYỴyỵ"),
    ('\u{324}', "UṲuṳ"),
    ('\u{325}', "AḀaḁ"),
    ('\u{326}', "SȘsșTȚtț"),
    ('\u{327}', "CÇcçGĢgģKĶkķLĻlļNŅnņRŖrŗSŞsşTŢtţEȨeȩDḐdḑHḨhḩ"),
    ('\u{328}', "AĄaąEĘeęIĮiįUŲuųOǪoǫ"),
    ('\u{32d}', "DḒdḓEḘeḙLḼlḽNṊnṋTṰtṱUṶuṷ"),
    ('\u{32e}', "HḪhḫ"),
    ('\u{330}', "EḚeḛIḬiḭUṴuṵ"),
    ('\u{331}', "BḆbḇDḎdḏKḴkḵLḺlḻNṈnṉRṞrṟTṮtṯZẔzẕhẖ"),
    ('\u{338}', "←↚→↛↔↮⇐⇍⇔⇎⇒⇏∃∄∈∉∋∌∣∤∥∦∼≁≃≄≅≇≈≉=≠≡≢≍≭<≮>≯≤≰≥≱≲≴≳≵≶≸≷≹≺⊀≻⊁⊂⊄⊃⊅⊆⊈⊇⊉⊢⊬⊨⊭⊩⊮⊫⊯≼⋠≽⋡⊑⋢⊒⋣⊲⋪⊳⋫⊴⋬⊵⋭"),
    ('\u{342}', "ἀἆἁἇἈἎἉἏἠἦἡἧἨἮἩἯἰἶἱἷἸἾἹἿὐὖὑὗὙὟὠὦὡὧὨὮὩὯαᾶ¨῁ηῆ᾿῏ιῖϊῗ῾῟υῦϋῧωῶ"),
    ('\u{345}', "ἀᾀἁᾁἂᾂἃᾃἄᾄἅᾅἆᾆἇᾇἈᾈἉᾉἊᾊἋᾋἌᾌἍᾍἎᾎἏᾏἠᾐἡᾑἢᾒἣᾓἤᾔἥᾕἦᾖἧᾗἨᾘἩᾙἪᾚἫᾛἬᾜἭᾝἮᾞἯᾟὠᾠὡᾡὢᾢὣᾣὤᾤὥᾥὦᾦὧᾧὨᾨὩᾩὪᾪὫᾫὬᾬὭᾭὮᾮὯᾯὰᾲαᾳάᾴᾶᾷΑᾼὴῂηῃήῄῆῇΗῌὼῲωῳώῴῶῷΩῼ"),
    ('\u{653}', "\u{627}\u{622}"),
    ('\u{654}', "\u{627}\u{623}\u{648}\u{624}\u{64a}\u{626}\u{6d5}\u{6c0}\u{6c1}\u{6c2}\u{6d2}\u{6d3}"),
    ('\u{655}', "\u{627}\u{625}"),
    ('\u{93c}', "\u{928}\u{929}\u{930}\u{931}\u{933}\u{934}"),
    ('\u{9be}', "\u{9c7}\u{9cb}"),
    ('\u{9d7}', "\u{9c7}\u{9cc}"),
    ('\u{b3e}', "\u{b47}\u{b4b}"),
    ('\u{b56}', "\u{b47}\u{b48}"),
    ('\u{b57}', "\u{b47}\u{b4c}"),
    ('\u{bbe}', "\u{bc6}\u{bca}\u{bc7}\u{bcb}"),
    ('\u{bd7}', "\u{b92}\u{b94}\u{bc6}\u{bcc}"),
    ('\u{c56}', "\u{c46}\u{c48}"),
    ('\u{cc2}', "\u{cc6}\u{cca}"),
    ('\u{cd5}', "\u{cbf}\u{cc0}\u{cc6}\u{cc7}\u{cca}\u{ccb}"),
    ('\u{cd6}', "\u{cc6}\u{cc8}"),
    ('\u{d3e}', "\u{d46}\u{d4a}\u{d47}\u{d4b}"),
    ('\u{d57}', "\u{d46}\u{d4c}"),
    ('\u{dca}', "\u{dd9}\u{dda}\u{ddc}\u{ddd}"),
    ('\u{dcf}', "\u{dd9}\u{ddc}"),
    ('\u{ddf}', "\u{dd9}\u{dde}"),
    ('\u{102e}', "\u{1025}\u{1026}"),
    ('\u{1b35}', "\u{1b05}\u{1b06}\u{1b07}\u{1b08}\u{1b09}\u{1b0a}\u{1b0b}\u{1b0c}\u{1b0d}\u{1b0e}\u{1b11}\u{1b12}\u{1b3a}\u{1b3b}\u{1b3c}\u{1b3d}\u{1b3e}\u{1b40}\u{1b3f}\u{1b41}\u{1b42}\u{1b43}"),
    ('\u{3099}', "かがきぎくぐけげこごさざしじすずせぜそぞただちぢつづてでとどはばひびふぶへべほぼうゔゝゞカガキギクグケゲコゴサザシジスズセゼソゾタダチヂツヅテデトドハバヒビフブヘベホボウヴワヷヰヸヱヹヲヺヽヾ"),
    ('\u{309a}', "はぱひぴふぷへぺほぽハパヒピフプヘペホポ"),
    ('\u{110ba}', "\u{11099}\u{1109a}\u{1109b}\u{1109c}\u{110a5}\u{110ab}"),
    ('\u{11127}', "\u{11131}\u{1112e}\u{11132}\u{1112f}"),
    ('\u{1133e}', "\u{11347}\u{1134b}"),
    ('\u{11357}', "\u{11347}\u{1134c}"),
    ('\u{113b8}', "\u{113c2}\u{113c7}"),
    ('\u{113bb}', "\u{11384}\u{11385}"),
    ('\u{113c2}', "\u{1138b}\u{1138e}\u{113c2}\u{113c5}"),
    ('\u{113c9}', "\u{11382}\u{11383}\u{11390}\u{11391}\u{113c2}\u{113c8}"),
    ('\u{114b0}', "\u{114b9}\u{114bc}"),
    ('\u{114ba}', "\u{114b9}\u{114bb}"),
    ('\u{114bd}', "\u{114b9}\u{114be}"),
    ('\u{115af}', "\u{115b8}\u{115ba}\u{115b9}\u{115bb}"),
    ('\u{11930}', "\u{11935}\u{11938}"),
    ('\u{1611e}', "\u{1611e}\u{16121}"),
    ('\u{1611f}', "\u{1611e}\u{16123}\u{16129}\u{16124}\u{16121}\u{16126}\u{16122}\u{16127}"),
    ('\u{16120}', "\u{1611e}\u{16125}\u{16121}\u{16128}"),
    ('\u{16129}', "\u{1611e}\u{16122}"),
    ('\u{16d67}', "\u{16d67}\u{16d68}\u{16d63}\u{16d69}\u{16d69}\u{16d6a}"),
];

/// Canonical combining classes other than 0: `(first, last, class)`, sorted.
#[rustfmt::skip]
const CLASSES: &[(u32, u32, u8)] = &[
    (0x300, 0x314, 230), (0x315, 0x315, 232), (0x316, 0x319, 220), (0x31a, 0x31a, 232),
    (0x31b, 0x31b, 216), (0x31c, 0x320, 220), (0x321, 0x322, 202), (0x323, 0x326, 220),
    (0x327, 0x328, 202), (0x329, 0x333, 220), (0x334, 0x338, 1), (0x339, 0x33c, 220),
    (0x33d, 0x344, 230), (0x345, 0x345, 240), (0x346, 0x346, 230), (0x347, 0x349, 220),
    (0x34a, 0x34c, 230), (0x34d, 0x34e, 220), (0x350, 0x352, 230), (0x353, 0x356, 220),
    (0x357, 0x357, 230), (0x358, 0x358, 232), (0x359, 0x35a, 220), (0x35b, 0x35b, 230),
    (0x35c, 0x35c, 233), (0x35d, 0x35e, 234), (0x35f, 0x35f, 233), (0x360, 0x361, 234),
    (0x362, 0x362, 233), (0x363, 0x36f, 230), (0x483, 0x487, 230), (0x591, 0x591, 220),
    (0x592, 0x595, 230), (0x596, 0x596, 220), (0x597, 0x599, 230), (0x59a, 0x59a, 222),
    (0x59b, 0x59b, 220), (0x59c, 0x5a1, 230), (0x5a2, 0x5a7, 220), (0x5a8, 0x5a9, 230),
    (0x5aa, 0x5aa, 220), (0x5ab, 0x5ac, 230), (0x5ad, 0x5ad, 222), (0x5ae, 0x5ae, 228),
    (0x5af, 0x5af, 230), (0x5b0, 0x5b0, 10), (0x5b1, 0x5b1, 11), (0x5b2, 0x5b2, 12),
    (0x5b3, 0x5b3, 13), (0x5b4, 0x5b4, 14), (0x5b5, 0x5b5, 15), (0x5b6, 0x5b6, 16),
    (0x5b7, 0x5b7, 17), (0x5b8, 0x5b8, 18), (0x5b9, 0x5ba, 19), (0x5bb, 0x5bb, 20),
    (0x5bc, 0x5bc, 21), (0x5bd, 0x5bd, 22), (0x5bf, 0x5bf, 23), (0x5c1, 0x5c1, 24),
    (0x5c2, 0x5c2, 25), (0x5c4, 0x5c4, 230), (0x5c5, 0x5c5, 220), (0x5c7, 0x5c7, 18),
    (0x610, 0x617, 230), (0x618, 0x618, 30), (0x619, 0x619, 31), (0x61a, 0x61a, 32),
    (0x64b, 0x64b, 27), (0x64c, 0x64c, 28), (0x64d, 0x64d, 29), (0x64e, 0x64e, 30),
    (0x64f, 0x64f, 31), (0x650, 0x650, 32), (0x651, 0x651, 33), (0x652, 0x652, 34),
    (0x653, 0x654, 230), (0x655, 0x656, 220), (0x657, 0x65b, 230), (0x65c, 0x65c, 220),
    (0x65d, 0x65e, 230), (0x65f, 0x65f, 220), (0x670, 0x670, 35), (0x6d6, 0x6dc, 230),
    (0x6df, 0x6e2, 230), (0x6e3, 0x6e3, 220), (0x6e4, 0x6e4, 230), (0x6e7, 0x6e8, 230),
    (0x6ea, 0x6ea, 220), (0x6eb, 0x6ec, 230), (0x6ed, 0x6ed, 220), (0x711, 0x711, 36),
    (0x730, 0x730, 230), (0x731, 0x731, 220), (0x732, 0x733, 230), (0x734, 0x734, 220),
    (0x735, 0x736, 230), (0x737, 0x739, 220), (0x73a, 0x73a, 230), (0x73b, 0x73c, 220),
    (0x73d, 0x73d, 230), (0x73e, 0x73e, 220), (0x73f, 0x741, 230), (0x742, 0x742, 220),
    (0x743, 0x743, 230), (0x744, 0x744, 220), (0x745, 0x745, 230), (0x746, 0x746, 220),
    (0x747, 0x747, 230), (0x748, 0x748, 220), (0x749, 0x74a, 230), (0x7eb, 0x7f1, 230),
    (0x7f2, 0x7f2, 220), (0x7f3, 0x7f3, 230), (0x7fd, 0x7fd, 220), (0x816, 0x819, 230),
    (0x81b, 0x823, 230), (0x825, 0x827, 230), (0x829, 0x82d, 230), (0x859, 0x85b, 220),
    (0x897, 0x898, 230), (0x899, 0x89b, 220), (0x89c, 0x89f, 230), (0x8ca, 0x8ce, 230),
    (0x8cf, 0x8d3, 220), (0x8d4, 0x8e1, 230), (0x8e3, 0x8e3, 220), (0x8e4, 0x8e5, 230),
    (0x8e6, 0x8e6, 220), (0x8e7, 0x8e8, 230), (0x8e9, 0x8e9, 220), (0x8ea, 0x8ec, 230),
    (0x8ed, 0x8ef, 220), (0x8f0, 0x8f0, 27), (0x8f1, 0x8f1, 28), (0x8f2, 0x8f2, 29),
    (0x8f3, 0x8f5, 230), (0x8f6, 0x8f6, 220), (0x8f7, 0x8f8, 230), (0x8f9, 0x8fa, 220),
    (0x8fb, 0x8ff, 230), (0x93c, 0x93c, 7), (0x94d, 0x94d, 9), (0x951, 0x951, 230),
    (0x952, 0x952, 220), (0x953, 0x954, 230), (0x9bc, 0x9bc, 7), (0x9cd, 0x9cd, 9),
    (0x9fe, 0x9fe, 230), (0xa3c, 0xa3c, 7), (0xa4d, 0xa4d, 9), (0xabc, 0xabc, 7), (0xacd, 0xacd, 9),
    (0xb3c, 0xb3c, 7), (0xb4d, 0xb4d, 9), (0xbcd, 0xbcd, 9), (0xc3c, 0xc3c, 7), (0xc4d, 0xc4d, 9),
    (0xc55, 0xc55, 84), (0xc56, 0xc56, 91), (0xcbc, 0xcbc, 7), (0xccd, 0xccd, 9), (0xd3b, 0xd3c, 9),
    (0xd4d, 0xd4d, 9), (0xdca, 0xdca, 9), (0xe38, 0xe39, 103), (0xe3a, 0xe3a, 9),
    (0xe48, 0xe4b, 107), (0xeb8, 0xeb9, 118), (0xeba, 0xeba, 9), (0xec8, 0xecb, 122),
    (0xf18, 0xf19, 220), (0xf35, 0xf35, 220), (0xf37, 0xf37, 220), (0xf39, 0xf39, 216),
    (0xf71, 0xf71, 129), (0xf72, 0xf72, 130), (0xf74, 0xf74, 132), (0xf7a, 0xf7d, 130),
    (0xf80, 0xf80, 130), (0xf82, 0xf83, 230), (0xf84, 0xf84, 9), (0xf86, 0xf87, 230),
    (0xfc6, 0xfc6, 220), (0x1037, 0x1037, 7), (0x1039, 0x103a, 9), (0x108d, 0x108d, 220),
    (0x135d, 0x135f, 230), (0x1714, 0x1715, 9), (0x1734, 0x1734, 9), (0x17d2, 0x17d2, 9),
    (0x17dd, 0x17dd, 230), (0x18a9, 0x18a9, 228), (0x1939, 0x1939, 222), (0x193a, 0x193a, 230),
    (0x193b, 0x193b, 220), (0x1a17, 0x1a17, 230), (0x1a18, 0x1a18, 220), (0x1a60, 0x1a60, 9),
    (0x1a75, 0x1a7c, 230), (0x1a7f, 0x1a7f, 220), (0x1ab0, 0x1ab4, 230), (0x1ab5, 0x1aba, 220),
    (0x1abb, 0x1abc, 230), (0x1abd, 0x1abd, 220), (0x1abf, 0x1ac0, 220), (0x1ac1, 0x1ac2, 230),
    (0x1ac3, 0x1ac4, 220), (0x1ac5, 0x1ac9, 230), (0x1aca, 0x1aca, 220), (0x1acb, 0x1adc, 230),
    (0x1add, 0x1add, 220), (0x1ae0, 0x1ae5, 230), (0x1ae6, 0x1ae6, 220), (0x1ae7, 0x1aea, 230),
    (0x1aeb, 0x1aeb, 234), (0x1b34, 0x1b34, 7), (0x1b44, 0x1b44, 9), (0x1b6b, 0x1b6b, 230),
    (0x1b6c, 0x1b6c, 220), (0x1b6d, 0x1b73, 230), (0x1baa, 0x1bab, 9), (0x1be6, 0x1be6, 7),
    (0x1bf2, 0x1bf3, 9), (0x1c37, 0x1c37, 7), (0x1cd0, 0x1cd2, 230), (0x1cd4, 0x1cd4, 1),
    (0x1cd5, 0x1cd9, 220), (0x1cda, 0x1cdb, 230), (0x1cdc, 0x1cdf, 220), (0x1ce0, 0x1ce0, 230),
    (0x1ce2, 0x1ce8, 1), (0x1ced, 0x1ced, 220), (0x1cf4, 0x1cf4, 230), (0x1cf8, 0x1cf9, 230),
    (0x1dc0, 0x1dc1, 230), (0x1dc2, 0x1dc2, 220), (0x1dc3, 0x1dc9, 230), (0x1dca, 0x1dca, 220),
    (0x1dcb, 0x1dcc, 230), (0x1dcd, 0x1dcd, 234), (0x1dce, 0x1dce, 214), (0x1dcf, 0x1dcf, 220),
    (0x1dd0, 0x1dd0, 202), (0x1dd1, 0x1df5, 230), (0x1df6, 0x1df6, 232), (0x1df7, 0x1df8, 228),
    (0x1df9, 0x1df9, 220), (0x1dfa, 0x1dfa, 218), (0x1dfb, 0x1dfb, 230), (0x1dfc, 0x1dfc, 233),
    (0x1dfd, 0x1dfd, 220), (0x1dfe, 0x1dfe, 230), (0x1dff, 0x1dff, 220), (0x20d0, 0x20d1, 230),
    (0x20d2, 0x20d3, 1), (0x20d4, 0x20d7, 230), (0x20d8, 0x20da, 1), (0x20db, 0x20dc, 230),
    (0x20e1, 0x20e1, 230), (0x20e5, 0x20e6, 1), (0x20e7, 0x20e7, 230), (0x20e8, 0x20e8, 220),
    (0x20e9, 0x20e9, 230), (0x20ea, 0x20eb, 1), (0x20ec, 0x20ef, 220), (0x20f0, 0x20f0, 230),
    (0x2cef, 0x2cf1, 230), (0x2d7f, 0x2d7f, 9), (0x2de0, 0x2dff, 230), (0x302a, 0x302a, 218),
    (0x302b, 0x302b, 228), (0x302c, 0x302c, 232), (0x302d, 0x302d, 222), (0x302e, 0x302f, 224),
    (0x3099, 0x309a, 8), (0xa66f, 0xa66f, 230), (0xa674, 0xa67d, 230), (0xa69e, 0xa69f, 230),
    (0xa6f0, 0xa6f1, 230), (0xa806, 0xa806, 9), (0xa82c, 0xa82c, 9), (0xa8c4, 0xa8c4, 9),
    (0xa8e0, 0xa8f1, 230), (0xa92b, 0xa92d, 220), (0xa953, 0xa953, 9), (0xa9b3, 0xa9b3, 7),
    (0xa9c0, 0xa9c0, 9), (0xaab0, 0xaab0, 230), (0xaab2, 0xaab3, 230), (0xaab4, 0xaab4, 220),
    (0xaab7, 0xaab8, 230), (0xaabe, 0xaabf, 230), (0xaac1, 0xaac1, 230), (0xaaf6, 0xaaf6, 9),
    (0xabed, 0xabed, 9), (0xfb1e, 0xfb1e, 26), (0xfe20, 0xfe26, 230), (0xfe27, 0xfe2d, 220),
    (0xfe2e, 0xfe2f, 230), (0x101fd, 0x101fd, 220), (0x102e0, 0x102e0, 220),
    (0x10376, 0x1037a, 230), (0x10a0d, 0x10a0d, 220), (0x10a0f, 0x10a0f, 230),
    (0x10a38, 0x10a38, 230), (0x10a39, 0x10a39, 1), (0x10a3a, 0x10a3a, 220), (0x10a3f, 0x10a3f, 9),
    (0x10ae5, 0x10ae5, 230), (0x10ae6, 0x10ae6, 220), (0x10d24, 0x10d27, 230),
    (0x10d69, 0x10d6d, 230), (0x10eab, 0x10eac, 230), (0x10efa, 0x10efb, 220),
    (0x10efd, 0x10eff, 220), (0x10f46, 0x10f47, 220), (0x10f48, 0x10f4a, 230),
    (0x10f4b, 0x10f4b, 220), (0x10f4c, 0x10f4c, 230), (0x10f4d, 0x10f50, 220),
    (0x10f82, 0x10f82, 230), (0x10f83, 0x10f83, 220), (0x10f84, 0x10f84, 230),
    (0x10f85, 0x10f85, 220), (0x11046, 0x11046, 9), (0x11070, 0x11070, 9), (0x1107f, 0x1107f, 9),
    (0x110b9, 0x110b9, 9), (0x110ba, 0x110ba, 7), (0x11100, 0x11102, 230), (0x11133, 0x11134, 9),
    (0x11173, 0x11173, 7), (0x111c0, 0x111c0, 9), (0x111ca, 0x111ca, 7), (0x11235, 0x11235, 9),
    (0x11236, 0x11236, 7), (0x112e9, 0x112e9, 7), (0x112ea, 0x112ea, 9), (0x1133b, 0x1133c, 7),
    (0x1134d, 0x1134d, 9), (0x11366, 0x1136c, 230), (0x11370, 0x11374, 230), (0x113ce, 0x113d0, 9),
    (0x11442, 0x11442, 9), (0x11446, 0x11446, 7), (0x1145e, 0x1145e, 230), (0x114c2, 0x114c2, 9),
    (0x114c3, 0x114c3, 7), (0x115bf, 0x115bf, 9), (0x115c0, 0x115c0, 7), (0x1163f, 0x1163f, 9),
    (0x116b6, 0x116b6, 9), (0x116b7, 0x116b7, 7), (0x1172b, 0x1172b, 9), (0x11839, 0x11839, 9),
    (0x1183a, 0x1183a, 7), (0x1193d, 0x1193e, 9), (0x11943, 0x11943, 7), (0x119e0, 0x119e0, 9),
    (0x11a34, 0x11a34, 9), (0x11a47, 0x11a47, 9), (0x11a99, 0x11a99, 9), (0x11c3f, 0x11c3f, 9),
    (0x11d42, 0x11d42, 7), (0x11d44, 0x11d45, 9), (0x11d97, 0x11d97, 9), (0x11f41, 0x11f42, 9),
    (0x1612f, 0x1612f, 9), (0x16af0, 0x16af4, 1), (0x16b30, 0x16b36, 230), (0x16ff0, 0x16ff1, 6),
    (0x1bc9e, 0x1bc9e, 1), (0x1d165, 0x1d166, 216), (0x1d167, 0x1d169, 1), (0x1d16d, 0x1d16d, 226),
    (0x1d16e, 0x1d172, 216), (0x1d17b, 0x1d182, 220), (0x1d185, 0x1d189, 230),
    (0x1d18a, 0x1d18b, 220), (0x1d1aa, 0x1d1ad, 230), (0x1d242, 0x1d244, 230),
    (0x1e000, 0x1e006, 230), (0x1e008, 0x1e018, 230), (0x1e01b, 0x1e021, 230),
    (0x1e023, 0x1e024, 230), (0x1e026, 0x1e02a, 230), (0x1e08f, 0x1e08f, 230),
    (0x1e130, 0x1e136, 230), (0x1e2ae, 0x1e2ae, 230), (0x1e2ec, 0x1e2ef, 230),
    (0x1e4ec, 0x1e4ed, 232), (0x1e4ee, 0x1e4ee, 220), (0x1e4ef, 0x1e4ef, 230),
    (0x1e5ee, 0x1e5ee, 230), (0x1e5ef, 0x1e5ef, 220), (0x1e6e3, 0x1e6e3, 230),
    (0x1e6e6, 0x1e6e6, 230), (0x1e6ee, 0x1e6ef, 230), (0x1e6f5, 0x1e6f5, 230),
    (0x1e8d0, 0x1e8d6, 220), (0x1e944, 0x1e949, 230), (0x1e94a, 0x1e94a, 7),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn nfc(s: &str) -> String {
        text(s).0.into_owned()
    }

    #[test]
    fn composes_as_unicode_says() {
        for (from, to) in [
            ("\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af}", "한글"),
            ("가\u{11a8}", "각"),
            ("\u{1100}\u{1161}", "가"),
            // An old Korean vowel has no syllable.
            ("\u{1112}\u{119e}\u{11ab}", "\u{1112}\u{119e}\u{11ab}"),
            ("각\u{11a8}", "각\u{11a8}"),
            ("e\u{301}", "é"),
            ("e\u{302}\u{301}", "ế"),
            ("o\u{302}\u{323}", "ộ"),
            ("ô\u{323}", "ộ"),
            ("é\u{323}", "ẹ\u{301}"),
            ("A\u{30a}", "Å"),
            ("か\u{3099}", "が"),
            ("ハ\u{309a}", "パ"),
            ("q\u{302}", "q\u{302}"),
            ("a\u{34f}\u{301}", "a\u{34f}\u{301}"),
            ("a\u{315}\u{300}", "à\u{315}"),
            // Nothing is replaced that has no mark behind it.
            ("\u{212b}\u{f900}\u{958}", "\u{212b}\u{f900}\u{958}"),
            ("\u{301}a", "\u{301}a"),
        ] {
            assert_eq!(nfc(from), to, "{from:?}");
        }
    }

    #[test]
    fn tables_are_in_order() {
        assert!(CLASSES.windows(2).all(|w| w[0].1 < w[1].0));
        assert_eq!((PAIRS.composed.len(), PAIRS.parts.len()), (961, 961));
        for &(second, first, both) in &PAIRS.composed {
            assert!(may_join(second), "{second:?}");
            assert_eq!(pair(first, second), Some(both));
            assert_eq!(split(both), Some((first, second)));
        }
        assert_eq!(CLASSES.len(), 403);
    }

    #[test]
    fn places_in_the_old_text() {
        let old = "a e\u{301}q\u{302}한\u{1112}\u{1161}\u{11ab}z";
        let (new, origin) = text(old);
        assert_eq!(new, "a éq\u{302}한한z");
        for (find, want) in [
            ("é", "e\u{301}"),
            ("a é", "a e\u{301}"),
            ("q", "q\u{302}"),
            ("한한", "한\u{1112}\u{1161}\u{11ab}"),
            ("한z", "\u{1112}\u{1161}\u{11ab}z"),
            ("z", "z"),
        ] {
            let a = new.find(find).unwrap();
            let (a, b) = (origin.of(a, false), origin.of(a + find.len(), true));
            assert_eq!(&old[a..b], want, "{find}");
        }
        assert_eq!(origin.of(new.len(), true), old.len());
        let (plain, same) = text("한 → x");
        assert!(matches!(plain, Cow::Borrowed(_)));
        assert_eq!(same.of(5, true), 5);
    }

    #[test]
    fn patterns_keep_their_meaning() {
        for (from, cells, lines) in [
            ("e\u{301}+", "é+", "é+"),
            ("[e\u{301}a]", "[éa]", "[éa]"),
            ("\\e\u{301}", "\\e\u{301}", "\\e\u{301}"),
            ("\\\\e\u{301}", "\\\\é", "\\\\é"),
            (".\u{301}", ".\u{301}", ".\u{301}"),
            ("q\u{302}?", "q?", "q\u{302}?"),
            ("[q\u{302}]", "[q\u{302}]", "[q\u{302}]"),
            ("ที่", "ท", "ที่"),
            ("(?i)x|한\\d", "(?i)x|한\\d", "(?i)x|한\\d"),
        ] {
            assert_eq!(pattern(from, true), cells, "{from:?}");
            assert_eq!(pattern(from, false), lines, "{from:?}");
        }
    }
}
