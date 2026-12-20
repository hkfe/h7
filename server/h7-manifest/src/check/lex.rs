//! A small Luau tokenizer: enough for the H7 lints, which look at names,
//! string literals and brackets. Comments are dropped; a malformed file
//! still gives tokens up to where it breaks (luau-analyze reports the
//! syntax error).

/// What a token is.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Tok {
    Name(String),
    /// A quoted or long string, with its escapes read.
    Str(String),
    /// A backtick string; its value is not known statically.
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
                '\\' => match self.bump() {
                    Some('a') => out.push('\u{7}'),
                    Some('b') => out.push('\u{8}'),
                    Some('f') => out.push('\u{c}'),
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some('v') => out.push('\u{b}'),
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
                    None => break,
                },
                c => out.push(c),
            }
        }
        out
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

    fn interp(&mut self) {
        self.bump();
        let mut depth = 0usize;
        while let Some(c) = self.bump() {
            match c {
                '\\' => {
                    self.bump();
                }
                '{' => depth += 1,
                '}' => depth = depth.saturating_sub(1),
                '`' if depth == 0 => break,
                _ => {}
            }
        }
    }
}

/// The tokens of `src`, comments dropped.
pub(crate) fn lex(src: &str) -> Vec<Token> {
    let mut lx = Lexer {
        chars: src.chars().collect(),
        i: 0,
        line: 1,
        col: 1,
    };
    let mut out = Vec::new();
    while let Some(c) = lx.peek(0) {
        let (line, col) = (lx.line, lx.col);
        let tok = if c.is_whitespace() {
            lx.bump();
            continue;
        } else if c == '-' && lx.peek(1) == Some('-') {
            lx.bump();
            lx.bump();
            match (lx.peek(0) == Some('[')).then(|| lx.long_open()).flatten() {
                Some(level) => {
                    lx.long_body(level);
                }
                None => {
                    while lx.peek(0).is_some_and(|c| c != '\n') {
                        lx.bump();
                    }
                }
            }
            continue;
        } else if c == '"' || c == '\'' {
            Tok::Str(lx.quoted(c))
        } else if c == '`' {
            lx.interp();
            Tok::Interp
        } else if c == '[' && lx.long_open().is_some() {
            let level = lx.long_open().unwrap_or(0);
            Tok::Str(lx.long_body(level))
        } else if c.is_ascii_alphabetic() || c == '_' {
            let mut name = String::new();
            while let Some(c) = lx
                .peek(0)
                .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
            {
                name.push(c);
                lx.bump();
            }
            Tok::Name(name)
        } else if c.is_ascii_digit() || (c == '.' && lx.peek(1).is_some_and(|d| d.is_ascii_digit()))
        {
            let mut num = String::new();
            while let Some(c) = lx.peek(0) {
                let exp_sign = (c == '+' || c == '-')
                    && num.ends_with(['e', 'E'])
                    && !num.starts_with("0x")
                    && !num.starts_with("0X");
                if c.is_ascii_alphanumeric() || c == '.' || c == '_' || exp_sign {
                    num.push(c);
                    lx.bump();
                } else {
                    break;
                }
            }
            Tok::Num(num)
        } else {
            let rest: String = lx.chars[lx.i..].iter().take(3).collect();
            let op = OPS
                .iter()
                .find(|op| rest.starts_with(**op))
                .map_or_else(|| c.to_string(), |op| (*op).to_string());
            for _ in 0..op.chars().count() {
                lx.bump();
            }
            Tok::Op(op)
        };
        out.push(Token { tok, line, col });
    }
    out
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
    fn unterminated_input_ends_cleanly() {
        assert_eq!(toks("\"abc"), [Tok::Str("abc".into())]);
        assert!(toks("--[[ open").is_empty());
        assert_eq!(toks("`a{"), [Tok::Interp]);
    }
}
