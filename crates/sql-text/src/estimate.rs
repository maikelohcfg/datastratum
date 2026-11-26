use pgtk_sql::TokenKind;
use pgtk_sql::ast::Statement as Ast;
use pgtk_sql::ast::dml::select::SelectIntoClause;
use pgtk_sql::document::parse_sql;
use recursa::{TotalVisitor, Visit, VisitBreak, Visitor};
use std::ops::ControlFlow;

use crate::{Error, Scope, Statement, plan, source::Source};

/// Establish an immutable, single plannable source command before the native
/// prefix is added. Empty commands and comments outside it are never dispatched.
pub fn plan_estimate(sql: &str, start: u32, end: u32, scope: Scope) -> Result<Statement, Error> {
    if scope == Scope::All {
        return Err(Error::EstimateScope);
    }
    let mut statements = plan(sql, start, end, scope)?;
    if statements.len() != 1 {
        return Err(Error::EstimateScope);
    }
    let mut statement = statements.pop().expect("single planned statement");
    let source = Source::new(statement.sql())?;
    let mut body = source
        .tokens
        .iter()
        .filter(|token| token.kind != TokenKind::SEMI);
    let first = body.next().ok_or(Error::EstimateScope)?;
    let last = body.next_back().unwrap_or(first);
    let core = first.span.start..last.span.end;
    let tokens = source.tokens_in(&core);
    if tokens.iter().any(|token| token.kind == TokenKind::SEMI) {
        return Err(Error::EstimateScope);
    }
    let query = &source.text[core];
    let parsed = parse_sql(query).map_err(|_| Error::EstimateScope)?;
    let ast = parsed
        .items()
        .next()
        .and_then(|s| s.ast().statement.as_ref())
        .ok_or(Error::EstimateScope)?;
    if !matches!(
        ast,
        Ast::Query(_)
            | Ast::With(_)
            | Ast::Insert(_)
            | Ast::Update(_)
            | Ast::Delete(_)
            | Ast::Merge(_)
    ) {
        return Err(Error::EstimateScope);
    }
    // The grammar visitor distinguishes INTO clauses at any query depth from
    // column names, aliases and the required keywords of INSERT and MERGE.
    if tokens.iter().any(|t| t.kind == TokenKind::INTO) && ast.visit(&mut NoSelectInto).is_break() {
        return Err(Error::EstimateScope);
    }
    let wrapped = format!("EXPLAIN (ANALYZE FALSE, FORMAT JSON) {query}");
    drop(parsed);
    statement.estimate = Some(wrapped.into());
    Ok(statement)
}

#[derive(TotalVisitor)]
#[total_visitor(dispatch = [pgtk_sql::ast::dml::select::SelectIntoClause<'a>], error = (), event = pgtk_sql::__RecursaVisitEvent)]
struct NoSelectInto;

impl Visitor<SelectIntoClause<'_>> for NoSelectInto {
    type Error = ();
    fn enter(&mut self, _: &SelectIntoClause<'_>) -> ControlFlow<VisitBreak<()>> {
        ControlFlow::Break(VisitBreak::Error(()))
    }
}
