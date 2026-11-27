use rusqlite::{
    Connection,
    config::DbConfig,
    hooks::{AuthAction, AuthContext, Authorization},
    limits::Limit,
};
use std::{
    collections::HashSet,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

fn pragma(name: &str, arg: Option<&str>) -> bool {
    let name = name.to_ascii_lowercase();
    match name.as_str() {
        "table_info" | "table_xinfo" | "table_list" | "index_info" | "index_xinfo"
        | "index_list" | "foreign_key_list" => true,
        "schema_version" | "user_version" | "application_id" | "foreign_keys" | "query_only"
        | "journal_mode" | "page_size" | "page_count" | "freelist_count" | "database_list"
        | "compile_options" | "collation_list" | "function_list" | "module_list"
        | "pragma_list" | "encoding" | "busy_timeout" | "trusted_schema" => arg.is_none(),
        _ => false,
    }
}
const MODULES: [&str; 5] = ["fts3", "fts4", "fts5", "rtree", "rtree_i32"];
pub(super) fn install(db: &mut Connection, read_only: bool) -> rusqlite::Result<Arc<AtomicBool>> {
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)?;
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_FTS3_TOKENIZER, false)?;
    db.busy_timeout(Duration::from_millis(150))?;
    db.execute_batch("PRAGMA temp_store=MEMORY")?;
    if read_only {
        db.execute_batch("PRAGMA query_only=ON")?;
    }
    for (limit, n) in [
        (Limit::SQLITE_LIMIT_LENGTH, 8 * 1024 * 1024),
        (Limit::SQLITE_LIMIT_SQL_LENGTH, 512 * 1024),
        (Limit::SQLITE_LIMIT_VDBE_OP, 500_000),
        (Limit::SQLITE_LIMIT_WORKER_THREADS, 0),
    ] {
        db.set_limit(limit, n)?;
    }
    // Only engine built-ins, plus the local full-text modules' query helpers,
    // can be called. Newly registered extension functions are excluded by default.
    let mut allowed = HashSet::<String>::new();
    {
        let mut stmt = db.prepare("PRAGMA function_list")?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            if r.get::<_, bool>(1)? {
                let name: String = r.get(0)?;
                allowed.insert(name.to_ascii_lowercase());
            }
        }
    }
    for name in [
        "load_extension",
        "sqlite_log",
        "fts3_tokenizer",
        "readfile",
        "writefile",
    ] {
        allowed.remove(name);
    }
    for name in [
        "match",
        "snippet",
        "offsets",
        "matchinfo",
        "highlight",
        "bm25",
    ] {
        allowed.insert(name.into());
    }
    let denied = Arc::new(AtomicBool::new(false));
    let observed = denied.clone();
    db.authorizer(Some(move |ctx: AuthContext<'_>| {
        let allowed = match ctx.action {
            AuthAction::Attach { .. } | AuthAction::Detach { .. } | AuthAction::Unknown { .. } => {
                false
            }
            AuthAction::Pragma {
                pragma_name,
                pragma_value,
            } => pragma(pragma_name, pragma_value),
            AuthAction::Function { function_name } => {
                allowed.contains(&function_name.to_ascii_lowercase())
            }
            AuthAction::CreateVtable { module_name, .. }
            | AuthAction::DropVtable { module_name, .. } => {
                MODULES.iter().any(|m| m.eq_ignore_ascii_case(module_name))
            }
            _ => ctx
                .database_name
                .is_none_or(|db| db == "main" || db == "temp"),
        };
        if allowed {
            Authorization::Allow
        } else {
            observed.store(true, Ordering::Relaxed);
            Authorization::Deny
        }
    }))?;
    Ok(denied)
}
