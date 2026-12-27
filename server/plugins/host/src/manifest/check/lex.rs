//! A small Luau tokenizer: enough for the H7 lints, which look at names,
//! string literals and brackets. Comments are not tokens ([`comments`]
//! lists them); a malformed file
//! still gives tokens up to where it breaks (luau-analyze reports the
//! syntax error).

/// What a token is.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Tok {
    Name(String),
    /// A quoted or long string, with its escapes read.
    Str(String),
    /// A backtick string with `{...}` in it; its value is not known
    /// statically. The tokens of the code in its `{...}` follow it. A
    /// backtick string without `{...}` is a [`Tok::Str`].
    Interp,
    /// A number, as written.
    Num(String),
    /// An operator or bracket: `:`, `::`, `.`, `..`, `=`, `==`, `(`...
    Op(String),
}

/// A token and where it starts (line and column, both from 1).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Token {
    pub(crate) tok: Tok,
    pub(crate) line: u32,
    pub(crate) col: u32,
}

/// Operators of more than one character, longest first.
const OPS: &[&str] = &[
    "...", "//=", "..=", "::", "..", "==", "~=", "<=", ">=", "->", "+=", "-=", "*=", "/=", "%=",
    "^=", "//",
];

struct Lexer {
    chars: Vec<char>,
    i: usize,
    line: u32,
    col: u32,
    /// Each comment's first line and its body, without `--` or brackets.
    comments: Vec<(u32, String)>,
}

impl Lexer {
    fn peek(&self, ahead: usize) -> Option<char> {
        self.chars.get(self.i + ahead).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.chars.get(self.i).copied()?;
        self.i += 1;
        if c == '\n' {
            self.line += 1;
            self.col = 1;
        } else {
            self.col += 1;
        }
        Some(c)
    }

    /// At `[`: the level of a long bracket (`[[` is 0, `[==[` is 2).
    fn long_open(&self) -> Option<usize> {
        let mut n = 1;
        while self.peek(n) == Some('=') {
            n += 1;
        }
        (self.peek(n) == Some('[')).then_some(n - 1)
    }

    /// Reads a long bracket's body after its opening; returns the text.
    fn long_body(&mut self, level: usize) -> String {
        for _ in 0..level + 2 {
            self.bump();
        }
        let mut out = String::new();
        while let Some(c) = self.peek(0) {
            if c == ']'
                && (1..=level).all(|k| self.peek(k) == Some('='))
                && self.peek(level + 1) == Some(']')
            {
                for _ in 0..level + 2 {
                    self.bump();
                }
                return out;
            }
            out.push(c);
            self.bump();
        }
        out
    }

    fn quoted(&mut self, quote: char) -> String {
        self.bump();
        let mut out = String::new();
        while let Some(c) = self.bump() {
            match c {
                c if c == quote => break,
                '\n' => break,
                '\\' => {
                    if !self.escape(&mut out) {
                        break;
                    }
                }
                c => out.push(c),
            }
        }
        out
    }

