//! A freshly constructed, parameter-only draft for opt-in history. No connection,
//! bound values, original trivia, or formatted fallback is available to this API.

use std::collections::{BTreeMap, HashSet};
use std::ops::Range;

use datastratum_core::{HistoryStatementKind as Kind, MAX_EDITOR_BINDINGS};
use pgtk_sql::ast::dml::select::FlatGroupByItem;
use pgtk_sql::ast::dml::values::FlatSelectClause;
use pgtk_sql::ast::shared::expr::FlatExpr;
use pgtk_sql::ast::shared::with_clause::FlatWithBody;
use pgtk_sql::ast::{FlatStatement, Statement as Ast};
use pgtk_sql::{FlatAst, NodeRef, TokenKind};

use crate::source::{Source, Token};
use crate::{Scope, Statement, plan};

pub use datastratum_core::MAX_HISTORY_TEMPLATE_BYTES;

/// Classify one immutable command and optionally return a new editable draft.
/// Identifiers, authored bind keys and SQL structure are visible in a draft.
/// Values are never accepted by this API. Unsupported syntax keeps only its kind.
/// Ordinary scalar constants get fresh, unbound names. Predicates and native
/// casts are structural. Utilities, credential-related names, positional sorting
/// or grouping, uncertain input types and oversized drafts have no template.
pub fn history_template(statement: &Statement) -> (Kind, Option<String>) {
    project(statement).unwrap_or((Kind::Other, None))
}

type Tree<'a> = FlatAst<'a, FlatStatement>;

fn project(statement: &Statement) -> Option<(Kind, Option<String>)> {
    let source = Source::new(statement.sql()).ok()?;
    let first = source
        .tokens
        .iter()
        .position(|t| t.kind != TokenKind::SEMI)?;
    let last = source
        .tokens
        .iter()
        .rposition(|t| t.kind != TokenKind::SEMI)?;
    let tokens = &source.tokens[first..=last];
    let start = tokens[0].span.start;
    let text = &source.text[start..tokens.last()?.span.end];
    let lexed = pgtk_sql::lex(text);
    let mut input = lexed.input();
    let tree = Ast::parse_flat(&mut input).ok()?;
    if !input.is_eof() {
        return None;
    }
    let kind = match &tree[tree.root()] {
        FlatStatement::Query(body) => query_kind(&tree, &tree[tree[*body].clause]),
        FlatStatement::With(with) => match &tree[tree[*with].body] {
            FlatWithBody::Query(body) => query_kind(&tree, &tree[tree[*body].clause]),
            FlatWithBody::Insert(_) => Kind::Insert,
            FlatWithBody::Update(_) => Kind::Update,
            FlatWithBody::Delete(_) => Kind::Delete,
            FlatWithBody::Merge(_) => Kind::Merge,
        },
        FlatStatement::Insert(_) => Kind::Insert,
        FlatStatement::Update(_) => Kind::Update,
        FlatStatement::Delete(_) => Kind::Delete,
        FlatStatement::Merge(_) => Kind::Merge,
        _ => Kind::Other,
    };
    let template = if kind == Kind::Other {
        None
    } else {
        render(statement, &tree, &source, tokens, start)
    };
    Some((kind, template))
}

fn query_kind<'a>(tree: &'a Tree<'_>, mut clause: &'a FlatSelectClause) -> Kind {
    loop {
        match clause {
            FlatSelectClause::Values(_) => return Kind::Values,
            FlatSelectClause::Parens(group) => {
                clause = &tree[tree[tree[tree[*group].inner].body].clause];
            }
            FlatSelectClause::Select(_)
            | FlatSelectClause::Union(..)
            | FlatSelectClause::Except(..)
            | FlatSelectClause::Intersect(..) => return Kind::Select,
            FlatSelectClause::Table(_) => return Kind::Other,
        }
    }
}

