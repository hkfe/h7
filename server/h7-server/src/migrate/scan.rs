//! What `h7 plugin migrate` needs from a parsed v1 source: every `a.b.c`
//! chain (called or not), every bare name, every string, and every name
//! a function, `local` or `for` binds. Byte offsets into the source, so
//! the rewrite edits text and keeps comments and layout as they were.

use full_moon::ast::{
    Ast, Block, Call, Expression, Field, FunctionArgs, FunctionBody, FunctionCall, GenericFor,
    Index, LocalAssignment, LocalFunction, NumericFor, Parameter, Prefix, Suffix, TableConstructor,
    Var, VarExpression,
};
use full_moon::node::Node;
use full_moon::tokenizer::{Token, TokenReference, TokenType};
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
    /// A plain string literal (its text, escapes left as written).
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
    /// Where the blocks being visited end.
    blocks: Vec<usize>,
}

pub fn scan(ast: &Ast) -> Scan {
    let mut scan = Scan::default();
    scan.visit_ast(ast);
    scan.chains.sort_by_key(|c| (c.start, c.end));
    scan.names.sort_by_key(|n| n.start);
    scan.strings.sort_by_key(|s| s.0);
    scan.long.sort();
    scan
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

fn string(token: &TokenReference) -> Option<String> {
    match token.token_type() {
        TokenType::StringLiteral { literal, .. } => Some(literal.to_string()),
        _ => None,
    }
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
                Field::ExpressionKey { value, .. } => Some(TableField {
                    key: None,
                    computed: true,
                    value: arg(value),
                }),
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
        self.blocks.push(end(node));
    }

    fn visit_block_end(&mut self, _node: &Block) {
        self.blocks.pop();
    }

    fn visit_function_body(&mut self, node: &FunctionBody) {
        let (_, close) = node.parameters_parentheses().tokens();
        let body = (end(close), start(node.end_token()));
        for p in node.parameters() {
            if let Parameter::Name(token) = p {
                self.bind(token, body.0, body.1, true);
            }
        }
    }

    fn visit_local_assignment(&mut self, node: &LocalAssignment) {
        let (from, to) = (end(node), self.block_end());
        for name in node.names() {
            self.bind(name, from, to, false);
        }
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

    fn visit_expression(&mut self, node: &Expression) {
        if let Expression::String(token) = node
            && let Some(text) = string(token)
        {
            self.strings.push((start(token), text));
        }
    }
}
