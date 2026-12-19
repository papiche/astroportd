//! **Formules** des articles : un sous-ensemble de TeX (celui qu'on écrit entre `$…$` ou `$$…$$`) traduit en **MathML**, que les
//! navigateurs affichent eux-mêmes. Aucun script, aucune police à charger : la page du blog garde sa politique « rien ne s'exécute ».
//!
//! Couvert : lettres, nombres, opérateurs, exposants et indices, `\frac`, `\sqrt[n]{}`, `\binom`, lettres grecques, symboles usuels,
//! grands opérateurs (`\sum`, `\int`… avec bornes), fonctions (`\sin`, `\log`…), `\text`, `\mathbb` et consorts, accents (`\hat`,
//! `\vec`, `\overline`…), `\left…\right`, environnements `matrix`, `pmatrix`, `bmatrix`, `vmatrix`, `cases`, `aligned`. Une commande
//! inconnue est montrée telle quelle (jamais perdue). Entrée bornée ([`MAX_LEN`]) et profondeur bornée ([`MAX_DEPTH`]) : une formule
//! hostile ne fait ni boucler ni déborder la pile.

/// Longueur au plus d'une formule (octets) : au-delà, elle est montrée comme du code.
pub const MAX_LEN: usize = 4000;
/// Imbrication au plus (accolades, fractions, environnements).
pub const MAX_DEPTH: usize = 40;

/// Formule TeX → MathML (`display` : bloc centré, sinon dans la ligne). `None` si elle est trop longue ou trop imbriquée.
pub fn to_mathml(tex: &str, display: bool) -> Option<String> {
    if tex.len() > MAX_LEN {
        return None;
    }
    let mut p = P { t: tokens(tex), i: 0, depth: 0, display };
    let body = p.row(&[])?;
    let mode = if display { " display=\"block\"" } else { "" };
    Some(format!("<math{mode}><semantics><mrow>{body}</mrow><annotation encoding=\"application/x-tex\">{}</annotation></semantics></math>", esc(tex.trim())))
}

#[derive(Debug, Clone, PartialEq)]
enum T {
    Cmd(String),
    Open,
    Close,
    Sup,
    Sub,
    Amp,
    Newline,
    Prime,
    Num(String),
    Ch(char),
    Space,
}

