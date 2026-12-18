//! 纯文本 Unicode 数学排版器：将行内 LaTeX 公式（及非图形终端下的块级公式）转为原生可读 Unicode 数学字符，
//! 支持希腊字母、运算符、上下标、分式、根号、修饰符与常用函数名，零图片闪烁、可划词复制且基线天然对齐。

/// 将 LaTeX 数学源码转换为整洁可读的原生 Unicode 数学文本。
///
/// 参数:
/// - `tex`: 原始 LaTeX 公式源码（不含外层 `$` / `$$`）
///
/// 返回:
/// - 转换后的 Unicode 数学字符串；若源码为空则返回空串
pub fn render_unicode_math(tex: &str) -> String {
    let trimmed = tex.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let mut parser = Parser::new(trimmed);
    let rendered = parser.parse_sequence(None);
    collapse_spaces(&rendered)
}

/// 轻量递归下降解析器：正确处理 `{...}` 分组、`\frac{a}{b}`、`\sqrt[n]{x}`、`^{...}`、`_{...}` 与 `\text{...}`。
struct Parser<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str) -> Self {
        Self { src, pos: 0 }
    }

    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }

    fn skip_ws(&mut self) {
        while let Some(c) = self.peek() {
            if c.is_whitespace() {
                self.bump();
            } else {
                break;
            }
        }
    }

    /// 持续解析直到遇到 `stop_char`（如 `}` 或 `]`）或输入结束。
    fn parse_sequence(&mut self, stop_char: Option<char>) -> String {
        let mut out = String::new();
        while let Some(ch) = self.peek() {
            if Some(ch) == stop_char {
                self.bump();
                break;
            }
            match ch {
                '{' => {
                    self.bump();
                    let inner = self.parse_sequence(Some('}'));
                    out.push_str(&inner);
                }
                '}' => {
                    self.bump();
                }
                '^' => {
                    self.bump();
                    let arg = self.parse_atom();
                    push_superscript(&mut out, &arg);
                }
                '_' => {
                    self.bump();
                    let arg = self.parse_atom();
                    push_subscript(&mut out, &arg);
                }
                '\\' => {
                    self.parse_command(&mut out);
                }
                '~' => {
                    self.bump();
                    out.push(' ');
                }
                c if c.is_whitespace() => {
                    self.skip_ws();
                    if !out.is_empty() && !out.ends_with(' ') {
                        out.push(' ');
                    }
                }
                '-' => {
                    self.bump();
                    out.push('−');
                }
                _ => {
                    self.bump();
                    out.push(ch);
                }
            }
        }
        out
    }

    /// 读取单个参数原子：跳过前导空白后，若为 `{...}` 则读取完整分组，若为 `\cmd` 则解析命令，否则读取单字符。
    fn parse_atom(&mut self) -> String {
        self.skip_ws();
        match self.peek() {
            Some('{') => {
                self.bump();
                self.parse_sequence(Some('}')).trim().to_string()
            }
            Some('\\') => {
                let mut tmp = String::new();
                self.parse_command(&mut tmp);
                tmp.trim().to_string()
            }
            Some(ch) => {
                self.bump();
                if ch == '-' {
                    "−".to_string()
                } else {
                    ch.to_string()
                }
            }
            None => String::new(),
        }
    }

    /// 读取可选方括号参数（如 `\sqrt[3]{x}` 中的 `3`）。
    fn parse_optional_bracket(&mut self) -> Option<String> {
        self.skip_ws();
        if self.peek() == Some('[') {
            self.bump();
            Some(self.parse_sequence(Some(']')).trim().to_string())
        } else {
            None
        }
    }

    /// 读取纯文本分组（用于 `\text{...}`、`\mathrm{...}` 等，保留原始连字符与空格而非数学减号）。
    fn parse_text_group(&mut self) -> String {
        self.skip_ws();
        if self.peek() != Some('{') {
            return self.parse_atom();
        }
        self.bump();
        let mut out = String::new();
        let mut depth = 1usize;
        while let Some(ch) = self.bump() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                '\\' => {
                    if let Some(next) = self.peek() {
                        if !next.is_ascii_alphabetic() {
                            self.bump();
                            match next {
                                '_' | '%' | '&' | '#' | '{' | '}' | '$' => out.push(next),
                                ' ' | ',' | ';' | ':' => out.push(' '),
                                _ => {}
                            }
                        } else {
                            let cmd = self.read_cmd_name();
                            if let Some(sym) = lookup_symbol(&cmd) {
                                out.push_str(sym);
                            } else if is_text_wrapper(&cmd) {
                                out.push_str(&self.parse_text_group());
                            }
                        }
                    }
                }
                _ => out.push(ch),
            }
        }
        out
    }

    fn read_cmd_name(&mut self) -> String {
        let mut name = String::new();
        while let Some(c) = self.peek() {
            if c.is_ascii_alphabetic() {
                self.bump();
                name.push(c);
            } else {
                break;
            }
        }
        name
    }

    fn parse_command(&mut self, out: &mut String) {
        self.bump(); // consume '\'
        let Some(next) = self.peek() else {
            return;
        };
        // 单符号转义命令（如 `\,`, `\{`, `\_`, `\\`, `\|`）
        if !next.is_ascii_alphabetic() {
            self.bump();
            match next {
                '{' | '}' | '_' | '%' | '&' | '#' | '$' => out.push(next),
                '|' => out.push('‖'),
                ',' | ';' | ':' | ' ' => {
                    if !out.is_empty() && !out.ends_with(' ') {
                        out.push(' ');
                    }
                }
                '!' => {}
                '\\' => out.push_str(" ; "),
                _ => out.push(next),
            }
            return;
        }

        let cmd = self.read_cmd_name();
        match cmd.as_str() {
            // 1. 分式与二项式
            "frac" | "dfrac" | "tfrac" | "cfrac" => {
                let num = self.parse_atom();
                let den = self.parse_atom();
                let n = wrap_if_compound(&num);
                let d = wrap_if_compound(&den);
                out.push_str(&format!("{n}/{d}"));
            }
            "binom" | "dbinom" | "tbinom" => {
                let n = self.parse_atom();
                let k = self.parse_atom();
                out.push_str(&format!("C({n}, {k})"));
            }
            // 2. 根号
            "sqrt" => {
                let deg = self.parse_optional_bracket();
                let body = self.parse_atom();
                if let Some(d) = deg
                    && !d.is_empty()
                {
                    push_superscript(out, &d);
                }
                out.push('√');
                if is_atomic(&body) {
                    out.push_str(&body);
                } else {
                    out.push('(');
                    out.push_str(&body);
                    out.push(')');
                }
            }
            // 3. 文本 / 字体包装器
            c if is_text_wrapper(c) => {
                out.push_str(&self.parse_text_group());
            }
            "mathbb" => {
                let arg = self.parse_atom();
                for ch in arg.chars() {
                    out.push(blackboard_bold(ch).unwrap_or(ch));
                }
            }
            "mathcal" | "mathscr" | "mathfrak" | "mathit" | "boldsymbol" | "bm" | "mathbf"
            | "mathsf" | "mathtt" | "operatorname" => {
                let arg = self.parse_atom();
                out.push_str(&arg);
            }
            // 4. 组合上标修饰符
            "hat" | "widehat" => apply_accent(out, &self.parse_atom(), '\u{0302}', "hat"),
            "bar" | "overline" => apply_accent(out, &self.parse_atom(), '\u{0304}', "bar"),
            "tilde" | "widetilde" => apply_accent(out, &self.parse_atom(), '\u{0303}', "tilde"),
            "vec" => apply_accent(out, &self.parse_atom(), '\u{20D7}', "vec"),
            "dot" => apply_accent(out, &self.parse_atom(), '\u{0307}', "dot"),
            "ddot" => apply_accent(out, &self.parse_atom(), '\u{0308}', "ddot"),
            // 5. 尺寸与排版修饰宏（静默剥离，若 `\left.` / `\right.` 紧跟虚拟点号一并吃掉）
            "left" | "right" => {
                self.skip_ws();
                if self.peek() == Some('.') {
                    self.bump();
                }
            }
            "big" | "Big" | "bigg" | "Bigg" | "bigl" | "bigr" | "Bigl" | "Bigr" | "biggl"
            | "biggr" | "Biggl" | "Biggr" | "displaystyle" | "textstyle" | "scriptstyle"
            | "limits" | "nolimits" | "notag" => {}
            "quad" | "qquad" => {
                if !out.is_empty() && !out.ends_with(' ') {
                    out.push(' ');
                }
            }
            // 6. 标准数学函数名（自动保留简洁间距）
            "max" | "min" | "arg" | "log" | "ln" | "exp" | "sin" | "cos" | "tan" | "sec"
            | "csc" | "cot" | "arcsin" | "arccos" | "arctan" | "sinh" | "cosh" | "tanh"
            | "lim" | "limsup" | "liminf" | "sup" | "inf" | "det" | "dim" | "ker" | "Pr"
            | "deg" | "gcd" | "lcm" | "mod" | "bmod" | "softmax" => {
                if !out.is_empty() && out.chars().last().is_some_and(char::is_alphanumeric) {
                    out.push(' ');
                }
                let display = if cmd == "bmod" { "mod" } else { cmd.as_str() };
                out.push_str(display);
            }
            "pmod" => {
                let arg = self.parse_atom();
                out.push_str(&format!(" (mod {arg})"));
            }
            // 7. 查表替换希腊字母与数学符号
            _ => {
                if let Some(sym) = lookup_symbol(&cmd) {
                    out.push_str(sym);
                } else {
                    // 未知命令去掉反斜杠保留名称，避免满屏 `\` 噪点
                    out.push_str(&cmd);
                }
            }
        }
    }
}

