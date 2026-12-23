//! What `h7 plugin migrate` needs from a parsed v1 source: every `a.b.c`
//! chain (called or not), every bare name, every string, and every name
//! a function, `local` or `for` binds. Byte offsets into the source, so
//! the rewrite edits text and keeps comments and layout as they were.

use full_moon::ast::luau::{ConstAssignment, ConstFunction};
use full_moon::ast::{
    Assignment, Ast, Block, Call, CompoundAssignment, Expression, Field, FunctionArgs,
    FunctionBody, FunctionCall, FunctionDeclaration, GenericFor, Index, LastStmt, LocalAssignment,
    LocalFunction, NumericFor, Parameter, Prefix, Repeat, Stmt, Suffix, TableConstructor, Var,
    VarExpression,
};
use full_moon::node::Node;
use full_moon::tokenizer::{StringLiteralQuoteType, Token, TokenReference, TokenType};
use full_moon::visitors::Visitor;

/// `head.a.b(args)` or `head.a.b`: a name, then field names, then maybe a
/// call. Anything after the first call or method is not looked at.
#[derive(Debug)]
pub struct Chain {
    pub start: usize,
    pub end: usize,
    pub head: String,
    /// Where the head name ends.
    pub head_end: usize,
    /// The `.name` fields after the head, each with where it ends.
    pub fields: Vec<(String, usize)>,
    /// What follows the fields: a call with parentheses, another kind of
    /// call or index, or nothing.
    pub next: Next,
    /// After a call, the `.name` read from its result: the name, where it
    /// starts and where it ends.
    pub after: Option<(String, usize, usize)>,
    /// After a call, the `:name(...)` called on its result (as in
    /// `h7.spawn(f):await()`): the name, where it starts and ends.
    pub after_method: Option<(String, usize, usize)>,
    /// The chain is what an assignment (`=`, `+=`...) sets.
    pub assigned: bool,
}

#[derive(Debug)]
pub enum Next {
    Nothing,
    Call(CallArgs),
    /// A method call, `x.y:name(...)`: the name, and the arguments when
    /// they are in parentheses.
    Method(String, Option<CallArgs>),
    /// A `["key"]` index, or another suffix.
    Other,
}

/// A call's arguments. A call without parentheses (`f "x"`, `f {}`) has
/// one argument, and its `(` and `)` are empty ranges around it: an edit
/// that replaces them writes the parentheses.
#[derive(Debug)]
pub struct CallArgs {
    /// The `(`: where it starts and ends.
    pub open: (usize, usize),
    /// The `)`: where it starts and ends.
    pub close: (usize, usize),
    /// False for `f "x"` and `f {}`.
    pub paren: bool,
    pub args: Vec<Arg>,
}

#[derive(Debug)]
pub struct Arg {
    pub start: usize,
    pub end: usize,
    pub kind: ArgKind,
}

#[derive(Debug)]
pub enum ArgKind {
    /// A plain string literal: its value, escapes read.
    Str(String),
    /// `function(params) body end`.
    Func(Func),
    /// `{ ... }`: its fields in order.
    Table(Vec<TableField>),
    Other,
}

/// One field of a table constructor.
#[derive(Debug)]
pub struct TableField {
    /// `name = ...`: the name, where it starts and where it ends.
    pub key: Option<(String, usize, usize)>,
    /// `[expr] = ...`.
    pub computed: bool,
    pub value: Arg,
}

#[derive(Debug)]
pub struct Func {
    /// The parameter names (`...` as is).
    pub params: Vec<String>,
    /// The `(` and the `)` of the parameter list.
    pub params_open: usize,
    pub params_close: usize,
    /// From after the parameter list to the `end`.
    pub body: (usize, usize),
}

/// A name a function parameter, a `local` or a `for` binds, and the range
/// of source it is visible in.
#[derive(Debug)]
pub struct Binder {
    pub name: String,
    pub from: usize,
    pub to: usize,
    /// A function parameter (not a `local` or a `for` name).
    pub param: bool,
}