enum Site {
    Value(&'static str),
    Predicate,
}

/// Record replacements by grammar-owned byte extent. A token containing a value
/// outside one of these sites (e.g. numeric type precision) cannot enter a draft.
fn sites(
    tree: &Tree<'_>,
    source: &Source<'_>,
    start: usize,
) -> Option<BTreeMap<usize, (usize, Site)>> {
    let mut sites = BTreeMap::new();
    let mut pending = vec![(tree.root_ref(), false)];
    while let Some((node, mut needs_known_type)) = pending.pop() {
        let (span, site) = match node {
            NodeRef::Expr(handle) => {
                let span = tree.span(handle)?.range();
                let range = start + span.start..start + span.end;
                let cast = match &tree[handle] {
                    FlatExpr::IntegerLit(_) | FlatExpr::NumericLit(_) => {
                        numeric_cast(&source.text[range.clone()], false)
                    }
                    FlatExpr::Neg(inner) | FlatExpr::Pos(inner)
                        if matches!(
                            tree[*inner],
                            FlatExpr::IntegerLit(_) | FlatExpr::NumericLit(_)
                        ) =>
                    {
                        let magnitude = tree.span(*inner)?.range();
                        numeric_cast(
                            &source.text[start + magnitude.start..start + magnitude.end],
                            matches!(tree[handle], FlatExpr::Neg(_)),
                        )
                    }
                    FlatExpr::BoolTrue | FlatExpr::BoolFalse => "::pg_catalog.bool",
                    FlatExpr::Null
                    | FlatExpr::StringLit(_)
                    | FlatExpr::EscapeStringLit(_)
                    | FlatExpr::DollarStringLit(_)
                    | FlatExpr::UnicodeStringLit(_) => {
                        if needs_known_type {
                            return None;
                        }
                        ""
                    }
                    FlatExpr::CastFunc(_)
                    | FlatExpr::TimestampLit(_)
                    | FlatExpr::TimeLit(_)
                    | FlatExpr::IntervalLit(_) => typed_constant(source, &range)?,
                    FlatExpr::BitStringLit(_) | FlatExpr::HexStringLit(_) => return None,
                    expr => {
                        // Unknown string constants and SQL NULL may be accepted
                        // where PostgreSQL cannot determine an external parameter
                        // type (e.g. a polymorphic function, record, or IS NULL).
                        // An explicit simple cast supplies the missing input type.
                        needs_known_type = match expr {
                            FlatExpr::RowExpr(_)
                            | FlatExpr::ImplicitRow(_)
                            | FlatExpr::BoolTest(..)
                            | FlatExpr::Notnull(_)
                            | FlatExpr::Isnull(_)
                            | FlatExpr::JsonObject(_)
                            | FlatExpr::JsonArray(_)
                            | FlatExpr::JsonObjectAgg(_)
                            | FlatExpr::JsonArrayAgg(_) => true,
                            FlatExpr::Cast(child, _) if unknown_leaf(tree, &tree[*child]) => false,
                            FlatExpr::CastCall(call)
                                if unknown_leaf(tree, &tree[tree[tree[*call].inner].value]) =>
                            {
                                false
                            }
                            _ => needs_known_type,
                        };
                        pgtk_sql::children(tree, node, &mut |child| {
                            pending.push((child, needs_known_type))
                        });
                        continue;
                    }
                };
                (range, Site::Value(cast))
            }
            NodeRef::BoolTestKind(handle) => {
                let span = tree.span(handle)?.range();
                // IS [NOT] TRUE/FALSE/NULL is a predicate, not an editable operand.
                let tokens = source.tokens_in(&(start + span.start..start + span.end));
                (tokens.last()?.span.clone(), Site::Predicate)
            }
            NodeRef::OrderByItem(item) if ordinal(tree, &tree[tree[item].expr]) => return None,
            NodeRef::Alias(alias) => {
                // Output aliases can be arbitrary display text. Keep ordinary
                // alias names, but withhold user-authored quoted phrases.
                let span = tree.span(alias)?.range();
                let tokens = source.tokens_in(&(start + span.start..start + span.end));
                let label = &source.text[tokens.last()?.span.clone()];
                if label.starts_with('"') && label.chars().any(|c| c.is_whitespace() || c == '-') {
                    return None;
                }
                continue;
            }
            NodeRef::GroupByItem(item) => {
                match &tree[item] {
                    FlatGroupByItem::Expr(expr) if !ordinal(tree, &tree[*expr]) => {}
                    _ => return None,
                }
                pgtk_sql::children(tree, node, &mut |child| {
                    pending.push((child, needs_known_type))
                });
                continue;
            }
            NodeRef::FunctionCallOpen(call) => {
                let at = start + tree.span(call)?.range().start;
                let before = source.tokens.partition_point(|t| t.span.end <= at);
                let prefix = &source.tokens[..before];
                let (name, qualifier) = prefix.split_last()?;
                if qualifier.last().is_some_and(|t| t.kind == TokenKind::DOT) {
                    let schema = qualifier.get(qualifier.len().checked_sub(2)?)?;
                    if !source.text[schema.span.clone()].eq_ignore_ascii_case("pg_catalog")
                        || qualifier
                            .iter()
                            .rev()
                            .nth(2)
                            .is_some_and(|t| t.kind == TokenKind::DOT)
                    {
                        return None;
                    }
                }
                // A generic SELECT can invoke arbitrary application or server
                // administrative functions. Only template familiar names; their
                // SQL resolution remains with the current PostgreSQL session.
                if !matches!(
                    source.text[name.span.clone()].to_ascii_lowercase().as_str(),
                    "count"
                        | "sum"
                        | "avg"
                        | "min"
                        | "max"
                        | "abs"
                        | "round"
                        | "floor"
                        | "ceil"
                        | "length"
                        | "char_length"
                        | "octet_length"
                        | "lower"
                        | "upper"
                        | "btrim"
                        | "ltrim"
                        | "rtrim"
                        | "now"
                        | "pg_typeof"
                        | "row_to_json"
                        | "generate_series"
                ) {
                    return None;
                }
                continue;
            }
            NodeRef::FunctionCallBody(_) => {
                pgtk_sql::children(tree, node, &mut |child| pending.push((child, true)));
                continue;
            }
            NodeRef::SelectIntoClause(_)
            | NodeRef::SelectDistinctOn(_)
            | NodeRef::SelectDistinctOnTargets(_)
            | NodeRef::CycleClause(_)
            | NodeRef::FunctionTypedLiteralTail(_)
            | NodeRef::TypePrecision(_)
            | NodeRef::IconstPrecision(_) => return None,
            _ => {
                pgtk_sql::children(tree, node, &mut |child| {
                    pending.push((child, needs_known_type))
                });
                continue;
            }
        };
        if sites.insert(span.start, (span.end, site)).is_some() {
            return None;
        }
    }
    Some(sites)
}

fn ordinal<'a>(tree: &'a Tree<'_>, mut expr: &'a FlatExpr) -> bool {
    loop {
        match expr {
            FlatExpr::Parenthesized(group) if tree[*group].indirection.is_none() => {
                expr = &tree[tree[*group].expr];
            }
            FlatExpr::Neg(inner) | FlatExpr::Pos(inner) => expr = &tree[*inner],
            FlatExpr::IntegerLit(_)
            | FlatExpr::NumericLit(_)
            | FlatExpr::BoolTrue
            | FlatExpr::BoolFalse => return true,
            expr if unknown_leaf(tree, expr) => return true,
            _ => return false,
        }
    }
}