fn is_text_wrapper(cmd: &str) -> bool {
    matches!(
        cmd,
        "text" | "textrm" | "textbf" | "textit" | "texttt" | "textsf" | "mathrm" | "mbox" | "hbox"
    )
}

fn is_atomic(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() {
        return true;
    }
    if (t.starts_with('(') && t.ends_with(')')) || (t.starts_with('[') && t.ends_with(']')) {
        return true;
    }
    !t.chars()
        .any(|c| matches!(c, '+' | '−' | '-' | ' ' | '=' | ',' | '<' | '>' | '≤' | '≥'))
}

fn wrap_if_compound(s: &str) -> String {
    let t = s.trim();
    if is_atomic(t) {
        t.to_string()
    } else {
        format!("({t})")
    }
}

fn apply_accent(out: &mut String, arg: &str, combining: char, fallback_fn: &str) {
    let t = arg.trim();
    if t.chars().count() == 1 {
        out.push_str(t);
        out.push(combining);
    } else if !t.is_empty() {
        out.push_str(&format!("{fallback_fn}({t})"));
    }
}

fn push_superscript(out: &mut String, arg: &str) {
    let t = arg.trim();
    if t.is_empty() {
        return;
    }
    let converted: Option<String> = t
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(to_superscript)
        .collect();
    if let Some(sup) = converted {
        out.push_str(&sup);
    } else if t.chars().count() == 1 {
        out.push('^');
        out.push_str(t);
    } else {
        out.push_str("^(");
        out.push_str(t);
        out.push(')');
    }
}

