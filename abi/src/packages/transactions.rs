//! Named queries and built-in initialization. SQL text and table access come
//! solely from the host's open-time declarations. No SQLite pointer escapes.
use crate::common::*;
use host::state::{Change, Check, StateStore, StateTransaction};
use rusqlite::{
    Batch, Connection, Transaction,
    fallible_iterator::FallibleIterator,
    hooks::{AuthAction, AuthContext, Authorization},
    params_from_iter,
    types::{Value as Sql, ValueRef},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use streaming_host_plugins::Database;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Builtin {
    pub(super) id: String,
    #[serde(default)]
    tables: BTreeSet<String>,
    #[serde(default)]
    statements: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    #[serde(default)]
    steps: Vec<Step>,
    #[serde(default)]
    callback: bool,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Step {
    Sql {
        name: String,
        #[serde(default)]
        params: Vec<Value>,
    },
    Get {
        key: String,
    },
    Put {
        key: String,
        value: Vec<u8>,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Changes {
    checks: Vec<Check>,
    changes: Vec<Change>,
}

fn parameter(v: Value) -> Result<Sql> {
    match v {
        Value::Null => Ok(Sql::Null),
        Value::String(s) => Ok(Sql::Text(s)),
        Value::Array(_) => serde_json::from_value(v)
            .map(Sql::Blob)
            .map_err(Error::invalid),
        Value::Number(n) if n.is_f64() => n
            .as_f64()
            .map(Sql::Real)
            .ok_or_else(|| Error::invalid("expected finite real")),
        Value::Number(n) => n
            .as_i64()
            .map(Sql::Integer)
            .ok_or_else(|| Error::invalid("integer exceeds SQLite range")),
        _ => Err(Error::invalid("expected null, text, number or byte array")),
    }
}

fn cell(v: ValueRef<'_>) -> Result<Value> {
    Ok(match v {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(i) => Value::from(i),
        ValueRef::Real(r) if r.is_finite() => Value::from(r),
        ValueRef::Real(_) => return Err(Error::failed("non-finite query result")),
        ValueRef::Text(b) => Value::from(std::str::from_utf8(b).map_err(Error::failed)?),
        ValueRef::Blob(b) => Value::from(b),
    })
}

#[derive(Default)]
struct SchemaChange {
    authorized: bool,
    index: Option<String>,
}

fn permitted(
    ctx: AuthContext<'_>,
    write: bool,
    tables: &BTreeSet<String>,
    schema: &mut SchemaChange,
) -> Authorization {
    use AuthAction::*;
    if ctx.accessor.is_some() || ctx.database_name.is_some_and(|db| db != "main") {
        return Authorization::Deny;
    }
    let table = |name: &str| {
        let name = name.to_ascii_lowercase();
        !name.starts_with("worker_")
            && !name.starts_with("sqlite_")
            && name != "module_records"
            && tables.contains(&name)
    };
    let yes = match ctx.action {
        Select => true,
        Read { table_name, .. } => {
            table(table_name) || (schema.authorized && table_name == "sqlite_master")
        }
        // SQLite asks to insert/delete its own schema row before reporting
        // the target of CREATE/DROP. Direct catalog edits require a forbidden
        // writable_schema pragma.
        Insert { table_name } | Update { table_name, .. } | Delete { table_name } => {
            write && (table(table_name) || table_name == "sqlite_master")
        }
        CreateIndex {
            index_name,
            table_name,
        } => {
            schema.authorized = write && table(table_name);
            schema.index = Some(index_name.to_owned());
            schema.authorized
        }
        CreateTable { table_name } | DropIndex { table_name, .. } | DropTable { table_name } => {
            schema.authorized = write && table(table_name);
            schema.authorized
        }
        Reindex { index_name } => schema.authorized && schema.index.as_deref() == Some(index_name),
        Function { function_name } => matches!(
            function_name.to_ascii_lowercase().as_str(),
            "count"
                | "min"
                | "max"
                | "coalesce"
                | "ifnull"
                | "sum"
                | "avg"
                | "length"
                | "hex"
                | "typeof"
                | "substr"
                | "lower"
                | "upper"
                | "abs"
                | "round"
                | "like"
                | "glob"
                | "trim"
                | "replace"
                | "json"
                | "json_extract"
        ),
        _ => false,
    };
    if yes {
        Authorization::Allow
    } else {
        Authorization::Deny
    }
}

// Installed only around a single, pinned SQL operation. Restore the SDK's
// normal connection before scoped record I/O, commit, or rollback.
struct Guard<'a>(&'a Connection);
impl Drop for Guard<'_> {
    fn drop(&mut self) {
        let _ = self
            .0
            .authorizer(None::<fn(AuthContext<'_>) -> Authorization>);
    }
}

impl Builtin {
    fn query(
        &self,
        tx: &Transaction<'_>,
        write: bool,
        name: &str,
        params: Vec<Value>,
    ) -> Result<Value> {
        let sql = self
            .statements
            .get(name)
            .ok_or_else(|| Error::invalid("unknown host statement"))?;
        let params = params
            .into_iter()
            .map(parameter)
            .collect::<Result<Vec<_>>>()?;
        let tables = self.tables.clone();
        let mut schema = SchemaChange::default();
        tx.authorizer(Some(move |ctx: AuthContext<'_>| {
            permitted(ctx, write, &tables, &mut schema)
        }))
        .map_err(Error::failed)?;
        let _guard = Guard(tx);
        let mut batch = Batch::new(tx, sql);
        let mut statement = batch
            .next()
            .map_err(Error::failed)?
            .ok_or_else(|| Error::invalid("empty host statement"))?;
        if batch.next().map_err(Error::failed)?.is_some() || (!write && !statement.readonly()) {
            return Err(Error::invalid("expected one permitted statement"));
        }
        let columns = statement.column_count();
        if columns == 0 {
            let changes = statement
                .execute(params_from_iter(params))
                .map_err(Error::failed)?;
            return Ok(json!({"changes":changes}));
        }
        let mut rows = statement
            .query(params_from_iter(params))
            .map_err(Error::failed)?;
        let mut result = Vec::new();
        while let Some(row) = rows.next().map_err(Error::failed)? {
            let mut values = Vec::with_capacity(columns);
            for i in 0..columns {
                values.push(cell(row.get_ref(i).map_err(Error::failed)?)?);
            }
            result.push(Value::Array(values));
        }
        Ok(Value::Array(result))
    }

    fn step(
        &self,
        tx: &Transaction<'_>,
        records: Option<&dyn StateTransaction>,
        step: Step,
    ) -> Result<Value> {
        match step {
            Step::Get { key } => Ok(json!(
                records
                    .ok_or_else(Error::unsupported)?
                    .get(&key)
                    .map_err(Error::failed)?
            )),
            Step::Put { key, value } => {
                records
                    .ok_or_else(Error::unsupported)?
                    .put(&key, &value)
                    .map_err(Error::failed)?;
                Ok(Value::Null)
            }
            Step::Sql { name, params } => self.query(tx, records.is_some(), &name, params),
        }
    }

    fn run(
        &self,
        tx: &Transaction<'_>,
        records: Option<&dyn StateTransaction>,
        request: Request,
        peer: Option<&Peer>,
    ) -> Result<Vec<u8>> {
        let replies = request
            .steps
            .into_iter()
            .map(|step| self.step(tx, records, step))
            .collect::<Result<Vec<_>>>()?;
        let initial = json(replies)?;
        if !request.callback {
            return Ok(initial);
        }
        let peer = peer.ok_or_else(|| Error::invalid("missing host transaction peer"))?;
        let method = if records.is_some() {
            "database.initialize_builtin"
        } else {
            "database.read_builtin"
        };
        // A callback cannot swallow a failed step and commit earlier changes.
        let mut failed = false;
        let reply = peer.invoke_scoped(method, &initial, |name, data| {
            if failed {
                return Err(Error::failed("transaction aborted"));
            }
            let result = match name {
                "database.step" => parse(data)
                    .and_then(|step| self.step(tx, records, step))
                    .and_then(json),
                _ => Err(Error::unsupported()),
            };
            failed = result.is_err();
            result
        })?;
        if failed {
            return Err(Error::failed("transaction aborted"));
        }
        // Make delivery of a well-formed response a precondition of commit.
        let _: Value = parse(&reply)?;
        Ok(reply)
    }
}

pub(super) struct BuiltinStore {
    store: Option<Arc<dyn StateStore>>,
    peer: Option<Peer>,
}
impl BuiltinStore {
    pub(super) fn new(peer: Option<Peer>) -> Self {
        Self { store: None, peer }
    }
    pub(super) fn call(
        &mut self,
        db: &Database,
        config: Option<&Builtin>,
        method: &str,
        input: &[u8],
    ) -> Result<Vec<u8>> {
        let c = config.ok_or_else(|| Error::invalid("missing built-in config"))?;
        match method {
            "database.read_builtin" => {
                let req = parse(input)?;
                super::sdk(db.read_builtin(|tx| Ok(c.run(tx, None, req, self.peer.as_ref())?)))
            }
            "database.initialize_builtin" => {
                let req = parse(input)?;
                let (result, store) = super::sdk(db.initialize_builtin(&c.id, |tx, records| {
                    Ok(c.run(tx, Some(records), req, self.peer.as_ref())?)
                }))?;
                self.store = Some(store);
                Ok(result)
            }
            _ => {
                let store = self
                    .store
                    .as_ref()
                    .ok_or_else(|| Error::invalid("initialize the built-in store first"))?;
                match method {
                    "database.store.get" => {
                        json(store.get(&parse::<String>(input)?).map_err(Error::failed)?)
                    }
                    "database.store.list" => json(
                        store
                            .list(&parse::<String>(input)?)
                            .map_err(Error::failed)?,
                    ),
                    "database.store.apply" => {
                        let Changes { checks, changes } = parse(input)?;
                        store.apply(&checks, &changes).map_err(Error::failed)?;
                        json(())
                    }
                    _ => Err(Error::unsupported()),
                }
            }
        }
    }
}
