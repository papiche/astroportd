//! **Schémas** des articles : un bloc ```` ```mermaid ```` de type `flowchart` (ou `graph`) dessiné par la station en **SVG
//! statique**. Aucun script ni police à charger : la page du blog garde sa politique « rien ne s'exécute », et le schéma se lit
//! pareil sur toutes les stations, dans l'aperçu de l'éditeur comme dans le flux RSS.
//!
//! Couvert : sens `TD`/`TB`, `BT`, `LR`, `RL` ; formes `[rect]`, `(arrondi)`, `([stade])`, `[[sous-programme]]`, `[(base)]`,
//! `((cercle))`, `{losange}`, `{{hexagone}}`, `>drapeau]`, `[/parallélogramme/]` ; liens `-->`, `---`, `-.->`, `==>`, `<-->`,
//! `--o`, `--x`, avec texte (`-->|oui|` ou `-- oui -->`), en chaîne (`A --> B --> C`) et groupés (`A & B --> C`) ; `subgraph`
//! (cadre titré autour de ses nœuds). Ignoré : `classDef`, `class`, `style`, `linkStyle`, et `click` (jamais de lien ni de script
//! venu du texte). Un autre type de schéma (`sequenceDiagram`…) reste montré comme du code.
//!
//! Mise en page en couches (rang = plus long chemin depuis les sources, ordre dans le rang par barycentres) ; entrée bornée
//! ([`MAX_LEN`], [`MAX_NODES`], [`MAX_EDGES`]) : un schéma hostile ne fait ni boucler ni enfler la page.

use std::collections::HashMap;
use std::fmt::Write as _;