fn push_subscript(out: &mut String, arg: &str) {
    let t = arg.trim();
    if t.is_empty() {
        return;
    }
    // 仅对 1~2 个字母的数学索引（如 `i`/`ij`/`n+1`）或纯数字/符号使用 Unicode 真下标；
    // 3 字母以上英文词标签（如 `len`/`cap`/`max`/`free`/`think`）统一保持 `_word` 风格清晰一致
    let alpha_count = t.chars().filter(|c| c.is_alphabetic()).count();
    let allow_unicode_sub = alpha_count <= 2;
    let converted: Option<String> = if allow_unicode_sub {
        t.chars()
            .filter(|c| !c.is_whitespace())
            .map(to_subscript)
            .collect()
    } else {
        None
    };
    if let Some(sub) = converted {
        out.push_str(&sub);
    } else {
        out.push('_');
        out.push_str(t);
    }
}

fn to_superscript(c: char) -> Option<char> {
    Some(match c {
        '0' => '⁰',
        '1' => '¹',
        '2' => '²',
        '3' => '³',
        '4' => '⁴',
        '5' => '⁵',
        '6' => '⁶',
        '7' => '⁷',
        '8' => '⁸',
        '9' => '⁹',
        '+' => '⁺',
        '-' | '−' => '⁻',
        '=' => '⁼',
        '(' => '⁽',
        ')' => '⁾',
        'a' => 'ᵃ',
        'b' => 'ᵇ',
        'c' => 'ᶜ',
        'd' => 'ᵈ',
        'e' => 'ᵉ',
        'f' => 'ᶠ',
        'g' => 'ᵍ',
        'h' => 'ʰ',
        'i' => 'ⁱ',
        'j' => 'ʲ',
        'k' => 'ᵏ',
        'l' => 'ˡ',
        'm' => 'ᵐ',
        'n' => 'ⁿ',
        'o' => 'ᵒ',
        'p' => 'ᵖ',
        'r' => 'ʳ',
        's' => 'ˢ',
        't' => 'ᵗ',
        'u' => 'ᵘ',
        'v' => 'ᵛ',
        'w' => 'ʷ',
        'x' => 'ˣ',
        'y' => 'ʸ',
        'z' => 'ᶻ',
        'T' => 'ᵀ',
        'α' => 'ᵅ',
        'β' => 'ᵝ',
        'γ' => 'ᵞ',
        'δ' => 'ᵟ',
        'ε' => 'ᵋ',
        'θ' => 'ᶿ',
        'ι' => 'ᶥ',
        'φ' => 'ᵠ',
        'χ' => 'ᵡ',
        _ => return None,
    })
}