fn unknown_leaf<'a>(tree: &'a Tree<'_>, mut expr: &'a FlatExpr) -> bool {
    while let FlatExpr::Parenthesized(group) = expr {
        if tree[*group].indirection.is_some() {
            return false;
        }
        expr = &tree[tree[*group].expr];
    }
    matches!(
        expr,
        FlatExpr::Null
            | FlatExpr::StringLit(_)
            | FlatExpr::EscapeStringLit(_)
            | FlatExpr::DollarStringLit(_)
            | FlatExpr::UnicodeStringLit(_)
    )
}

fn typed_constant(source: &Source<'_>, range: &Range<usize>) -> Option<&'static str> {
    let (literal, name) = source.tokens_in(range).split_last()?;
    if !matches!(
        literal.kind,
        TokenKind::StringLit
            | TokenKind::StringLitSequence
            | TokenKind::DollarStringLit
            | TokenKind::EscapeStringLit
            | TokenKind::UnicodeStringLit
    ) || name.len() > 4
    {
        return None;
    }
    let words: Vec<_> = name
        .iter()
        .map(|t| source.text[t.span.clone()].to_ascii_lowercase())
        .collect();
    let words: Vec<_> = words.iter().map(String::as_str).collect();
    match words.as_slice() {
        // DATE can be an unqualified type name in the server's search path.
        ["date"] => Some("::date"),
        ["timestamp"] | ["timestamp", "without", "time", "zone"] => Some("::pg_catalog.timestamp"),
        ["timestamp", "with", "time", "zone"] => Some("::pg_catalog.timestamptz"),
        ["time"] | ["time", "without", "time", "zone"] => Some("::pg_catalog.time"),
        ["time", "with", "time", "zone"] => Some("::pg_catalog.timetz"),
        ["interval"] => Some("::pg_catalog.interval"),
        _ => None,
    }
}

/// PostgreSQL's scanner chooses int4, then int8, then numeric for integral
/// constants. Keep that overload resolution, including signed minima.
fn numeric_cast(magnitude: &str, negative: bool) -> &'static str {
    let cleaned = magnitude.replace('_', "");
    let (digits, radix) = match cleaned.as_bytes().get(0..2) {
        Some(b"0x" | b"0X") => (&cleaned[2..], 16),
        Some(b"0o" | b"0O") => (&cleaned[2..], 8),
        Some(b"0b" | b"0B") => (&cleaned[2..], 2),
        _ => (cleaned.as_str(), 10),
    };
    match u64::from_str_radix(digits, radix) {
        Ok(v) if v <= i32::MAX as u64 + u64::from(negative) => "::pg_catalog.int4",
        Ok(v) if v <= i64::MAX as u64 + u64::from(negative) => "::pg_catalog.int8",
        _ => "::pg_catalog.numeric",
    }
}