/// A name used as a value on its own: `x` in `f(x)` or `x = 1`.
#[derive(Debug)]
pub struct Name {
    pub start: usize,
    pub end: usize,
    pub name: String,
}

#[derive(Debug, Default)]
pub struct Scan {
    pub chains: Vec<Chain>,
    pub names: Vec<Name>,
    /// String literals: where, and their text.
    pub strings: Vec<(usize, String)>,
    /// Every name bound in the file, with where it is visible.
    pub binders: Vec<Binder>,
    /// Strings and comments that span lines: where they start and end.
    /// A line that starts inside one is not a line of code.
    pub long: Vec<(usize, usize)>,
    /// The file's own `return <values>` at its end: where it starts.
    pub returns: Option<usize>,
    /// Where each `...` used as a value is.
    pub varargs: Vec<usize>,
    /// The bodies of the functions that take `...`.
    pub vararg_fns: Vec<(usize, usize)>,
    /// Where the blocks being visited end.
    blocks: Vec<usize>,
    /// The assignment targets seen: where each starts and ends.
    targets: Vec<(usize, usize)>,
    /// Where the `repeat` whose block comes next ends: its `until` test
    /// sees the block's locals.
    repeat_end: Option<usize>,
    /// The function body next is a `function t:m()` method's: it binds
    /// an implicit `self`.
    method: bool,
}

pub fn scan(ast: &Ast) -> Scan {
    let mut scan = Scan::default();
    scan.visit_ast(ast);
    scan.returns = top_return(ast.nodes());
    for chain in &mut scan.chains {
        chain.assigned = scan.targets.contains(&(chain.start, chain.end));
    }
    scan.chains.sort_by_key(|c| (c.start, c.end));
    scan.names.sort_by_key(|n| n.start);
    scan.strings.sort_by_key(|s| s.0);
    scan.long.sort();
    scan
}

/// The first `return <values>` the file's own code runs: at its end, or
/// inside a top-level `if`, `do` or loop (not inside a function).
fn top_return(block: &Block) -> Option<usize> {
    for stmt in block.stmts() {
        let found = match stmt {
            Stmt::If(s) => top_return(s.block())
                .or_else(|| (s.else_if().into_iter().flatten()).find_map(|e| top_return(e.block())))
                .or_else(|| s.else_block().and_then(top_return)),
            Stmt::Do(s) => top_return(s.block()),
            Stmt::While(s) => top_return(s.block()),
            Stmt::Repeat(s) => top_return(s.block()),
            Stmt::NumericFor(s) => top_return(s.block()),
            Stmt::GenericFor(s) => top_return(s.block()),
            _ => None,
        };
        if found.is_some() {
            return found;
        }
    }
    match block.last_stmt() {
        Some(LastStmt::Return(r)) if !r.returns().is_empty() => Some(start(r)),
        _ => None,
    }
}

fn start(node: &impl Node) -> usize {
    node.start_position().map_or(0, |p| p.bytes())
}

fn end(node: &impl Node) -> usize {
    node.end_position().map_or(0, |p| p.bytes())
}

fn identifier(token: &TokenReference) -> Option<String> {
    match token.token_type() {
        TokenType::Identifier { identifier } => Some(identifier.to_string()),
        _ => None,
    }
}

/// A string literal's value: escapes read; a long string as written,
/// less the newline right after its `[[`.
fn string(token: &TokenReference) -> Option<String> {
    match token.token_type() {
        TokenType::StringLiteral {
            literal,
            quote_type: StringLiteralQuoteType::Brackets,
            ..
        } => {
            let text = literal.as_str();
            let text = (text.strip_prefix("\r\n"))
                .or_else(|| text.strip_prefix('\n'))
                .unwrap_or(text);
            Some(text.to_string())
        }
        TokenType::StringLiteral { literal, .. } => Some(unescape(literal.as_str())),
        _ => None,
    }
}