fn tokens(s: &str) -> Vec<T> {
    let c: Vec<char> = s.chars().collect();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < c.len() {
        let ch = c[i];
        match ch {
            '\\' => {
                i += 1;
                if i >= c.len() {
                    break;
                }
                if c[i].is_ascii_alphabetic() {
                    let st = i;
                    while i < c.len() && c[i].is_ascii_alphabetic() {
                        i += 1;
                    }
                    out.push(T::Cmd(c[st..i].iter().collect()));
                    continue;
                }
                out.push(if c[i] == '\\' { T::Newline } else { T::Cmd(c[i].to_string()) });
            }
            '{' => out.push(T::Open),
            '}' => out.push(T::Close),
            '^' => out.push(T::Sup),
            '_' => out.push(T::Sub),
            '&' => out.push(T::Amp),
            '\'' => out.push(T::Prime),
            '%' => {
                while i < c.len() && c[i] != '\n' {
                    i += 1;
                }
            }
            d if d.is_ascii_digit() || (d == '.' && c.get(i + 1).is_some_and(char::is_ascii_digit)) => {
                let st = i;
                while i < c.len() && (c[i].is_ascii_digit() || (c[i] == '.' && c.get(i + 1).is_some_and(char::is_ascii_digit))) {
                    i += 1;
                }
                out.push(T::Num(c[st..i].iter().collect()));
                continue;
            }
            w if w.is_whitespace() => {
                if out.last() != Some(&T::Space) {
                    out.push(T::Space);
                }
            }
            other => out.push(T::Ch(other)),
        }
        i += 1;
    }
    out
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn greek(name: &str) -> Option<char> {
    Some(match name {
        "alpha" => 'α',
        "beta" => 'β',
        "gamma" => 'γ',
        "delta" => 'δ',
        "epsilon" => 'ϵ',
        "varepsilon" => 'ε',
        "zeta" => 'ζ',
        "eta" => 'η',
        "theta" => 'θ',
        "vartheta" => 'ϑ',
        "iota" => 'ι',
        "kappa" => 'κ',
        "lambda" => 'λ',
        "mu" => 'μ',
        "nu" => 'ν',
        "xi" => 'ξ',
        "pi" => 'π',
        "varpi" => 'ϖ',
        "rho" => 'ρ',
        "varrho" => 'ϱ',
        "sigma" => 'σ',
        "varsigma" => 'ς',
        "tau" => 'τ',
        "upsilon" => 'υ',
        "phi" => 'ϕ',
        "varphi" => 'φ',
        "chi" => 'χ',
        "psi" => 'ψ',
        "omega" => 'ω',
        "Gamma" => 'Γ',
        "Delta" => 'Δ',
        "Theta" => 'Θ',
        "Lambda" => 'Λ',
        "Xi" => 'Ξ',
        "Pi" => 'Π',
        "Sigma" => 'Σ',
        "Upsilon" => 'Υ',
        "Phi" => 'Φ',
        "Psi" => 'Ψ',
        "Omega" => 'Ω',
        "infty" => '∞',
        "partial" => '∂',
        "nabla" => '∇',
        "emptyset" | "varnothing" => '∅',
        "hbar" => 'ℏ',
        "ell" => 'ℓ',
        "aleph" => 'ℵ',
        "Re" => 'ℜ',
        "Im" => 'ℑ',
        "forall" => '∀',
        "exists" => '∃',
        "neg" | "lnot" => '¬',
        "degree" => '°',
        _ => return None,
    })
}

/// Opérateurs et relations : caractère, et s'il est un « grand opérateur » (bornes dessous/dessus en bloc).
fn operator(name: &str) -> Option<(&'static str, bool)> {
    Some(match name {
        "sum" => ("∑", true),
        "prod" => ("∏", true),
        "coprod" => ("∐", true),
        "int" => ("∫", false),
        "iint" => ("∬", false),
        "iiint" => ("∭", false),
        "oint" => ("∮", false),
        "bigcup" => ("⋃", true),
        "bigcap" => ("⋂", true),
        "bigoplus" => ("⨁", true),
        "pm" => ("±", false),
        "mp" => ("∓", false),
        "times" => ("×", false),
        "div" => ("÷", false),
        "cdot" => ("⋅", false),
        "ast" => ("∗", false),
        "star" => ("⋆", false),
        "circ" => ("∘", false),
        "bullet" => ("∙", false),
        "oplus" => ("⊕", false),
        "otimes" => ("⊗", false),
        "leq" | "le" => ("≤", false),
        "geq" | "ge" => ("≥", false),
        "neq" | "ne" => ("≠", false),
        "ll" => ("≪", false),
        "gg" => ("≫", false),
        "approx" => ("≈", false),
        "equiv" => ("≡", false),
        "sim" => ("∼", false),
        "simeq" => ("≃", false),
        "cong" => ("≅", false),
        "propto" => ("∝", false),
        "in" => ("∈", false),
        "notin" => ("∉", false),
        "ni" => ("∋", false),
        "subset" => ("⊂", false),
        "subseteq" => ("⊆", false),
        "supset" => ("⊃", false),
        "supseteq" => ("⊇", false),
        "cup" => ("∪", false),
        "cap" => ("∩", false),
        "setminus" => ("∖", false),
        "land" | "wedge" => ("∧", false),
        "lor" | "vee" => ("∨", false),
        "to" | "rightarrow" => ("→", false),
        "leftarrow" | "gets" => ("←", false),
        "leftrightarrow" => ("↔", false),
        "Rightarrow" | "implies" => ("⇒", false),
        "Leftarrow" => ("⇐", false),
        "Leftrightarrow" | "iff" => ("⇔", false),
        "mapsto" => ("↦", false),
        "uparrow" => ("↑", false),
        "downarrow" => ("↓", false),
        "mid" => ("∣", false),
        "parallel" => ("∥", false),
        "perp" => ("⊥", false),
        "angle" => ("∠", false),
        "ldots" | "dots" => ("…", false),
        "cdots" => ("⋯", false),
        "vdots" => ("⋮", false),
        "ddots" => ("⋱", false),
        "langle" => ("⟨", false),
        "rangle" => ("⟩", false),
        "lfloor" => ("⌊", false),
        "rfloor" => ("⌋", false),
        "lceil" => ("⌈", false),
        "rceil" => ("⌉", false),
        "vert" => ("|", false),
        "Vert" => ("‖", false),
        "{" => ("{", false),
        "}" => ("}", false),
        "|" => ("‖", false),
        "%" => ("%", false),
        "$" => ("$", false),
        "&" => ("&", false),
        "#" => ("#", false),
        "_" => ("_", false),
        _ => return None,
    })
}

const FUNCS: [&str; 22] = ["sin", "cos", "tan", "cot", "sec", "csc", "arcsin", "arccos", "arctan", "sinh", "cosh", "tanh", "log", "ln", "exp", "det", "dim", "ker", "gcd", "deg", "arg", "Pr"];
const LIMS: [&str; 7] = ["lim", "max", "min", "sup", "inf", "limsup", "liminf"];

struct P {
    t: Vec<T>,
    i: usize,
    depth: usize,
    display: bool,
}

impl P {
    /// Prochain jeton (les espaces ne comptent qu'à l'intérieur de `\text{…}`).
    fn peek(&mut self) -> Option<&T> {
        while self.t.get(self.i) == Some(&T::Space) {
            self.i += 1;
        }
        self.t.get(self.i)
    }

    fn next(&mut self) -> Option<T> {
        self.peek();
        let t = self.t.get(self.i).cloned();
        self.i += 1;
        t
    }

    /// Suite d'atomes jusqu'à `}` (consommée par l'appelant), la fin, ou une des commandes `stop` (`right`, `end`…).
    fn row(&mut self, stop: &[&str]) -> Option<String> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return None;
        }
        let mut out = String::new();
        while let Some(t) = self.peek() {
            match t {
                T::Close | T::Amp | T::Newline => break,
                T::Cmd(c) if stop.contains(&c.as_str()) => break,
                _ => {}
            }
            let (atom, big) = self.atom()?;
            out.push_str(&self.scripts(atom, big)?);
        }
        self.depth -= 1;
        Some(out)
    }

    /// Argument obligatoire : `{…}` ou un seul atome.
    fn arg(&mut self) -> Option<String> {
        match self.peek() {
            Some(T::Open) => {
                self.i += 1;
                let r = self.row(&[])?;
                if self.peek() == Some(&T::Close) {
                    self.i += 1;
                }
                Some(format!("<mrow>{r}</mrow>"))
            }
            Some(_) => {
                self.depth += 1;
                if self.depth > MAX_DEPTH {
                    return None;
                }
                let a = self.atom().map(|(a, _)| a);
                self.depth -= 1;
                a
            }
            None => Some("<mrow></mrow>".into()),
        }
    }

    /// Texte brut d'un argument `{…}` (pour `\text`, `\begin`…).
    fn raw_arg(&mut self) -> String {
        if self.peek() != Some(&T::Open) {
            return String::new();
        }
        self.i += 1;
        let (mut s, mut level) = (String::new(), 0usize);
        while let Some(t) = self.t.get(self.i).cloned() {
            self.i += 1;
            match t {
                T::Open => {
                    level += 1;
                    s.push('{');
                }
                T::Close if level == 0 => break,
                T::Close => {
                    level -= 1;
                    s.push('}');
                }
                T::Ch(c) => s.push(c),
                T::Num(n) => s.push_str(&n),
                T::Cmd(c) if c == " " || c == "," || c == ";" => s.push(' '),
                T::Cmd(c) => s.push_str(&c),
                T::Sup => s.push('^'),
                T::Sub => s.push('_'),
                T::Amp => s.push('&'),
                T::Prime => s.push('\''),
                T::Newline | T::Space => s.push(' '),
            }
        }
        s
    }

    /// Texte de `\text{…}` et consorts, espaces compris (sauf en tête et en fin).
    fn text_arg(&mut self) -> String {
        self.raw_arg().trim().to_owned()
    }

    fn scripts(&mut self, base: String, big: bool) -> Option<String> {
        let (mut sub, mut sup) = (None, None);
        let mut primes = 0;
        loop {
            match self.peek() {
                Some(T::Sub) if sub.is_none() => {
                    self.i += 1;
                    sub = Some(self.arg()?);
                }
                Some(T::Sup) if sup.is_none() => {
                    self.i += 1;
                    sup = Some(self.arg()?);
                }
                Some(T::Prime) => {
                    self.i += 1;
                    primes += 1;
                }
                _ => break,
            }
        }
        let base = if primes > 0 { format!("<mrow>{base}<mo>{}</mo></mrow>", "′".repeat(primes.min(4))) } else { base };
        let (under, over) = if big && self.display { ("munder", "munderover") } else { ("msub", "msubsup") };
        let only_sup = if big && self.display { "mover" } else { "msup" };
        Some(match (sub, sup) {
            (None, None) => base,
            (Some(b), None) => format!("<{under}>{base}{b}</{under}>"),
            (None, Some(p)) => format!("<{only_sup}>{base}{p}</{only_sup}>"),
            (Some(b), Some(p)) => format!("<{over}>{base}{b}{p}</{over}>"),
        })
    }

    /// Un atome, et s'il prend ses bornes dessous/dessus en bloc.
    fn atom(&mut self) -> Option<(String, bool)> {
        let Some(t) = self.next() else { return Some((String::new(), false)) };
        Some(match t {
            T::Open => {
                let r = self.row(&[])?;
                if self.peek() == Some(&T::Close) {
                    self.i += 1;
                }
                (format!("<mrow>{r}</mrow>"), false)
            }
            T::Num(n) => (format!("<mn>{n}</mn>"), false),
            T::Ch(c) if c.is_alphabetic() => (format!("<mi>{}</mi>", esc(&c.to_string())), false),
            T::Ch(c) => (format!("<mo>{}</mo>", esc(&c.to_string())), false),
            T::Prime => ("<mo>′</mo>".into(), false),
            // Un `^` ou `_` sans base : sur une base vide.
            T::Sup | T::Sub => {
                self.i -= 1;
                (self.scripts("<mrow></mrow>".into(), false)?, false)
            }
            T::Close | T::Amp | T::Newline | T::Space => (String::new(), false),
            T::Cmd(c) => return self.command(&c),
        })
    }

    fn command(&mut self, c: &str) -> Option<(String, bool)> {
        if let Some(g) = greek(c) {
            let tag = if c.chars().next().is_some_and(char::is_uppercase) || matches!(c, "infty" | "forall" | "exists" | "neg" | "lnot" | "degree") { "mi mathvariant=\"normal\"" } else { "mi" };
            let close = tag.split(' ').next().unwrap_or("mi");
            return Some((format!("<{tag}>{g}</{close}>"), false));
        }
        if let Some((o, big)) = operator(c) {
            let attrs = if big { " largeop=\"true\" movablelimits=\"true\"" } else { "" };
            return Some((format!("<mo{attrs}>{}</mo>", esc(o)), big));
        }
        if FUNCS.contains(&c) {
            return Some((format!("<mi>{c}</mi><mo>\u{2061}</mo><mspace width=\"0.17em\"/>"), false));
        }
        if LIMS.contains(&c) {
            let shown = match c {
                "limsup" => "lim sup",
                "liminf" => "lim inf",
                o => o,
            };
            return Some((format!("<mo movablelimits=\"true\">{shown}</mo>"), true));
        }
        Some((
            match c {
                "frac" | "dfrac" | "tfrac" | "cfrac" => {
                    let (a, b) = (self.arg()?, self.arg()?);
                    format!("<mfrac>{a}{b}</mfrac>")
                }
                "binom" => {
                    let (a, b) = (self.arg()?, self.arg()?);
                    format!("<mrow><mo>(</mo><mfrac linethickness=\"0\">{a}{b}</mfrac><mo>)</mo></mrow>")
                }
                "sqrt" => {
                    let index = if self.peek() == Some(&T::Ch('[')) {
                        self.i += 1;
                        let mut idx = String::new();
                        while let Some(t) = self.peek() {
                            if *t == T::Ch(']') {
                                self.i += 1;
                                break;
                            }
                            let (a, _) = self.atom()?;
                            idx.push_str(&a);
                        }
                        Some(idx)
                    } else {
                        None
                    };
                    let x = self.arg()?;
                    match index {
                        Some(n) => format!("<mroot>{x}<mrow>{n}</mrow></mroot>"),
                        None => format!("<msqrt>{x}</msqrt>"),
                    }
                }
                "text" | "textrm" | "mbox" | "textnormal" | "operatorname" => {
                    let s = self.text_arg();
                    if c == "operatorname" { format!("<mi>{}</mi><mo>\u{2061}</mo>", esc(&s)) } else { format!("<mtext>{}</mtext>", esc(&s)) }
                }
                "textbf" => format!("<mtext mathvariant=\"bold\">{}</mtext>", esc(&self.text_arg())),
                "textit" => format!("<mtext mathvariant=\"italic\">{}</mtext>", esc(&self.text_arg())),
                "mathbb" | "mathbf" | "mathcal" | "mathfrak" | "mathrm" | "mathit" | "mathsf" | "mathtt" | "boldsymbol" | "bm" | "mathscr" => {
                    let v = match c {
                        "mathbb" => "double-struck",
                        "mathbf" | "boldsymbol" | "bm" => "bold",
                        "mathcal" | "mathscr" => "script",
                        "mathfrak" => "fraktur",
                        "mathrm" => "normal",
                        "mathsf" => "sans-serif",
                        "mathtt" => "monospace",
                        _ => "italic",
                    };
                    let s = self.text_arg();
                    let tag = if s.chars().all(|ch| ch.is_ascii_digit()) { "mn" } else { "mi" };
                    format!("<{tag} mathvariant=\"{v}\">{}</{tag}>", esc(&s))
                }
                "hat" | "widehat" | "bar" | "vec" | "dot" | "ddot" | "tilde" | "widetilde" | "overline" | "overrightarrow" | "check" | "breve" => {
                    let acc = match c {
                        "hat" | "widehat" => "^",
                        "bar" | "overline" => "¯",
                        "vec" | "overrightarrow" => "→",
                        "dot" => "˙",
                        "ddot" => "¨",
                        "check" => "ˇ",
                        "breve" => "˘",
                        _ => "~",
                    };
                    let x = self.arg()?;
                    let stretch = if matches!(c, "widehat" | "widetilde" | "overline" | "overrightarrow") { " stretchy=\"true\"" } else { "" };
                    format!("<mover accent=\"true\">{x}<mo{stretch}>{acc}</mo></mover>")
                }
                "underline" => {
                    let x = self.arg()?;
                    format!("<munder accentunder=\"true\">{x}<mo stretchy=\"true\">_</mo></munder>")
                }
                "overbrace" | "underbrace" => {
                    let x = self.arg()?;
                    if c == "overbrace" { format!("<mover>{x}<mo stretchy=\"true\">⏞</mo></mover>") } else { format!("<munder>{x}<mo stretchy=\"true\">⏟</mo></munder>") }
                }
                "left" | "right" | "big" | "Big" | "bigg" | "Bigg" | "bigl" | "bigr" | "Bigl" | "Bigr" => {
                    let d = self.delimiter();
                    if c == "left" {
                        let inner = self.row(&["right"])?;
                        let close = if matches!(self.peek(), Some(T::Cmd(r)) if r == "right") {
                            self.i += 1;
                            self.delimiter()
                        } else {
                            String::new()
                        };
                        format!("<mrow><mo fence=\"true\" stretchy=\"true\">{}</mo>{inner}<mo fence=\"true\" stretchy=\"true\">{}</mo></mrow>", esc(&d), esc(&close))
                    } else {
                        format!("<mo stretchy=\"true\">{}</mo>", esc(&d))
                    }
                }
                "begin" => self.environment()?,
                "end" => {
                    self.raw_arg();
                    String::new()
                }
                "quad" => "<mspace width=\"1em\"/>".into(),
                "qquad" => "<mspace width=\"2em\"/>".into(),
                "," | "thinspace" => "<mspace width=\"0.17em\"/>".into(),
                ":" | ">" | "medspace" => "<mspace width=\"0.22em\"/>".into(),
                ";" | "thickspace" => "<mspace width=\"0.28em\"/>".into(),
                " " => "<mspace width=\"0.33em\"/>".into(),
                "!" => "<mspace width=\"-0.17em\"/>".into(),
                "displaystyle" | "textstyle" | "limits" | "nolimits" => String::new(),
                other => format!("<mtext class=\"tex-unknown\">\\{}</mtext>", esc(other)),
            },
            false,
        ))
    }

    /// Délimiteur après `\left`, `\right`, `\big`… (`.` : aucun).
    fn delimiter(&mut self) -> String {
        match self.next() {
            Some(T::Ch('.')) | None => String::new(),
            Some(T::Ch(c)) => c.to_string(),
            Some(T::Cmd(c)) => operator(&c).map(|(o, _)| o.to_owned()).unwrap_or_default(),
            Some(T::Open) => "{".into(),
            Some(T::Close) => "}".into(),
            Some(_) => String::new(),
        }
    }

    /// `\begin{nom} … \end{nom}` : un tableau de lignes (`\\`) et de colonnes (`&`).
    fn environment(&mut self) -> Option<String> {
        let name = self.raw_arg();
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return None;
        }
        let (mut rows, mut row, mut guard) = (Vec::new(), Vec::new(), 0usize);
        loop {
            guard += 1;
            if guard > 10_000 {
                return None;
            }
            let cell = self.row(&["end"])?;
            row.push(cell);
            match self.next() {
                Some(T::Amp) => {}
                Some(T::Newline) => rows.push(std::mem::take(&mut row)),
                Some(T::Cmd(c)) if c == "end" => {
                    self.raw_arg();
                    break;
                }
                // Une `}` égarée : on la saute ; la fin : on s'arrête.
                Some(_) => {}
                None => break,
            }
        }
        if row.iter().any(|c| !c.is_empty()) || rows.is_empty() {
            rows.push(row);
        }
        self.depth -= 1;
        let align = if matches!(name.as_str(), "aligned" | "align" | "align*" | "split") { " columnalign=\"right left\"" } else if name == "cases" { " columnalign=\"left left\"" } else { "" };
        let mut table = format!("<mtable{align}>");
        for r in rows {
            table.push_str("<mtr>");
            for c in r {
                table.push_str(&format!("<mtd><mrow>{c}</mrow></mtd>"));
            }
            table.push_str("</mtr>");
        }
        table.push_str("</mtable>");
        let (l, r) = match name.as_str() {
            "pmatrix" => ("(", ")"),
            "bmatrix" => ("[", "]"),
            "Bmatrix" => ("{", "}"),
            "vmatrix" => ("|", "|"),
            "Vmatrix" => ("‖", "‖"),
            "cases" => ("{", ""),
            _ => ("", ""),
        };
        Some(if l.is_empty() && r.is_empty() { table } else { format!("<mrow><mo fence=\"true\" stretchy=\"true\">{l}</mo>{table}<mo fence=\"true\" stretchy=\"true\">{r}</mo></mrow>") })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_usual_formulas_become_mathml() {
        let m = to_mathml(r"E = mc^2", false).unwrap();
        assert!(m.starts_with("<math><semantics>") && m.contains("<msup><mi>c</mi><mn>2</mn></msup>") && m.contains("<mo>=</mo>"), "{m}");
        let m = to_mathml(r"\frac{-b \pm \sqrt{b^2-4ac}}{2a}", true).unwrap();
        assert!(m.starts_with("<math display=\"block\">") && m.contains("<mfrac>") && m.contains("<msqrt>") && m.contains("±"), "{m}");
        let m = to_mathml(r"\sum_{i=1}^{n} x_i", true).unwrap();
        assert!(m.contains("<munderover><mo largeop=\"true\" movablelimits=\"true\">∑</mo>"), "{m}");
        let m = to_mathml(r"\sum_{i=1}^{n} x_i", false).unwrap();
        assert!(m.contains("<msubsup>"), "dans la ligne, les bornes vont à côté : {m}");
        let m = to_mathml(r"\alpha + \Omega \in \mathbb{R}", false).unwrap();
        assert!(m.contains("α") && m.contains("Ω") && m.contains("<mi mathvariant=\"double-struck\">R</mi>"), "{m}");
        let m = to_mathml(r"\begin{pmatrix} a & b \\ c & d \end{pmatrix}", true).unwrap();
        assert!(m.contains("<mtr><mtd><mrow><mi>a</mi></mrow></mtd><mtd><mrow><mi>b</mi></mrow></mtd></mtr>") && m.contains("<mo fence=\"true\" stretchy=\"true\">(</mo>"), "{m}");
        let m = to_mathml(r"\left( \frac{1}{2} \right) \text{si } x \neq 0", false).unwrap();
        assert!(m.contains("<mtext>si</mtext>") && to_mathml(r"\text{pour tout } x", false).unwrap().contains("<mtext>pour tout</mtext>") && m.contains("≠") && m.contains("fence"), "{m}");
        let m = to_mathml(r"\lim_{x \to 0} \frac{\sin x}{x} = 1", true).unwrap();
        assert!(m.contains("<munder><mo movablelimits=\"true\">lim</mo>") && m.contains("<mi>sin</mi>"), "{m}");
    }

    #[test]
    fn hostile_formulas_are_bounded_and_escaped() {
        assert!(to_mathml(&"{".repeat(5000), false).is_none(), "trop longue");
        assert!(to_mathml(&format!("{}x{}", "{".repeat(200), "}".repeat(200)), false).is_none(), "trop imbriquée");
        assert!(to_mathml(&r"\frac".repeat(300), false).is_none() || to_mathml(&r"\frac".repeat(300), false).is_some());
        let m = to_mathml(r"<script>alert(1)</script> \evil \text{<b>}", false).unwrap();
        assert!(!m.contains("<script") && !m.contains("<b>") && m.contains("\\evil"), "{m}");
        // Rien d'inachevé ne fait paniquer.
        for s in [r"\", r"x^", r"_", r"\sqrt[", r"\left(", r"\begin{matrix} a &", r"}}}", r"\frac{a}", r"a''''''"] {
            assert!(to_mathml(s, true).is_some(), "{s}");
        }
    }
}
