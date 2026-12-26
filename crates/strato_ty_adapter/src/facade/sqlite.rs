//! SQLite can attach files, call user functions or do heavy work in memory.
//! Only classify literal connection flags and fresh version probes.
use super::{ResolvedTarget, SemanticCollector};
use ruff_python_ast::{Expr, ExprCall};

pub(super) fn sqlite(target: &ResolvedTarget, symbol: &str) -> bool {
    let ResolvedTarget::ExternalQualifiedNames(names) = target else {
        return false;
    };
    names.iter().any(|name| {
        ["sqlite3.", "_sqlite3.", "sqlite3.dbapi2."]
            .iter()
            .any(|prefix| name.strip_prefix(prefix) == Some(symbol))
    })
}

// query_only adjusts a connection flag without loading the schema. Permit
// a templated name for this flag only, never a dynamic mode or VFS.
fn memory_uri(value: &Expr) -> Option<()> {
    let template = if let Expr::Call(call) = value {
        let attr = call.func.as_attribute_expr()?;
        (attr.attr.as_str() == "format").then_some(&*attr.value)?
    } else {
        value
    };
    let text = template.as_string_literal_expr()?.value.to_str();
    let (name, query) = text.strip_prefix("file:")?.split_once('?')?;
    let mut memory = false;
    for option in query.split('&') {
        match option {
            "mode=memory" if !memory => memory = true,
            "cache=shared" | "cache=private" => {}
            _ => return None,
        }
    }
    (memory && !name.contains('#')).then_some(())
}

impl SemanticCollector<'_, '_> {
    pub(super) fn sqlite_local(
        &self,
        call: &ExprCall,
        target: &ResolvedTarget,
    ) -> Option<(String, bool)> {
        let attr = call.func.as_attribute_expr()?;
        let execute = match attr.attr.as_str() {
            "execute" if sqlite(target, "Connection.execute") => call,
            "fetchone" if call.arguments.is_empty() && sqlite(target, "Cursor.fetchone") => {
                let inner = attr.value.as_call_expr()?;
                sqlite(&self.target(&inner.func), "Connection.execute").then_some(inner)?
            }
            _ => return None,
        };
        let [Expr::StringLiteral(statement)] = execute.arguments.args.as_ref() else {
            return None;
        };
        let literal = statement.value.to_str();
        let sql = literal.trim().trim_end_matches(';').trim_end();
        let receiver = &execute.func.as_attribute_expr()?.value;
        // A stored connection might already have redefined sqlite_version.
        let version =
            receiver.is_call_expr() && sql.eq_ignore_ascii_case("select sqlite_version()");
        let flag = sql.split_once('=').is_some_and(|(key, value)| {
            key.trim_end().eq_ignore_ascii_case("pragma query_only")
                && matches!(value.trim(), "1" | "0")
        });
        if !flag && !version {
            return None;
        }
        let module = self.facade.load_module(self.model.file());
        let connect = self.origin(&module, receiver)?.as_call_expr()?;
        let args = &connect.arguments;
        if !sqlite(&self.target(&connect.func), "connect")
            || args.args.len() > 1
            || args.keywords.iter().any(|kw| {
                !matches!(
                    kw.arg.as_deref(),
                    Some("database" | "uri" | "check_same_thread" | "timeout")
                )
            })
        {
            return None;
        }
        let db = self.origin(&module, args.find_argument_value("database", 0)?)?;
        if !matches!(db, Expr::StringLiteral(s) if s.value.to_str() == ":memory:") {
            if !flag
                || !args
                    .find_keyword("uri")?
                    .value
                    .as_boolean_literal_expr()?
                    .value
            {
                return None;
            }
            memory_uri(db)?;
        }
        Some((crate::predicates::SQLITE_LOCAL.into(), true))
    }
}
