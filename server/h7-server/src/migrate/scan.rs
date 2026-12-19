//! What `h7 plugin migrate` needs from a parsed v1 source: every `a.b.c`
//! chain (called or not), every bare name, every string. Byte offsets
//! into the source, so the rewrite edits text and keeps comments and
//! layout as they were.

use full_moon::ast::{
    Ast, Call, Expression, FunctionArgs, FunctionCall, Index, Parameter, Prefix, Suffix, Var,
    VarExpression,
};
use full_moon::node::Node;
use full_moon::tokenizer::{TokenReference, TokenType};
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
}

#[derive(Debug)]
pub enum Next {
    Nothing,
    Call(CallArgs),
    /// A method call, `h7.x:y()`, a `["key"]` index, or a call without
    /// parentheses (`f "x"`, `f {}`).
    Other,
}

#[derive(Debug)]
pub struct CallArgs {
    /// The `(`.
    pub open: usize,
    /// The `)`.
    pub close: usize,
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
    Other,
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
}

pub fn scan(ast: &Ast) -> Scan {
    let mut scan = Scan::default();
    scan.visit_ast(ast);
    scan.chains.sort_by_key(|c| (c.start, c.end));
    scan.names.sort_by_key(|n| n.start);
    scan.strings.sort_by_key(|s| s.0);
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

fn arg(expression: &Expression) -> Arg {
    let kind = match expression {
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
        for suffix in suffixes {
            match suffix {
                Suffix::Index(Index::Dot { name, .. }) => match identifier(name) {
                    Some(field) => fields.push((field, end(name))),
                    None => {
                        next = Next::Other;
                        break;
                    }
                },
                Suffix::Call(Call::AnonymousCall(args)) => {
                    next = match args.as_ref() {
                        FunctionArgs::Parentheses {
                            parentheses,
                            arguments,
                        } => {
                            let (open, close) = parentheses.tokens();
                            Next::Call(CallArgs {
                                open: start(open),
                                close: start(close),
                                args: arguments.iter().map(arg).collect(),
                            })
                        }
                        _ => Next::Other,
                    };
                    break;
                }
                _ => {
                    next = Next::Other;
                    break;
                }
            }
        }
        // A chain ends where its call ends; otherwise at its last field.
        let end_at = match &next {
            Next::Call(call) => call.close + 1,
            Next::Nothing => fields.last().map_or(end(head_token), |f| f.1),
            Next::Other => end_at,
        };
        self.chains.push(Chain {
            start: start(head_token),
            end: end_at,
            head,
            head_end: end(head_token),
            fields,
            next,
        });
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

    fn visit_expression(&mut self, node: &Expression) {
        if let Expression::String(token) = node
            && let Some(text) = string(token)
        {
            self.strings.push((start(token), text));
        }
    }
}