fn render(
    statement: &Statement,
    tree: &Tree<'_>,
    source: &Source<'_>,
    tokens: &[Token],
    start: usize,
) -> Option<String> {
    let mut sites = sites(tree, source, start)?;
    let mut taken: HashSet<_> = statement.parameters().iter().cloned().collect();
    let mut expected = Vec::new();
    let mut authored = statement.parameter_occurrences().iter();
    let mut number = 1;
    let mut draft = String::new();
    let mut compact_seams = Vec::new();
    let mut index = 0;
    while let Some(token) = tokens.get(index) {
        let raw = &source.text[token.span.clone()];
        let mut end = index + 1;
        let piece = match sites.remove(&token.span.start) {
            Some((bound, Site::Value(cast))) => {
                while tokens.get(end - 1)?.span.end < bound {
                    end += 1;
                }
                if tokens[end - 1].span.end != bound || taken.len() >= MAX_EDITOR_BINDINGS {
                    return None;
                }
                let key = loop {
                    let key = format!(":history_value_{number}");
                    number += 1;
                    if taken.insert(key.clone()) {
                        break key;
                    }
                };
                // A bare :key inside PostgreSQL subscripts can be a slice
                // separator. Explicit expression parentheses also disambiguate
                // a new value immediately beside a SQL/JSON key separator.
                let previous = index.checked_sub(1).map(|i| tokens[i].kind);
                let next = tokens.get(end).map(|t| t.kind);
                let piece = if matches!(previous, Some(TokenKind::LBRACKET | TokenKind::COLON))
                    || next == Some(TokenKind::COLON)
                {
                    format!("({key}{cast})")
                } else {
                    format!("{key}{cast}")
                };
                expected.push(key);
                piece
            }
            Some((bound, Site::Predicate)) if bound == token.span.end => raw.to_owned(),
            Some(_) => return None,
            None if token.kind == TokenKind::DollarNum => {
                let occurrence = authored.next()?;
                if raw[1..].parse::<usize>().ok()? != occurrence.index + 1 {
                    return None;
                }
                let key = statement.parameters().get(occurrence.index)?;
                if sensitive(key) {
                    return None;
                }
                expected.push(key.clone());
                key.clone()
            }
            None if raw.len() <= MAX_HISTORY_TEMPLATE_BYTES && structural(token.kind, raw) => {
                raw.to_owned()
            }
            None => return None,
        };
        let space = index > 0
            && !matches!(
                token.kind,
                TokenKind::COMMA
                    | TokenKind::DOT
                    | TokenKind::RPAREN
                    | TokenKind::RBRACKET
                    | TokenKind::COLONCOLON
            )
            && !matches!(
                tokens[index - 1].kind,
                TokenKind::DOT | TokenKind::LPAREN | TokenKind::LBRACKET | TokenKind::COLONCOLON
            );
        if draft.len() + usize::from(space) + piece.len() > MAX_HISTORY_TEMPLATE_BYTES {
            return None;
        }
        if space {
            draft.push(' ');
        } else if index > 0 {
            compact_seams.push(draft.len());
        }
        draft.push_str(&piece);
        index = end;
    }
    if !sites.is_empty() || authored.next().is_some() {
        return None;
    }
    // Spacing a dotted name or cast compactly must never combine two original
    // structural pieces into a new operator, token or comment.
    let normalized = Source::new(&draft).ok()?;
    if !normalized.comments.is_empty() || compact_seams.iter().any(|&i| !normalized.safe_cut(i)) {
        return None;
    }
    let checked = plan(&draft, 0, 0, Scope::All).ok()?;
    let [checked] = checked.as_slice() else {
        return None;
    };
    let reparsed = checked
        .parameter_occurrences()
        .iter()
        .map(|o| &checked.parameters()[o.index]);
    reparsed.eq(expected.iter()).then_some(draft)
}