fn to_subscript(c: char) -> Option<char> {
    Some(match c {
        '0' => '₀',
        '1' => '₁',
        '2' => '₂',
        '3' => '₃',
        '4' => '₄',
        '5' => '₅',
        '6' => '₆',
        '7' => '₇',
        '8' => '₈',
        '9' => '₉',
        '+' => '₊',
        '-' | '−' => '₋',
        '=' => '₌',
        '(' => '₍',
        ')' => '₎',
        'a' => 'ₐ',
        'e' => 'ₑ',
        'h' => 'ₕ',
        'i' => 'ᵢ',
        'j' => 'ⱼ',
        'k' => 'ₖ',
        'l' => 'ₗ',
        'm' => 'ₘ',
        'n' => 'ₙ',
        'o' => 'ₒ',
        'p' => 'ₚ',
        'r' => 'ᵣ',
        's' => 'ₛ',
        't' => 'ₜ',
        'u' => 'ᵤ',
        'v' => 'ᵥ',
        'x' => 'ₓ',
        'β' => 'ᵦ',
        'γ' => 'ᵧ',
        'ρ' => 'ᵨ',
        'φ' => 'ᵩ',
        'χ' => 'ᵪ',
        _ => return None,
    })
}

fn blackboard_bold(c: char) -> Option<char> {
    Some(match c {
        'C' => 'ℂ',
        'E' => '𝔼',
        'H' => 'ℍ',
        'I' => '𝕀',
        'N' => 'ℕ',
        'P' => 'ℙ',
        'Q' => 'ℚ',
        'R' => 'ℝ',
        'Z' => 'ℤ',
        _ => return None,
    })
}