/// Taille au plus du texte d'un schéma (octets).
pub const MAX_LEN: usize = 16 * 1024;
/// Nœuds au plus.
pub const MAX_NODES: usize = 150;
/// Liens au plus.
pub const MAX_EDGES: usize = 300;
const MAX_LABEL: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Dir {
    Down,
    Up,
    Right,
    Left,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Shape {
    Rect,
    Round,
    Stadium,
    Sub,
    Db,
    Circle,
    Diamond,
    Hex,
    Flag,
    Para,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Line {
    Solid,
    Dotted,
    Thick,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Head {
    None,
    Arrow,
    Circle,
    Cross,
}

#[derive(Debug, Clone)]
struct Node {
    id: String,
    label: String,
    shape: Shape,
    group: Option<usize>,
}

#[derive(Debug, Clone)]
struct Edge {
    from: usize,
    to: usize,
    label: String,
    line: Line,
    start: Head,
    end: Head,
}

#[derive(Debug, Default)]
struct Graph {
    nodes: Vec<Node>,
    index: HashMap<String, usize>,
    edges: Vec<Edge>,
    groups: Vec<String>,
}

/// Texte d'un bloc `mermaid` → SVG. `None` : type de schéma non pris en charge, texte illisible ou trop grand (montré comme code).
/// `n` : numéro du schéma dans la page (identifiants uniques des pointes de flèche).
pub fn to_svg(src: &str, n: usize) -> Option<String> {
    if src.len() > MAX_LEN {
        return None;
    }
    let (dir, g) = parse(src)?;
    if g.nodes.is_empty() {
        return None;
    }
    Some(render(&g, dir, n))
}

fn parse(src: &str) -> Option<(Dir, Graph)> {
    let mut lines = src.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with("%%"));
    let first = lines.next()?;
    let mut head = first.split_whitespace();
    if !matches!(head.next()?, "flowchart" | "graph" | "flowchart-elk") {
        return None;
    }
    let dir = match head.next().unwrap_or("TD").trim_end_matches(';') {
        "BT" => Dir::Up,
        "LR" => Dir::Right,
        "RL" => Dir::Left,
        _ => Dir::Down,
    };
    let mut g = Graph::default();
    let mut stack: Vec<usize> = Vec::new();
    for raw in lines {
        for stmt in split_statements(raw) {
            let stmt = stmt.trim();
            if stmt.is_empty() {
                continue;
            }
            let word = stmt.split_whitespace().next().unwrap_or("");
            match word {
                "subgraph" => {
                    let rest = stmt["subgraph".len()..].trim();
                    let title = match (rest.find('['), rest.rfind(']')) {
                        (Some(a), Some(b)) if b > a => unquote(&rest[a + 1..b]),
                        _ => unquote(rest),
                    };
                    if g.groups.len() < 40 {
                        g.groups.push(clip(&title));
                        stack.push(g.groups.len() - 1);
                    }
                    continue;
                }
                "end" => {
                    stack.pop();
                    continue;
                }
                "classDef" | "class" | "style" | "linkStyle" | "click" | "direction" | "accTitle" | "accDescr" => continue,
                _ => {}
            }
            statement(&mut g, stmt, stack.last().copied())?;
        }
    }
    Some((dir, g))
}

/// Un `;` hors guillemets et hors texte de nœud sépare deux instructions.
fn split_statements(line: &str) -> Vec<&str> {
    let (mut out, mut start, mut depth, mut quoted) = (Vec::new(), 0, 0i32, false);
    for (i, c) in line.char_indices() {
        match c {
            '"' => quoted = !quoted,
            '[' | '(' | '{' if !quoted => depth += 1,
            ']' | ')' | '}' if !quoted => depth -= 1,
            ';' if !quoted && depth <= 0 => {
                out.push(&line[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&line[start..]);
    out
}

fn unquote(s: &str) -> String {
    let s = s.trim();
    let s = s.strip_prefix('"').and_then(|x| x.strip_suffix('"')).unwrap_or(s);
    s.replace("<br>", "\n").replace("<br/>", "\n").replace("<br />", "\n")
}

fn clip(s: &str) -> String {
    s.chars().take(MAX_LABEL).collect()
}

/// `A & B --> C -- texte --> D` : groupes de nœuds reliés par des liens.
fn statement(g: &mut Graph, s: &str, group: Option<usize>) -> Option<()> {
    let c: Vec<char> = s.chars().collect();
    let mut i = 0;
    let mut prev: Vec<usize> = Vec::new();
    let mut pending: Option<(String, Line, Head, Head)> = None;
    let mut guard = 0;
    while i < c.len() {
        guard += 1;
        if guard > 2000 {
            return None;
        }
        skip_ws(&c, &mut i);
        // Un groupe de nœuds séparés par `&`.
        let mut cur = Vec::new();
        loop {
            skip_ws(&c, &mut i);
            let Some(id) = node(g, &c, &mut i, group)? else { break };
            cur.push(id);
            skip_ws(&c, &mut i);
            if c.get(i) == Some(&'&') {
                i += 1;
                continue;
            }
            break;
        }
        if cur.is_empty() {
            // Rien de lisible ici : on abandonne la fin de l'instruction plutôt que de boucler.
            return Some(());
        }
        if let Some((label, line, start, end)) = pending.take() {
            for &a in &prev {
                for &b in &cur {
                    if g.edges.len() >= MAX_EDGES {
                        return None;
                    }
                    g.edges.push(Edge { from: a, to: b, label: label.clone(), line, start, end });
                }
            }
        }
        prev = cur;
        skip_ws(&c, &mut i);
        if i >= c.len() {
            break;
        }
        match link(&c, &mut i) {
            Some(l) => pending = Some(l),
            None => break,
        }
    }
    Some(())
}

fn skip_ws(c: &[char], i: &mut usize) {
    while *i < c.len() && c[*i].is_whitespace() {
        *i += 1;
    }
}

fn is_id_char(ch: char) -> bool {
    ch.is_alphanumeric() || matches!(ch, '_' | '-' | '.' | '$' | '/' | '\'')
}

/// Un nœud `id` suivi éventuellement de sa forme et de son texte ; rend son numéro. `Ok(None)` (ici `Some(None)`) : pas de nœud.
fn node(g: &mut Graph, c: &[char], i: &mut usize, group: Option<usize>) -> Option<Option<usize>> {
    let st = *i;
    while *i < c.len() && is_id_char(c[*i]) {
        // `-` n'appartient à l'identifiant que s'il n'ouvre pas un lien (`A-->B`, `A---B`, `A-.->B`).
        if c[*i] == '-' && matches!(c.get(*i + 1), Some('-' | '.' | '>')) {
            break;
        }
        if c[*i] == '.' && matches!(c.get(*i + 1), Some('-')) {
            break;
        }
        *i += 1;
    }
    if *i == st {
        return Some(None);
    }
    let id: String = c[st..*i].iter().collect();
    let shaped = shape(c, i);
    // `:::classe` : ignorée.
    if c.get(*i) == Some(&':') && c.get(*i + 1) == Some(&':') && c.get(*i + 2) == Some(&':') {
        *i += 3;
        while *i < c.len() && is_id_char(c[*i]) {
            *i += 1;
        }
    }
    let n = match g.index.get(&id) {
        Some(&n) => n,
        None => {
            if g.nodes.len() >= MAX_NODES {
                return None;
            }
            g.nodes.push(Node { id: id.clone(), label: id.clone(), shape: Shape::Rect, group });
            g.index.insert(id, g.nodes.len() - 1);
            g.nodes.len() - 1
        }
    };
    if let Some((label, sh)) = shaped {
        g.nodes[n].label = clip(&label);
        g.nodes[n].shape = sh;
        if g.nodes[n].group.is_none() {
            g.nodes[n].group = group;
        }
    }
    Some(Some(n))
}

/// Forme et texte qui suivent un identifiant.
fn shape(c: &[char], i: &mut usize) -> Option<(String, Shape)> {
    let rest: String = c[*i..c.len().min(*i + 3)].iter().collect();
    let pairs: [(&str, &str, Shape); 11] = [
        ("([", "])", Shape::Stadium),
        ("[[", "]]", Shape::Sub),
        ("[(", ")]", Shape::Db),
        ("((", "))", Shape::Circle),
        ("{{", "}}", Shape::Hex),
        ("[/", "/]", Shape::Para),
        ("[\\", "\\]", Shape::Para),
        ("[", "]", Shape::Rect),
        ("(", ")", Shape::Round),
        ("{", "}", Shape::Diamond),
        (">", "]", Shape::Flag),
    ];
    for (open, close, sh) in pairs {
        if rest.starts_with(open) {
            let from = *i + open.chars().count();
            let tail: String = c[from..].iter().collect();
            // Texte entre guillemets : la fermeture se cherche après eux.
            let skip = if tail.trim_start().starts_with('"') { tail.find('"').and_then(|q| tail[q + 1..].find('"').map(|e| q + e + 2)).unwrap_or(0) } else { 0 };
            let end = tail[skip..].find(close).map(|e| e + skip)?;
            let label = unquote(&tail[..end]);
            *i = from + tail[..end].chars().count() + close.chars().count();
            return Some((label, sh));
        }
    }
    None
}

/// Un lien à la position `i` : texte, trait, pointes de départ et d'arrivée.
fn link(c: &[char], i: &mut usize) -> Option<(String, Line, Head, Head)> {
    let op_char = |ch: char| matches!(ch, '-' | '=' | '.' | '<' | '>' | 'o' | 'x');
    let run = |i: &mut usize| -> String {
        let st = *i;
        while *i < c.len() && op_char(c[*i]) {
            // `o` et `x` ne sont une pointe qu'à la fin d'un trait d'au moins deux signes (`--o`, `==x`) ; jamais en tête.
            if matches!(c[*i], 'o' | 'x') {
                if *i - st >= 2 && matches!(c[*i - 1], '-' | '=') {
                    *i += 1;
                }
                break;
            }
            *i += 1;
        }
        c[st..*i].iter().collect()
    };
    let first = run(i);
    if first.len() < 2 || !first.contains(['-', '=']) {
        return None;
    }
    let ends_open = matches!(first.as_str(), "--" | "==" | "-." | "<--" | "<==" | "<-.");
    let (mut label, op) = if ends_open {
        // `-- texte -->` : le texte court jusqu'au trait qui ferme.
        let st = *i;
        let mut j = *i;
        let mut found = None;
        while j + 1 < c.len() {
            if matches!((c[j], c[j + 1]), ('-', '-') | ('=', '=') | ('.', '-')) {
                let mut k = j;
                let closing = run(&mut k);
                if closing.len() >= 2 && (closing.ends_with(['>', '-', '=', 'o', 'x'])) {
                    found = Some((j, k, closing));
                    break;
                }
            }
            j += 1;
        }
        let (j, k, closing) = found?;
        *i = k;
        (c[st..j].iter().collect::<String>().trim().to_owned(), format!("{first}{closing}"))
    } else {
        (String::new(), first)
    };
    skip_ws(c, i);
    if c.get(*i) == Some(&'|') {
        let st = *i + 1;
        let end = c[st..].iter().position(|&ch| ch == '|')?;
        label = unquote(&c[st..st + end].iter().collect::<String>());
        *i = st + end + 1;
    }
    let line = if op.contains('=') {
        Line::Thick
    } else if op.contains('.') {
        Line::Dotted
    } else {
        Line::Solid
    };
    let tip = |ch: Option<char>| match ch {
        Some('>' | '<') => Head::Arrow,
        Some('o') => Head::Circle,
        Some('x') => Head::Cross,
        _ => Head::None,
    };
    Some((clip(&label), line, tip(op.chars().next().filter(|&ch| ch == '<')), tip(op.chars().last())))
}

// ── Mise en page ──

const FONT: f64 = 14.0;
const LINE_H: f64 = 18.0;
const PAD_X: f64 = 14.0;
const PAD_Y: f64 = 9.0;
const GAP_RANK: f64 = 56.0;
const GAP_NODE: f64 = 28.0;
const WRAP: usize = 26;

/// Largeur estimée d'un texte (pas de police à mesurer côté serveur) : moyenne d'une police sans empattement.
fn text_w(s: &str) -> f64 {
    s.chars().map(|ch| if ch.is_ascii_uppercase() || ch == 'm' || ch == 'w' { 0.72 } else if ch.is_ascii() { 0.55 } else if ch.len_utf8() >= 3 { 1.0 } else { 0.6 }).sum::<f64>() * FONT
}

/// Lignes d'un texte : coupé aux `\n` puis aux espaces, au-delà de [`WRAP`] caractères.
fn wrap(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    for para in s.split('\n') {
        let mut cur = String::new();
        for w in para.split_whitespace() {
            if !cur.is_empty() && cur.chars().count() + 1 + w.chars().count() > WRAP {
                out.push(std::mem::take(&mut cur));
            }
            if !cur.is_empty() {
                cur.push(' ');
            }
            cur.push_str(w);
        }
        out.push(cur);
    }
    if out.len() > 8 {
        out.truncate(8);
        if let Some(l) = out.last_mut() {
            l.push('…');
        }
    }
    out
}

struct Placed {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    lines: Vec<String>,
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Rangs : plus long chemin depuis les sources, les liens qui remontent (cycles) ignorés.
fn ranks(g: &Graph) -> (Vec<usize>, Vec<bool>) {
    let n = g.nodes.len();
    // Liens arrière : un parcours en profondeur dans l'ordre d'apparition.
    let mut back = vec![false; g.edges.len()];
    let mut out: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (k, e) in g.edges.iter().enumerate() {
        out[e.from].push(k);
    }
    let mut state = vec![0u8; n];
    for s in 0..n {
        if state[s] != 0 {
            continue;
        }
        let mut stack = vec![(s, 0usize)];
        state[s] = 1;
        while let Some(&mut (v, ref mut k)) = stack.last_mut() {
            if *k < out[v].len() {
                let e = out[v][*k];
                *k += 1;
                let w = g.edges[e].to;
                match state[w] {
                    0 => {
                        state[w] = 1;
                        stack.push((w, 0));
                    }
                    1 => back[e] = true,
                    _ => {}
                }
            } else {
                state[v] = 2;
                stack.pop();
            }
        }
    }
    let mut indeg = vec![0usize; n];
    for (k, e) in g.edges.iter().enumerate() {
        if !back[k] && e.from != e.to {
            indeg[e.to] += 1;
        }
    }
    let mut rank = vec![0usize; n];
    let mut queue: std::collections::VecDeque<usize> = (0..n).filter(|&v| indeg[v] == 0).collect();
    while let Some(v) = queue.pop_front() {
        for &k in &out[v] {
            let e = &g.edges[k];
            if back[k] || e.from == e.to {
                continue;
            }
            rank[e.to] = rank[e.to].max(rank[v] + 1);
            indeg[e.to] -= 1;
            if indeg[e.to] == 0 {
                queue.push_back(e.to);
            }
        }
    }
    (rank, back)
}

fn render(g: &Graph, dir: Dir, n: usize) -> String {
    let (rank, back) = ranks(g);
    let layers_n = rank.iter().max().map_or(1, |m| m + 1);
    let mut layers: Vec<Vec<usize>> = vec![Vec::new(); layers_n];
    for (v, &r) in rank.iter().enumerate() {
        layers[r].push(v);
    }
    // Ordre dans chaque rang : barycentre des voisins du rang d'à côté, quelques passes dans les deux sens.
    let mut pos = vec![0.0f64; g.nodes.len()];
    let set_pos = |layers: &Vec<Vec<usize>>, pos: &mut Vec<f64>| {
        for l in layers {
            for (k, &v) in l.iter().enumerate() {
                pos[v] = k as f64;
            }
        }
    };
    set_pos(&layers, &mut pos);
    for pass in 0..6 {
        let down = pass % 2 == 0;
        let order: Vec<usize> = if down { (1..layers_n).collect() } else { (0..layers_n.saturating_sub(1)).rev().collect() };
        for r in order {
            let mut keyed: Vec<(f64, usize)> = layers[r]
                .iter()
                .map(|&v| {
                    let nb: Vec<f64> = g.edges.iter().filter_map(|e| if down && e.to == v && rank[e.from] + 1 == r { Some(pos[e.from]) } else if !down && e.from == v && rank[e.to] == r + 1 { Some(pos[e.to]) } else { None }).collect();
                    let key = if nb.is_empty() { pos[v] } else { nb.iter().sum::<f64>() / nb.len() as f64 };
                    (key, v)
                })
                .collect();
            keyed.sort_by(|a, b| a.0.total_cmp(&b.0));
            layers[r] = keyed.into_iter().map(|(_, v)| v).collect();
            set_pos(&layers, &mut pos);
        }
    }
    let horizontal = matches!(dir, Dir::Right | Dir::Left);
    // Taille de chaque nœud.
    let mut placed: Vec<Placed> = g
        .nodes
        .iter()
        .map(|nd| {
            let lines = wrap(&nd.label);
            let tw = lines.iter().map(|l| text_w(l)).fold(0.0, f64::max);
            let th = lines.len() as f64 * LINE_H;
            let (mut w, mut h) = ((tw + 2.0 * PAD_X).max(48.0), th + 2.0 * PAD_Y);
            match nd.shape {
                Shape::Diamond => {
                    w = w * 1.5 + 8.0;
                    h = h * 1.5 + 8.0;
                }
                Shape::Circle => {
                    let d = w.max(h);
                    w = d;
                    h = d;
                }
                Shape::Hex | Shape::Para | Shape::Flag => w += 24.0,
                Shape::Stadium => w += h * 0.5,
                Shape::Db => h += 12.0,
                _ => {}
            }
            Placed { x: 0.0, y: 0.0, w, h, lines }
        })
        .collect();
    // Épaisseur de chaque rang (dans le sens du flux) et longueur de chaque rang (en travers).
    let thick: Vec<f64> = layers.iter().map(|l| l.iter().map(|&v| if horizontal { placed[v].w } else { placed[v].h }).fold(0.0, f64::max)).collect();
    let span = |l: &Vec<usize>| -> f64 { l.iter().map(|&v| if horizontal { placed[v].h } else { placed[v].w }).sum::<f64>() + GAP_NODE * (l.len().saturating_sub(1)) as f64 };
    let spans: Vec<f64> = layers.iter().map(span).collect();
    let widest = spans.iter().copied().fold(0.0, f64::max);
    let margin = 16.0 + if g.groups.is_empty() { 0.0 } else { 14.0 };
    let mut along = margin;
    for (r, l) in layers.iter().enumerate() {
        let mut across = margin + (widest - spans[r]) / 2.0;
        for &v in l {
            let p = &mut placed[v];
            let (a, b) = if horizontal { (p.h, p.w) } else { (p.w, p.h) };
            let center_along = along + thick[r] / 2.0;
            let center_across = across + a / 2.0;
            if horizontal {
                p.x = center_along - b / 2.0;
                p.y = center_across - a / 2.0;
            } else {
                p.x = center_across - a / 2.0;
                p.y = center_along - b / 2.0;
            }
            across += a + GAP_NODE;
        }
        // Place pour le texte des liens qui partent de ce rang : sa hauteur en colonne, sa largeur en ligne.
        let label = g.edges.iter().filter(|e| !e.label.is_empty() && rank[e.from] == r && rank[e.to] > r).map(|e| if horizontal { wrap(&e.label).iter().map(|l| text_w(l)).fold(0.0, f64::max) * 0.86 + 30.0 } else { wrap(&e.label).len() as f64 * 15.0 + 6.0 }).fold(0.0, f64::max);
        along += thick[r] + GAP_RANK + if horizontal { (label - GAP_RANK).max(0.0) } else { label.min(40.0) };
    }
    let total_along = along - GAP_RANK + margin;
    let total_across = widest + 2.0 * margin;
    let (mut width, mut height) = if horizontal { (total_along, total_across) } else { (total_across, total_along) };
    // Sens inversés : miroir.
    for p in &mut placed {
        match dir {
            Dir::Up => p.y = height - p.y - p.h,
            Dir::Left => p.x = width - p.x - p.w,
            _ => {}
        }
    }
    // Place pour les liens qui remontent (ils font le tour par le côté).
    if back.iter().any(|&b| b) {
        if horizontal {
            height += 46.0;
        } else {
            width += 46.0;
        }
    }
    width = width.max(80.0);
    height = height.max(40.0);

    let mut s = String::new();
    let _ = write!(
        s,
        "<svg class=\"mmd{wide}\" xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {w:.0} {h:.0}\" width=\"{w:.0}\" role=\"img\" aria-label=\"Schéma\" font-family=\"system-ui, sans-serif\" font-size=\"{FONT}\" fill=\"none\" stroke=\"currentColor\">",
        w = width,
        h = height,
        // Un schéma large garde une taille lisible sur téléphone (il défile alors de côté) au lieu d'être réduit à l'illisible.
        wide = if width > 520.0 { " mmd-wide" } else { "" }
    );
    let _ = write!(
        s,
        "<defs><marker id=\"mmd{n}a\" viewBox=\"0 0 10 10\" refX=\"9\" refY=\"5\" markerWidth=\"8\" markerHeight=\"8\" orient=\"auto-start-reverse\"><path d=\"M0 0L10 5L0 10z\" fill=\"currentColor\" stroke=\"none\"/></marker><marker id=\"mmd{n}o\" viewBox=\"0 0 10 10\" refX=\"5\" refY=\"5\" markerWidth=\"7\" markerHeight=\"7\"><circle cx=\"5\" cy=\"5\" r=\"4\" fill=\"currentColor\" stroke=\"none\"/></marker><marker id=\"mmd{n}x\" viewBox=\"0 0 10 10\" refX=\"5\" refY=\"5\" markerWidth=\"8\" markerHeight=\"8\"><path d=\"M1 1L9 9M9 1L1 9\" stroke=\"currentColor\" stroke-width=\"2\"/></marker></defs>"
    );
    // Cadres des sous-graphes.
    for (k, title) in g.groups.iter().enumerate() {
        let members: Vec<&Placed> = g.nodes.iter().zip(&placed).filter(|(nd, _)| nd.group == Some(k)).map(|(_, p)| p).collect();
        if members.is_empty() {
            continue;
        }
        let x0 = members.iter().map(|p| p.x).fold(f64::MAX, f64::min) - 12.0;
        let y0 = members.iter().map(|p| p.y).fold(f64::MAX, f64::min) - 26.0;
        let x1 = members.iter().map(|p| p.x + p.w).fold(f64::MIN, f64::max) + 12.0;
        let y1 = members.iter().map(|p| p.y + p.h).fold(f64::MIN, f64::max) + 12.0;
        let _ = write!(
            s,
            "<g class=\"mmd-group\"><rect x=\"{x0:.1}\" y=\"{y0:.1}\" width=\"{:.1}\" height=\"{:.1}\" rx=\"8\" fill=\"currentColor\" fill-opacity=\"0.03\" stroke-opacity=\"0.35\" stroke-dasharray=\"4 3\"/><text x=\"{:.1}\" y=\"{:.1}\" fill=\"currentColor\" stroke=\"none\" font-size=\"12\" font-weight=\"600\" opacity=\"0.75\">{}</text></g>",
            x1 - x0,
            y1 - y0,
            x0 + 8.0,
            y0 + 16.0,
            esc(title)
        );
    }
    // Liens (sous les nœuds).
    for (k, e) in g.edges.iter().enumerate() {
        let (a, b) = (&placed[e.from], &placed[e.to]);
        let dash = match e.line {
            Line::Dotted => " stroke-dasharray=\"3 4\"",
            _ => "",
        };
        let width = if e.line == Line::Thick { 2.6 } else { 1.4 };
        let mark = |h: Head, side: &str| match h {
            Head::Arrow => format!(" marker-{side}=\"url(#mmd{n}a)\""),
            Head::Circle => format!(" marker-{side}=\"url(#mmd{n}o)\""),
            Head::Cross => format!(" marker-{side}=\"url(#mmd{n}x)\""),
            Head::None => String::new(),
        };
        let marks = format!("{}{}", mark(e.start, "start"), mark(e.end, "end"));
        let (ca, cb) = ((a.x + a.w / 2.0, a.y + a.h / 2.0), (b.x + b.w / 2.0, b.y + b.h / 2.0));
        let (d, mid) = if e.from == e.to {
            // Boucle sur soi-même : un arc à droite du nœud.
            let (x, y) = (a.x + a.w, a.y + a.h / 2.0);
            (format!("M{:.1} {:.1}C{:.1} {:.1} {:.1} {:.1} {:.1} {:.1}", x, y - 8.0, x + 36.0, y - 24.0, x + 36.0, y + 24.0, x, y + 8.0), (x + 30.0, y))
        } else {
            if back[k] {
                // Lien qui remonte : il part du côté des nœuds (dessous en ligne, à droite en colonne) et fait le tour, sans croiser les
                // autres liens ni leurs textes.
                let off = 34.0 + 12.0 * (k % 3) as f64;
                let (p0, p1) = if horizontal { ((ca.0, a.y + a.h + 2.0), (cb.0, b.y + b.h + 2.0)) } else { ((a.x + a.w + 2.0, ca.1), (b.x + b.w + 2.0, cb.1)) };
                let (cx0, cy0, cx1, cy1) = if horizontal { (p0.0, p0.1 + off, p1.0, p1.1 + off) } else { (p0.0 + off, p0.1, p1.0 + off, p1.1) };
                (format!("M{:.1} {:.1}C{cx0:.1} {cy0:.1} {cx1:.1} {cy1:.1} {:.1} {:.1}", p0.0, p0.1, p1.0, p1.1), ((p0.0 + p1.0) / 2.0 + if horizontal { 0.0 } else { off * 0.75 }, (p0.1 + p1.1) / 2.0 + if horizontal { off * 0.75 } else { 0.0 }))
            } else {
                let (p0, p1) = (border(a, cb), border(b, ca));
                (format!("M{:.1} {:.1}L{:.1} {:.1}", p0.0, p0.1, p1.0, p1.1), ((p0.0 + p1.0) / 2.0, (p0.1 + p1.1) / 2.0))
            }
        };
        let _ = write!(s, "<path class=\"mmd-edge\" d=\"{d}\" stroke-width=\"{width}\"{dash}{marks}/>");
        if !e.label.is_empty() {
            let lines = wrap(&e.label);
            let w = lines.iter().map(|l| text_w(l)).fold(0.0, f64::max) * 0.86 + 10.0;
            let h = lines.len() as f64 * 15.0 + 4.0;
            let _ = write!(s, "<rect class=\"mmd-label-bg\" x=\"{:.1}\" y=\"{:.1}\" width=\"{w:.1}\" height=\"{h:.1}\" rx=\"4\" fill=\"Canvas\" stroke=\"none\"/>", mid.0 - w / 2.0, mid.1 - h / 2.0);
            text(&mut s, &lines, mid.0, mid.1, 12.0, 15.0);
        }
    }
    // Nœuds.
    for (nd, p) in g.nodes.iter().zip(&placed) {
        let (x, y, w, h) = (p.x, p.y, p.w, p.h);
        let fill = "fill=\"currentColor\" fill-opacity=\"0.07\" stroke-width=\"1.4\"";
        let _ = write!(s, "<g class=\"mmd-node\" data-id=\"{}\">", esc(&nd.id));
        let _ = match nd.shape {
            Shape::Rect | Shape::Sub => write!(s, "<rect x=\"{x:.1}\" y=\"{y:.1}\" width=\"{w:.1}\" height=\"{h:.1}\" rx=\"3\" {fill}/>"),
            Shape::Round => write!(s, "<rect x=\"{x:.1}\" y=\"{y:.1}\" width=\"{w:.1}\" height=\"{h:.1}\" rx=\"10\" {fill}/>"),
            Shape::Stadium => write!(s, "<rect x=\"{x:.1}\" y=\"{y:.1}\" width=\"{w:.1}\" height=\"{h:.1}\" rx=\"{:.1}\" {fill}/>", h / 2.0),
            Shape::Circle => write!(s, "<circle cx=\"{:.1}\" cy=\"{:.1}\" r=\"{:.1}\" {fill}/>", x + w / 2.0, y + h / 2.0, w / 2.0),
            Shape::Diamond => write!(s, "<path d=\"M{:.1} {y:.1}L{:.1} {:.1}L{:.1} {:.1}L{x:.1} {:.1}z\" {fill}/>", x + w / 2.0, x + w, y + h / 2.0, x + w / 2.0, y + h, y + h / 2.0),
            Shape::Hex => write!(s, "<path d=\"M{:.1} {y:.1}H{:.1}L{:.1} {:.1}L{:.1} {:.1}H{:.1}L{x:.1} {:.1}z\" {fill}/>", x + 12.0, x + w - 12.0, x + w, y + h / 2.0, x + w - 12.0, y + h, x + 12.0, y + h / 2.0),
            Shape::Para => write!(s, "<path d=\"M{:.1} {y:.1}H{:.1}L{:.1} {:.1}H{x:.1}z\" {fill}/>", x + 12.0, x + w, x + w - 12.0, y + h),
            Shape::Flag => write!(s, "<path d=\"M{x:.1} {y:.1}H{:.1}V{:.1}H{x:.1}L{:.1} {:.1}z\" {fill}/>", x + w, y + h, x + 12.0, y + h / 2.0),
            Shape::Db => write!(
                s,
                "<path d=\"M{x:.1} {:.1}V{:.1}A{:.1} 6 0 0 0 {:.1} {:.1}V{:.1}\" {fill}/><ellipse cx=\"{:.1}\" cy=\"{:.1}\" rx=\"{:.1}\" ry=\"6\" {fill}/>",
                y + 6.0,
                y + h - 6.0,
                w / 2.0,
                x + w,
                y + h - 6.0,
                y + 6.0,
                x + w / 2.0,
                y + 6.0,
                w / 2.0
            ),
        };
        if nd.shape == Shape::Sub {
            let _ = write!(s, "<path d=\"M{:.1} {y:.1}V{:.1}M{:.1} {y:.1}V{:.1}\" stroke-width=\"1.2\"/>", x + 7.0, y + h, x + w - 7.0, y + h);
        }
        text(&mut s, &p.lines, x + w / 2.0, y + h / 2.0 + if nd.shape == Shape::Db { 4.0 } else { 0.0 }, FONT, LINE_H);
        s.push_str("</g>");
    }
    s.push_str("</svg>");
    s
}

/// Texte centré en (`cx`, `cy`), sur plusieurs lignes.
fn text(s: &mut String, lines: &[String], cx: f64, cy: f64, size: f64, lh: f64) {
    let top = cy - (lines.len() as f64 - 1.0) * lh / 2.0;
    let _ = write!(s, "<text text-anchor=\"middle\" dominant-baseline=\"central\" fill=\"currentColor\" stroke=\"none\" font-size=\"{size}\">");
    for (k, l) in lines.iter().enumerate() {
        let _ = write!(s, "<tspan x=\"{cx:.1}\" y=\"{:.1}\">{}</tspan>", top + k as f64 * lh, esc(l));
    }
    s.push_str("</text>");
}

/// Point du bord du nœud `p` sur la droite qui va de son centre vers `to`.
fn border(p: &Placed, to: (f64, f64)) -> (f64, f64) {
    let (cx, cy) = (p.x + p.w / 2.0, p.y + p.h / 2.0);
    let (dx, dy) = (to.0 - cx, to.1 - cy);
    if dx.abs() < 1e-6 && dy.abs() < 1e-6 {
        return (cx, cy);
    }
    let (hw, hh) = (p.w / 2.0 + 2.0, p.h / 2.0 + 2.0);
    let t = (hw / dx.abs().max(1e-9)).min(hh / dy.abs().max(1e-9));
    (cx + dx * t, cy + dy * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_flowchart_becomes_a_static_svg() {
        let svg = to_svg("flowchart TD\n  A[Rencontre par QR] --> B{Même station ?}\n  B -- oui --> C[Dossier Ensemble]\n  B -->|non| D([Gardiens])\n  C & D --> E((Photo))\n  E -.-> A", 0).unwrap();
        assert!(svg.starts_with("<svg class=\"mmd\""), "{svg}");
        for label in ["Rencontre par QR", "Même station ?", "Dossier Ensemble", "Gardiens", "Photo", ">oui<", ">non<"] {
            assert!(svg.contains(label), "{label} : {svg}");
        }
        assert_eq!(svg.matches("class=\"mmd-node\"").count(), 5);
        assert_eq!(svg.matches("class=\"mmd-edge\"").count(), 6, "C & D --> E fait deux liens");
        assert!(svg.contains("stroke-dasharray=\"3 4\""), "le lien pointillé");
        assert!(svg.contains("<circle") && svg.contains("<path d=\"M"), "cercle et losange");
        // Rien d'exécutable, aucun style en ligne (l'interface interdit les styles en ligne).
        assert!(!svg.contains("<script") && !svg.contains(" on") && !svg.contains("style=") && !svg.contains("href"), "{svg}");
    }

    #[test]
    fn links_texts_and_directions() {
        let (dir, g) = parse("graph LR\nA-->B\nB---C\nC==>D\nD<-->E\nE--oF\nF--xG\nG-- un texte -->H\nH == épais ==> I\nI -. pointillé .-> J").unwrap();
        assert_eq!(dir, Dir::Right);
        assert_eq!(g.nodes.len(), 10);
        let e = |k: usize| &g.edges[k];
        assert_eq!((e(0).end, e(1).end, e(2).line, e(3).start, e(3).end), (Head::Arrow, Head::None, Line::Thick, Head::Arrow, Head::Arrow));
        assert_eq!((e(4).end, e(5).end), (Head::Circle, Head::Cross));
        assert_eq!((e(6).label.as_str(), e(7).label.as_str(), e(7).line, e(8).label.as_str(), e(8).line), ("un texte", "épais", Line::Thick, "pointillé", Line::Dotted));
        let (_, g) = parse("flowchart TB\n  subgraph s1 [Station A]\n    a1[\"Texte (avec) parenthèses\"] --> a2\n  end\n  a2 --> b1; b1 --> a1\n  click a1 \"javascript:alert(1)\"\n  classDef x fill:#f00\n  style a1 fill:#f00").unwrap();
        assert_eq!((g.nodes[0].label.as_str(), g.nodes[0].group, g.nodes[2].group), ("Texte (avec) parenthèses", Some(0), None));
        assert_eq!(g.edges.len(), 3, "le cycle est gardé ; click, classDef et style ignorés");
        let svg = to_svg("flowchart BT\nA-->B\nB-->A\nA-->A", 3).unwrap();
        assert!(svg.contains("mmd3a") && svg.contains("C"), "cycle et boucle dessinés en courbes : {svg}");
    }

    #[test]
    fn other_diagrams_and_hostile_input_fall_back_to_code() {
        assert!(to_svg("sequenceDiagram\nAlice->>Bob: Salut", 0).is_none());
        assert!(to_svg("", 0).is_none());
        assert!(to_svg(&format!("graph TD\n{}", "A-->B\n".repeat(4000)), 0).is_none(), "trop long");
        let many: String = (0..400).map(|k| format!("n{k}-->n{}\n", k + 1)).collect();
        assert!(to_svg(&format!("graph TD\n{many}"), 0).is_none(), "trop de nœuds");
        let svg = to_svg("graph TD\nA[\"<script>alert(1)</script>\"] --> B[<img src=x onerror=alert(1)>]", 0).unwrap();
        assert!(!svg.contains("<script") && !svg.contains("<img"), "{svg}");
        // Rien d'inachevé ne fait paniquer ni boucler.
        for s in ["graph TD\nA[", "graph TD\nA -- texte", "graph TD\n-->", "graph TD\nA-->|x", "graph TD\n&&&", "graph TD\nA{{", "graph TD\n(((", "graph\nA-->B-->"] {
            let _ = to_svg(s, 0);
        }
    }
}