    /// Past a backslash: reads one escape onto `out`. False at the end of
    /// input.
    fn escape(&mut self, out: &mut String) -> bool {
        match self.bump() {
            Some('a') => out.push('\u{7}'),
            Some('b') => out.push('\u{8}'),
            Some('f') => out.push('\u{c}'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('v') => out.push('\u{b}'),
            Some('\r') => {
                if self.peek(0) == Some('\n') {
                    self.bump();
                }
                out.push('\n');
            }
            Some('z') => {
                while self.peek(0).is_some_and(char::is_whitespace) {
                    self.bump();
                }
            }
            Some('x') => {
                let code = self.digits(16, 2, 0);
                out.extend(code.and_then(char::from_u32));
            }
            Some('u') if self.peek(0) == Some('{') => {
                self.bump();
                let code = self.digits(16, 8, 0);
                if self.peek(0) == Some('}') {
                    self.bump();
                }
                out.extend(code.and_then(char::from_u32));
            }
            Some(d) if d.is_ascii_digit() => {
                let first = d.to_digit(10).unwrap_or(0);
                let code = self.digits(10, 2, first).unwrap_or(first);
                out.extend(char::from_u32(code));
            }
            Some(other) => out.push(other),
            None => return false,
        }
        true
    }

    /// Reads up to `max` more digits in `radix` onto `value`; `None` when
    /// it read none.
    fn digits(&mut self, radix: u32, max: u32, mut value: u32) -> Option<u32> {
        let mut read = 0;
        while read < max {
            let Some(d) = self.peek(0).and_then(|c| c.to_digit(radix)) else {
                break;
            };
            value = value.saturating_mul(radix).saturating_add(d);
            read += 1;
            self.bump();
        }
        (read > 0).then_some(value)
    }

    /// At a backtick: reads the string. The `{...}` expressions in it are
    /// code, lexed onto `out` after the [`Tok::Interp`] the caller pushed.
    /// Returns the string's text when it has no `{...}`: then its value is
    /// constant.
    fn interp(&mut self, out: &mut Vec<Token>, nest: usize) -> Option<String> {
        self.bump();
        let mut text = Some(String::new());
        while let Some(c) = self.bump() {
            match c {
                '\\' => {
                    let mut esc = String::new();
                    if !self.escape(&mut esc) {
                        break;
                    }
                    if let Some(t) = text.as_mut() {
                        t.push_str(&esc);
                    }
                }
                '{' if nest < MAX_NEST => {
                    text = None;
                    self.code(out, nest + 1);
                }
                '{' => {
                    text = None;
                    self.skip_expr();
                }
                '`' => break,
                c => {
                    if let Some(t) = text.as_mut() {
                        t.push(c);
                    }
                }
            }
        }
        text
    }

    /// Past the `{` of an expression nested too deep to lex: skips to its
    /// closing `}`.
    fn skip_expr(&mut self) {
        let mut depth = 0usize;
        while let Some(c) = self.bump() {
            match c {
                '{' => depth += 1,
                '}' if depth == 0 => return,
                '}' => depth -= 1,
                _ => {}
            }
        }
    }

    /// Lexes code onto `out`. With `nest` above 0 this is an expression in
    /// a backtick string: it stops after the `}` that closes it.
    fn code(&mut self, out: &mut Vec<Token>, nest: usize) {
        let mut depth = 0usize;
        while let Some(c) = self.peek(0) {
            let (line, col) = (self.line, self.col);
            let tok = if c.is_whitespace() {
                self.bump();
                continue;
            } else if c == '}' && nest > 0 && depth == 0 {
                self.bump();
                return;
            } else if c == '-' && self.peek(1) == Some('-') {
                self.bump();
                self.bump();
                match (self.peek(0) == Some('['))
                    .then(|| self.long_open())
                    .flatten()
                {
                    Some(level) => {
                        let body = self.long_body(level);
                        self.comments.push((line, body));
                    }
                    None => {
                        let mut body = String::new();
                        while let Some(c) = self.peek(0).filter(|c| *c != '\n') {
                            body.push(c);
                            self.bump();
                        }
                        self.comments.push((line, body));
                    }
                }
                continue;
            } else if c == '"' || c == '\'' {
                Tok::Str(self.quoted(c))
            } else if c == '`' {
                let at = out.len();
                out.push(Token {
                    tok: Tok::Interp,
                    line,
                    col,
                });
                if let Some(text) = self.interp(out, nest) {
                    out[at].tok = Tok::Str(text);
                }
                continue;
            } else if c == '[' && self.long_open().is_some() {
                let level = self.long_open().unwrap_or(0);
                Tok::Str(self.long_body(level))
            } else if c.is_ascii_alphabetic() || c == '_' {
                let mut name = String::new();
                while let Some(c) = self
                    .peek(0)
                    .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
                {
                    name.push(c);
                    self.bump();
                }
                Tok::Name(name)
            } else if c.is_ascii_digit()
                || (c == '.' && self.peek(1).is_some_and(|d| d.is_ascii_digit()))
            {
                let mut num = String::new();
                while let Some(c) = self.peek(0) {
                    let exp_sign = (c == '+' || c == '-')
                        && num.ends_with(['e', 'E'])
                        && !num.starts_with("0x")
                        && !num.starts_with("0X");
                    if c.is_ascii_alphanumeric() || c == '.' || c == '_' || exp_sign {
                        num.push(c);
                        self.bump();
                    } else {
                        break;
                    }
                }
                Tok::Num(num)
            } else {
                let rest: String = self.chars[self.i..].iter().take(3).collect();
                let op = OPS
                    .iter()
                    .find(|op| rest.starts_with(**op))
                    .map_or_else(|| c.to_string(), |op| (*op).to_string());
                for _ in 0..op.chars().count() {
                    self.bump();
                }
                match op.as_str() {
                    "{" => depth += 1,
                    "}" => depth = depth.saturating_sub(1),
                    _ => {}
                }
                Tok::Op(op)
            };
            out.push(Token { tok, line, col });
        }
    }
}

/// How deep backtick strings nest in each other's expressions before the
/// inner ones are skipped rather than lexed.
const MAX_NEST: usize = 16;

/// The tokens of `src`, comments dropped. The code inside a backtick
/// string's `{...}` follows its [`Tok::Interp`].
pub(crate) fn lex(src: &str) -> Vec<Token> {
    run(src).0
}

/// The comments of `src`: each one's first line and its body, without
/// `--` or the long brackets of a block comment.
pub(crate) fn comments(src: &str) -> Vec<(u32, String)> {
    run(src).1
}

fn run(src: &str) -> (Vec<Token>, Vec<(u32, String)>) {
    let mut lx = Lexer {
        chars: src.chars().collect(),
        i: 0,
        line: 1,
        col: 1,
        comments: Vec::new(),
    };
    let mut out = Vec::new();
    lx.code(&mut out, 0);
    (out, lx.comments)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toks(src: &str) -> Vec<Tok> {
        lex(src).into_iter().map(|t| t.tok).collect()
    }

    fn name(s: &str) -> Tok {
        Tok::Name(s.into())
    }

    fn op(s: &str) -> Tok {
        Tok::Op(s.into())
    }

    #[test]
    fn string_escapes_are_decoded() {
        let src = r#""\x23ff0000" "\35ff0000" "\u{23}ff0000" "a\tb\\" "\9x""#;
        assert_eq!(
            toks(src),
            [
                Tok::Str("#ff0000".into()),
                Tok::Str("#ff0000".into()),
                Tok::Str("#ff0000".into()),
                Tok::Str("a\tb\\".into()),
                Tok::Str("\tx".into()),
            ]
        );
    }

    #[test]
    fn calls_strings_and_comments() {
        let src =
            "local UI = h7:GetService(\"UI\") -- a comment\n--[[ long\ncomment ]] x = 'a\\'b'";
        assert_eq!(
            toks(src),
            [
                name("local"),
                name("UI"),
                op("="),
                name("h7"),
                op(":"),
                name("GetService"),
                op("("),
                Tok::Str("UI".into()),
                op(")"),
                name("x"),
                op("="),
                Tok::Str("a'b".into()),
            ]
        );
        let t = lex(src);
        assert_eq!((t[9].line, t[9].col), (3, 12));
    }

    #[test]
    fn long_strings_interpolation_numbers_and_operators() {
        assert_eq!(
            toks("[==[a]]b]==] `#{x}` 1e-3 0xFF a::b == c ~= d .. e"),
            [
                Tok::Str("a]]b".into()),
                Tok::Interp,
                name("x"),
                Tok::Num("1e-3".into()),
                Tok::Num("0xFF".into()),
                name("a"),
                op("::"),
                name("b"),
                op("=="),
                name("c"),
                op("~="),
                name("d"),
                op(".."),
                name("e"),
            ]
        );
    }

    #[test]
    fn a_backslash_before_crlf_continues_the_string() {
        assert_eq!(
            toks("\"a\\\r\nb\" 'c'"),
            [Tok::Str("a\nb".into()), Tok::Str("c".into())]
        );
    }

    #[test]
    fn a_backtick_string_without_braces_is_a_string() {
        assert_eq!(
            toks("`#ff0000` `a\\`b\\{c` `x{y}`"),
            [
                Tok::Str("#ff0000".into()),
                Tok::Str("a`b{c".into()),
                Tok::Interp,
                name("y"),
            ]
        );
    }

    #[test]
    fn unterminated_input_ends_cleanly() {
        assert_eq!(toks("\"abc"), [Tok::Str("abc".into())]);
        assert!(toks("--[[ open").is_empty());
        assert_eq!(toks("`a{"), [Tok::Interp]);
        assert_eq!(toks("`a{b"), [Tok::Interp, name("b")]);
    }

    #[test]
    fn interpolated_expressions_are_code() {
        assert_eq!(
            toks("`a {Git:Add({ x = 1 })} \\{b} {`in {c}`}` d"),
            [
                Tok::Interp,
                name("Git"),
                op(":"),
                name("Add"),
                op("("),
                op("{"),
                name("x"),
                op("="),
                Tok::Num("1".into()),
                op("}"),
                op(")"),
                Tok::Interp,
                name("c"),
                name("d"),
            ]
        );
        let deep = "`{".repeat(100_000);
        assert_eq!(toks(&deep).len(), MAX_NEST + 1);
    }
}