/// A quoted Luau string's text with its escapes read. `\ddd` and `\xNN`
/// are bytes, so a UTF-8 character written as escapes reads as itself.
fn unescape(raw: &str) -> String {
    fn push(out: &mut Vec<u8>, c: char) {
        let mut buf = [0; 4];
        out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
    }
    let mut out: Vec<u8> = Vec::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            push(&mut out, c);
            continue;
        }
        let Some(e) = chars.next() else {
            out.push(b'\\');
            break;
        };
        match e {
            'n' | '\n' => out.push(b'\n'),
            '\r' => {
                out.push(b'\n');
                chars.next_if_eq(&'\n');
            }
            't' => out.push(b'\t'),
            'r' => out.push(b'\r'),
            'a' => out.push(7),
            'b' => out.push(8),
            'f' => out.push(12),
            'v' => out.push(11),
            'z' => while chars.next_if(|c| c.is_whitespace()).is_some() {},
            'x' => {
                let hex: String = (0..2)
                    .filter_map(|_| chars.next_if(char::is_ascii_hexdigit))
                    .collect();
                out.push(u8::from_str_radix(&hex, 16).unwrap_or(0));
            }
            'u' if chars.next_if_eq(&'{').is_some() => {
                let hex: String =
                    std::iter::from_fn(|| chars.next_if(char::is_ascii_hexdigit)).collect();
                chars.next_if_eq(&'}');
                let code = u32::from_str_radix(&hex, 16).unwrap_or(0xfffd);
                push(&mut out, char::from_u32(code).unwrap_or('\u{fffd}'));
            }
            d if d.is_ascii_digit() => {
                let mut code = d.to_digit(10).unwrap_or(0);
                for _ in 0..2 {
                    match chars.next_if(char::is_ascii_digit) {
                        Some(d) => code = code * 10 + d.to_digit(10).unwrap_or(0),
                        None => break,
                    }
                }
                out.push(u8::try_from(code).unwrap_or(b'?'));
            }
            other => push(&mut out, other),
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn call_args(args: &FunctionArgs) -> Option<CallArgs> {
    let one = |arg: Arg| CallArgs {
        open: (arg.start, arg.start),
        close: (arg.end, arg.end),
        paren: false,
        args: vec![arg],
    };
    match args {
        FunctionArgs::Parentheses {
            parentheses,
            arguments,
        } => {
            let (open, close) = parentheses.tokens();
            Some(CallArgs {
                open: (start(open), end(open)),
                close: (start(close), end(close)),
                paren: true,
                args: arguments.iter().map(arg).collect(),
            })
        }
        FunctionArgs::String(token) => Some(one(Arg {
            start: start(token),
            end: end(token),
            kind: string(token).map_or(ArgKind::Other, ArgKind::Str),
        })),
        FunctionArgs::TableConstructor(table) => Some(one(Arg {
            start: start(table),
            end: end(table),
            kind: table_kind(table),
        })),
        _ => None,
    }
}

fn table_kind(table: &TableConstructor) -> ArgKind {
    ArgKind::Table(
        table
            .fields()
            .iter()
            .filter_map(|field| match field {
                Field::NameKey { key, value, .. } => Some(TableField {
                    key: identifier(key).map(|k| (k, start(key), end(key))),
                    computed: false,
                    value: arg(value),
                }),
                // `["slot"] = ...` is the key `slot`: its range is the
                // brackets, so a rename writes a plain name over them.
                Field::ExpressionKey {
                    brackets,
                    key,
                    value,
                    ..
                } => {
                    let literal = match &**key {
                        Expression::String(token) => string(token),
                        _ => None,
                    };
                    let (open, close) = brackets.tokens();
                    Some(TableField {
                        computed: literal.is_none(),
                        key: literal.map(|k| (k, start(open), end(close))),
                        value: arg(value),
                    })
                }
                Field::NoKey(value) => Some(TableField {
                    key: None,
                    computed: false,
                    value: arg(value),
                }),
                _ => None,
            })
            .collect(),
    )
}

fn arg(expression: &Expression) -> Arg {
    let kind = match expression {
        Expression::TableConstructor(table) => table_kind(table),
        Expression::String(token) => string(token).map_or(ArgKind::Other, ArgKind::Str),
        Expression::Function(function) => {
            let body = function.body();
            let (open, close) = body.parameters_parentheses().tokens();
            let params = body
                .parameters()
                .iter()
                .map(|p| match p {
                    Parameter::Name(token) => identifier(token).unwrap_or_default(),
                    _ => "...".to_string(),
                })
                .collect();
            ArgKind::Func(Func {
                params,
                params_open: start(open),
                params_close: start(close),
                body: (end(close), start(body.end_token())),
            })
        }
        _ => ArgKind::Other,
    };
    Arg {
        start: start(expression),
        end: end(expression),
        kind,
    }
}

impl Scan {
    fn chain<'a>(
        &mut self,
        prefix: &Prefix,
        suffixes: impl Iterator<Item = &'a Suffix>,
        end_at: usize,
    ) {
        let Prefix::Name(head_token) = prefix else {
            return;
        };
        let Some(head) = identifier(head_token) else {
            return;
        };
        let mut fields = Vec::new();
        let mut next = Next::Nothing;
        let mut after = None;
        let mut suffixes = suffixes;
        for suffix in suffixes.by_ref() {
            match suffix {
                Suffix::Index(Index::Dot { name, .. }) => match identifier(name) {
                    Some(field) => fields.push((field, end(name))),
                    None => {
                        next = Next::Other;
                        break;
                    }
                },
                Suffix::Call(Call::AnonymousCall(args)) => {
                    next = call_args(args).map_or(Next::Other, Next::Call);
                    break;
                }
                Suffix::Call(Call::MethodCall(method)) => {
                    next = match identifier(method.name()) {
                        Some(name) => Next::Method(name, call_args(method.args())),
                        None => Next::Other,
                    };
                    break;
                }
                _ => {
                    next = Next::Other;
                    break;
                }
            }
        }
        let mut after_method = None;
        if let Next::Call(_) = next {
            match suffixes.next() {
                Some(Suffix::Index(Index::Dot { name, .. })) => {
                    after = identifier(name).map(|n| (n, start(name), end(name)));
                }
                Some(Suffix::Call(Call::MethodCall(method))) => {
                    let name = method.name();
                    after_method = identifier(name).map(|n| (n, start(name), end(name)));
                }
                _ => {}
            }
        }
        // A chain ends where its call ends; otherwise at its last field.
        let end_at = match &next {
            Next::Call(call) => call.close.1,
            Next::Nothing => fields.last().map_or(end(head_token), |f| f.1),
            Next::Method(..) | Next::Other => end_at,
        };
        self.chains.push(Chain {
            start: start(head_token),
            end: end_at,
            head,
            head_end: end(head_token),
            fields,
            next,
            after,
            after_method,
            assigned: false,
        });
    }

    fn bind(&mut self, name: &TokenReference, from: usize, to: usize, param: bool) {
        if let Some(name) = identifier(name) {
            self.binders.push(Binder {
                name,
                from,
                to,
                param,
            });
        }
    }

    /// A token that spans lines.
    fn long_token(&mut self, token: &Token) {
        if token.start_position().line() != token.end_position().line() {
            let (from, to) = (token.start_position().bytes(), token.end_position().bytes());
            self.long.push((from, to));
        }
    }

    /// Where the innermost block being visited ends.
    fn block_end(&self) -> usize {
        self.blocks.last().copied().unwrap_or(usize::MAX)
    }
}