/// Copy only simple names and structural tokens. Every literal must have had
/// a permitted grammar site, including NULL and booleans. Quoted expression
/// text, unusual aliases and Unicode-escape identifier syntax are withheld.
fn structural(kind: TokenKind, raw: &str) -> bool {
    if matches!(
        kind,
        TokenKind::TRUE
            | TokenKind::FALSE
            | TokenKind::NULL
            | TokenKind::IntegerLit
            | TokenKind::NumericLit
            | TokenKind::BitStringLit
            | TokenKind::HexStringLit
            | TokenKind::StringLit
            | TokenKind::StringLitSequence
            | TokenKind::DollarStringLit
            | TokenKind::EscapeStringLit
            | TokenKind::UnicodeStringLit
            | TokenKind::SEMI
            | TokenKind::LexicalError
    ) {
        return false;
    }
    if raw.starts_with('"') {
        return raw
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .is_some_and(|name| {
                name.len() <= 63
                    && !sensitive(name)
                    && name
                        .chars()
                        .all(|c| c.is_alphanumeric() || matches!(c, '_' | ' ' | '-'))
            });
    }
    if raw.starts_with(|c: char| c.is_alphabetic() || c == '_') {
        return raw.len() <= 63
            && !sensitive(raw)
            && raw
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '$'));
    }
    raw.bytes().all(|c| b"(),.[]:+-*/%=<>!~@#^&|?".contains(&c))
}

fn sensitive(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        "password",
        "passwd",
        "credential",
        "secret",
        "token",
        "api_key",
        "apikey",
        "private_key",
        "privatekey",
        "dblink",
        "set_config",
        "pg_authid",
        "pg_shadow",
    ]
    .iter()
    .any(|word| lower.contains(word))
}