fn lookup_symbol(cmd: &str) -> Option<&'static str> {
    Some(match cmd {
        // 小写希腊字母
        "alpha" => "α",
        "beta" => "β",
        "gamma" => "γ",
        "delta" => "δ",
        "epsilon" | "varepsilon" => "ε",
        "zeta" => "ζ",
        "eta" => "η",
        "theta" | "vartheta" => "θ",
        "iota" => "ι",
        "kappa" | "varkappa" => "κ",
        "lambda" => "λ",
        "mu" => "μ",
        "nu" => "ν",
        "xi" => "ξ",
        "pi" | "varpi" => "π",
        "rho" | "varrho" => "ρ",
        "sigma" | "varsigma" => "σ",
        "tau" => "τ",
        "upsilon" => "υ",
        "phi" | "varphi" => "φ",
        "chi" => "χ",
        "psi" => "ψ",
        "omega" => "ω",
        // 大写希腊字母
        "Gamma" => "Γ",
        "Delta" => "Δ",
        "Theta" => "Θ",
        "Lambda" => "Λ",
        "Xi" => "Ξ",
        "Pi" => "Π",
        "Sigma" => "Σ",
        "Upsilon" => "Υ",
        "Phi" => "Φ",
        "Psi" => "Ψ",
        "Omega" => "Ω",
        // 运算符与关系符
        "times" => "×",
        "cdot" => "·",
        "cdots" => "⋯",
        "dots" | "ldots" => "…",
        "vdots" => "⋮",
        "ddots" => "⋱",
        "pm" => "±",
        "mp" => "∓",
        "div" => "÷",
        "le" | "leq" | "leqslant" => "≤",
        "ge" | "geq" | "geqslant" => "≥",
        "ne" | "neq" => "≠",
        "approx" => "≈",
        "equiv" => "≡",
        "sim" => "~",
        "simeq" => "≃",
        "cong" => "≅",
        "propto" => "∝",
        "ll" => "≪",
        "gg" => "≫",
        "to" | "rightarrow" | "longrightarrow" => "→",
        "leftarrow" | "longleftarrow" => "←",
        "leftrightarrow" | "longleftrightarrow" => "↔",
        "Rightarrow" | "implies" => "⇒",
        "Leftarrow" => "⇐",
        "Leftrightarrow" | "iff" => "⇔",
        "mapsto" => "↦",
        "uparrow" => "↑",
        "downarrow" => "↓",
        // 集合与逻辑
        "in" => "∈",
        "notin" => "∉",
        "ni" => "∋",
        "subset" => "⊂",
        "subseteq" => "⊆",
        "supset" => "⊃",
        "supseteq" => "⊇",
        "cup" | "bigcup" => "∪",
        "cap" | "bigcap" => "∩",
        "setminus" => "∖",
        "emptyset" | "varnothing" => "∅",
        "forall" => "∀",
        "exists" => "∃",
        "nexists" => "∄",
        "neg" | "lnot" => "¬",
        "land" | "wedge" => "∧",
        "lor" | "vee" => "∨",
        "oplus" => "⊕",
        "otimes" => "⊗",
        "odot" => "⊙",
        // 微积分与常用符号
        "infty" => "∞",
        "partial" => "∂",
        "nabla" => "∇",
        "sum" => "∑",
        "prod" => "∏",
        "int" => "∫",
        "iint" => "∬",
        "iiint" => "∭",
        "oint" => "∮",
        "circ" => "∘",
        "bullet" => "•",
        "star" => "★",
        "angle" => "∠",
        "perp" => "⊥",
        "parallel" => "∥",
        "triangle" => "△",
        "ell" => "ℓ",
        "hbar" => "ℏ",
        "Re" => "ℜ",
        "Im" => "ℑ",
        "aleph" => "ℵ",
        "dagger" => "†",
        "ddagger" => "‡",
        "prime" => "′",
        // 定界符
        "lvert" | "rvert" | "vert" | "mid" => "|",
        "lVert" | "rVert" | "Vert" => "‖",
        "langle" => "⟨",
        "rangle" => "⟩",
        "lfloor" => "⌊",
        "rfloor" => "⌋",
        "lceil" => "⌈",
        "rceil" => "⌉",
        "lbrace" => "{",
        "rbrace" => "}",
        _ => return None,
    })
}

fn collapse_spaces(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_space = false;
    for ch in s.trim().chars() {
        if ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::render_unicode_math;

    #[test]
    fn renders_real_world_inline_ml_and_calculus_formulas_cleanly() {
        assert_eq!(render_unicode_math(r"E = mc^2"), "E = mc²");
        assert_eq!(render_unicode_math(r"x^2 + y^2 \le r^2"), "x² + y² ≤ r²");
        assert_eq!(render_unicode_math(r"A_i = (R_i - \mu)/\sigma"), "Aᵢ = (Rᵢ − μ)/σ");
        assert_eq!(render_unicode_math(r"\lambda_{\text{cap}} = 0.03"), "λ_cap = 0.03");
        assert_eq!(
            render_unicode_math(r"\lambda_{\text{len}} = 0.06 \sim 0.08"),
            "λ_len = 0.06 ~ 0.08"
        );
        assert_eq!(render_unicode_math(r"B_{\text{free}} = 12\text{K}"), "B_free = 12K");
        assert_eq!(render_unicode_math(r"T_{\text{think}}"), "T_think");
        assert_eq!(render_unicode_math(r"N_{\text{forced\_close}}"), "N_forced_close");
        assert_eq!(render_unicode_math(r"\lvert z \rvert = 1"), "| z | = 1");
        assert_eq!(render_unicode_math(r"\frac{\sqrt{\pi}}{2}"), "√π/2");
        assert_eq!(
            render_unicode_math(r"\frac{R_i - \mu}{\sigma}"),
            "(Rᵢ − μ)/σ"
        );
        assert_eq!(render_unicode_math(r"\mathbb{E}[R] \in \mathbb{R}"), "𝔼[R] ∈ ℝ");
    }
}