impl Visitor for Scan {
    fn visit_function_call(&mut self, node: &FunctionCall) {
        self.chain(node.prefix(), node.suffixes(), end(node));
    }

    fn visit_var_expression(&mut self, node: &VarExpression) {
        self.chain(node.prefix(), node.suffixes(), end(node));
    }

    fn visit_var(&mut self, node: &Var) {
        if let Var::Name(token) = node
            && let Some(name) = identifier(token)
        {
            self.names.push(Name {
                start: start(token),
                end: end(token),
                name,
            });
        }
    }

    fn visit_block(&mut self, node: &Block) {
        let end = self.repeat_end.take().unwrap_or_else(|| end(node));
        self.blocks.push(end);
    }

    fn visit_repeat(&mut self, node: &Repeat) {
        self.repeat_end = Some(end(node));
    }

    fn visit_block_end(&mut self, _node: &Block) {
        self.blocks.pop();
    }

    fn visit_function_body(&mut self, node: &FunctionBody) {
        let (_, close) = node.parameters_parentheses().tokens();
        let body = (end(close), start(node.end_token()));
        if std::mem::take(&mut self.method) {
            self.binders.push(Binder {
                name: "self".into(),
                from: body.0,
                to: body.1,
                param: true,
            });
        }
        for p in node.parameters() {
            match p {
                Parameter::Name(token) => self.bind(token, body.0, body.1, true),
                Parameter::Ellipsis(_) => self.vararg_fns.push(body),
                _ => {}
            }
        }
    }

    fn visit_function_declaration(&mut self, node: &FunctionDeclaration) {
        self.method = node.name().method_name().is_some();
    }

    fn visit_assignment(&mut self, node: &Assignment) {
        for var in node.variables() {
            self.targets.push((start(var), end(var)));
        }
    }

    fn visit_compound_assignment(&mut self, node: &CompoundAssignment) {
        self.targets.push((start(node.lhs()), end(node.lhs())));
    }

    fn visit_local_assignment(&mut self, node: &LocalAssignment) {
        let (from, to) = (end(node), self.block_end());
        for name in node.names() {
            self.bind(name, from, to, false);
        }
    }

    /// `const x = ...`: bound as a `local` is.
    fn visit_const_assignment(&mut self, node: &ConstAssignment) {
        let (from, to) = (end(node), self.block_end());
        for name in node.names() {
            self.bind(name, from, to, false);
        }
    }

    fn visit_const_function(&mut self, node: &ConstFunction) {
        let to = self.block_end();
        self.bind(node.name(), start(node), to, false);
    }

    fn visit_local_function(&mut self, node: &LocalFunction) {
        let to = self.block_end();
        self.bind(node.name(), start(node), to, false);
    }

    fn visit_generic_for(&mut self, node: &GenericFor) {
        for name in node.names() {
            self.bind(name, end(node.do_token()), end(node), false);
        }
    }

    fn visit_numeric_for(&mut self, node: &NumericFor) {
        self.bind(
            node.index_variable(),
            end(node.do_token()),
            end(node),
            false,
        );
    }

    fn visit_string_literal(&mut self, token: &Token) {
        self.long_token(token);
    }

    fn visit_multi_line_comment(&mut self, token: &Token) {
        self.long_token(token);
    }

    fn visit_interpolated_string_segment(&mut self, token: &Token) {
        self.long_token(token);
    }

    /// `f "text"`: a string passed without parentheses.
    fn visit_function_args(&mut self, node: &FunctionArgs) {
        if let FunctionArgs::String(token) = node
            && let Some(text) = string(token)
        {
            self.strings.push((start(token), text));
        }
    }

    fn visit_expression(&mut self, node: &Expression) {
        if let Expression::String(token) = node
            && let Some(text) = string(token)
        {
            self.strings.push((start(token), text));
        }
        if let Expression::Symbol(token) = node
            && token.token().to_string() == "..."
        {
            self.varargs.push(start(token));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::unescape;

    #[test]
    fn escapes_are_read() {
        assert_eq!(unescape(r#"a\"b\\c\n"#), "a\"b\\c\n");
        assert_eq!(unescape(r"\x41\65\u{e9}\z   x"), "AAéx");
        assert_eq!(unescape(r"tab\tend\"), "tab\tend\\");
        // A UTF-8 character written as byte escapes is that character.
        assert_eq!(unescape(r"Caf\xC3\xA9 \195\169"), "Café é");
        assert_eq!(unescape("déjà"), "déjà");
    }
}
