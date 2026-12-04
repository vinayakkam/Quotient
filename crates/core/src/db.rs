//! Database access on libSQL (P1/T39): local SQLite files in development and tests,
//! Turso (hosted libSQL) in production, with the same SQL.
//!
//! The API mirrors the small part of sqlx the code used before, so call sites read the
//! same: `query(sql).bind(x).execute(&pool)`, `query_as::<T>(sql).fetch_one(&pool)`,
//! `pool.begin()` with `&mut *tx` passed to helpers that take `&mut SqliteConnection`,
//! `raw_sql(schema).execute(&pool)` and `#[derive(FromRow)]`.
//!
//! URLs: `sqlite://path/to/file.db` (local file, created if missing) or
//! `libsql://name-org.turso.io` with the token in `?authToken=...` or `TURSO_AUTH_TOKEN`.

use std::{fmt, ops::{Deref, DerefMut}, sync::Arc, time::Duration};

pub use quotient_derive::FromRow;

/// The database error type (the name callers used with sqlx).
#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("database error: {0}")]
    Database(DatabaseError),
    #[error("no rows returned by a query that expected to return at least one row")]
    RowNotFound,
    #[error("error decoding column {column}: {message}")]
    ColumnDecode { column: String, message: String },
    #[error("decode error: {0}")]
    Decode(Box<dyn std::error::Error + Send + Sync>),
    #[error("configuration error: {0}")]
    Configuration(String),
}

#[derive(Debug)]
pub struct DatabaseError {
    message: String,
}

impl DatabaseError {
    pub fn message(&self) -> &str {
        &self.message
    }
    pub fn is_unique_violation(&self) -> bool {
        self.message.contains("UNIQUE constraint failed")
    }
    pub fn is_foreign_key_violation(&self) -> bool {
        self.message.contains("FOREIGN KEY constraint failed")
    }
}

impl fmt::Display for DatabaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl From<libsql::Error> for DbError {
    fn from(e: libsql::Error) -> Self {
        DbError::Database(DatabaseError { message: e.to_string() })
    }
}

// ---------------------------------------------------------------------------------------
// Pool and connections

#[derive(Clone)]
pub struct SqlitePool {
    db: Arc<libsql::Database>,
    local: bool,
}

impl fmt::Debug for SqlitePool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SqlitePool").field("local", &self.local).finish()
    }
}

/// One connection, used for a transaction.
pub struct SqliteConnection {
    conn: libsql::Connection,
}

/// Open the database at `url` (a local file is created if missing).
pub async fn open(url: &str) -> Result<SqlitePool, DbError> {
    if let Some(rest) = url.strip_prefix("sqlite://").or_else(|| url.strip_prefix("sqlite:")) {
        let path = rest.split('?').next().unwrap_or(rest);
        if path.is_empty() {
            return Err(DbError::Configuration(format!("no file in {url}")));
        }
        let db = libsql::Builder::new_local(path).build().await?;
        return Ok(SqlitePool { db: Arc::new(db), local: true });
    }
    if url.starts_with("libsql://") || url.starts_with("https://") || url.starts_with("http://") {
        let (base, query) = url.split_once('?').unwrap_or((url, ""));
        let token = query
            .split('&')
            .find_map(|kv| kv.strip_prefix("authToken="))
            .map(str::to_owned)
            .or_else(|| std::env::var("TURSO_AUTH_TOKEN").ok())
            .unwrap_or_default();
        let base = base.replacen("libsql://", "https://", 1);
        let db = libsql::Builder::new_remote(base, token).build().await?;
        return Ok(SqlitePool { db: Arc::new(db), local: false });
    }
    Err(DbError::Configuration(format!("unsupported database URL {url}")))
}

impl SqlitePool {
    /// A new connection with foreign keys on and a wait on locks, like sqlx's pool gave.
    async fn connection(&self) -> Result<libsql::Connection, DbError> {
        let conn = self.db.connect()?;
        if self.local {
            conn.busy_timeout(Duration::from_secs(5))?;
            conn.execute("PRAGMA foreign_keys = ON", ()).await?;
        }
        Ok(conn)
    }

    pub async fn begin(&self) -> Result<Transaction, DbError> {
        self.begin_with("BEGIN").await
    }

    /// `BEGIN IMMEDIATE` takes the write lock at once, so read-then-write cannot race.
    pub async fn begin_with(&self, statement: &str) -> Result<Transaction, DbError> {
        let conn = self.connection().await?;
        conn.execute(statement, ()).await?;
        Ok(Transaction { conn: SqliteConnection { conn }, open: true })
    }

    pub async fn close(&self) {}
}

/// An open transaction. Dropped without `commit`, it is rolled back: it owns its
/// connection, and SQLite (and Turso, for a remote stream) rolls back an open
/// transaction when the connection closes.
pub struct Transaction {
    conn: SqliteConnection,
    open: bool,
}

impl Transaction {
    pub async fn commit(mut self) -> Result<(), DbError> {
        self.conn.conn.execute("COMMIT", ()).await?;
        self.open = false;
        Ok(())
    }
    pub async fn rollback(mut self) -> Result<(), DbError> {
        self.conn.conn.execute("ROLLBACK", ()).await?;
        self.open = false;
        Ok(())
    }
}

impl Deref for Transaction {
    type Target = SqliteConnection;
    fn deref(&self) -> &SqliteConnection {
        &self.conn
    }
}

impl DerefMut for Transaction {
    fn deref_mut(&mut self) -> &mut SqliteConnection {
        &mut self.conn
    }
}

/// Where a query runs: the pool (a fresh connection) or an open transaction.
pub enum Target<'a> {
    Fresh(&'a SqlitePool),
    Conn(&'a libsql::Connection),
}

pub trait Executor<'a>: Send {
    fn target(self) -> Target<'a>;
}

impl<'a> Executor<'a> for &'a SqlitePool {
    fn target(self) -> Target<'a> {
        Target::Fresh(self)
    }
}

impl<'a> Executor<'a> for &'a mut SqliteConnection {
    fn target(self) -> Target<'a> {
        Target::Conn(&self.conn)
    }
}

impl<'a> Executor<'a> for &'a mut Transaction {
    fn target(self) -> Target<'a> {
        Target::Conn(&self.conn.conn)
    }
}

enum Held<'a> {
    Owned(libsql::Connection),
    Borrowed(&'a libsql::Connection),
}

impl Held<'_> {
    fn get(&self) -> &libsql::Connection {
        match self {
            Held::Owned(c) => c,
            Held::Borrowed(c) => c,
        }
    }
}

async fn hold(t: Target<'_>) -> Result<Held<'_>, DbError> {
    Ok(match t {
        Target::Fresh(pool) => Held::Owned(pool.connection().await?),
        Target::Conn(c) => Held::Borrowed(c),
    })
}

// ---------------------------------------------------------------------------------------
// Values

/// A value that can be bound to a `?` parameter.
pub trait Encode {
    fn encode(&self) -> libsql::Value;
}

macro_rules! encode_int {
    ($($t:ty),*) => {$(
        impl Encode for $t {
            fn encode(&self) -> libsql::Value { libsql::Value::Integer(*self as i64) }
        }
    )*};
}
encode_int!(i64, i32, u32, u16, u8, usize);

impl Encode for bool {
    fn encode(&self) -> libsql::Value {
        libsql::Value::Integer(i64::from(*self))
    }
}
impl Encode for f64 {
    fn encode(&self) -> libsql::Value {
        libsql::Value::Real(*self)
    }
}
impl Encode for str {
    fn encode(&self) -> libsql::Value {
        libsql::Value::Text(self.to_owned())
    }
}
impl Encode for String {
    fn encode(&self) -> libsql::Value {
        libsql::Value::Text(self.clone())
    }
}
impl Encode for [u8] {
    fn encode(&self) -> libsql::Value {
        libsql::Value::Blob(self.to_vec())
    }
}
impl Encode for Vec<u8> {
    fn encode(&self) -> libsql::Value {
        libsql::Value::Blob(self.clone())
    }
}
impl<const N: usize> Encode for [u8; N] {
    fn encode(&self) -> libsql::Value {
        libsql::Value::Blob(self.to_vec())
    }
}
impl<T: Encode> Encode for Option<T> {
    fn encode(&self) -> libsql::Value {
        self.as_ref().map_or(libsql::Value::Null, Encode::encode)
    }
}
impl<T: Encode + ?Sized> Encode for &T {
    fn encode(&self) -> libsql::Value {
        (**self).encode()
    }
}
/// A value read from a column.
pub trait Decode: Sized {
    fn decode(v: libsql::Value) -> Result<Self, String>;
}

fn kind(v: &libsql::Value) -> &'static str {
    match v {
        libsql::Value::Null => "NULL",
        libsql::Value::Integer(_) => "INTEGER",
        libsql::Value::Real(_) => "REAL",
        libsql::Value::Text(_) => "TEXT",
        libsql::Value::Blob(_) => "BLOB",
    }
}

impl Decode for i64 {
    fn decode(v: libsql::Value) -> Result<Self, String> {
        match v {
            libsql::Value::Integer(i) => Ok(i),
            other => Err(format!("expected INTEGER, got {}", kind(&other))),
        }
    }
}
impl Decode for i32 {
    fn decode(v: libsql::Value) -> Result<Self, String> {
        i64::decode(v).and_then(|i| i32::try_from(i).map_err(|e| e.to_string()))
    }
}
impl Decode for u32 {
    fn decode(v: libsql::Value) -> Result<Self, String> {
        i64::decode(v).and_then(|i| u32::try_from(i).map_err(|e| e.to_string()))
    }
}
impl Decode for bool {
    fn decode(v: libsql::Value) -> Result<Self, String> {
        i64::decode(v).map(|i| i != 0)
    }
}
impl Decode for f64 {
    fn decode(v: libsql::Value) -> Result<Self, String> {
        match v {
            libsql::Value::Real(r) => Ok(r),
            libsql::Value::Integer(i) => Ok(i as f64),
            other => Err(format!("expected REAL, got {}", kind(&other))),
        }
    }
}
impl Decode for String {
    fn decode(v: libsql::Value) -> Result<Self, String> {
        match v {
            libsql::Value::Text(s) => Ok(s),
            other => Err(format!("expected TEXT, got {}", kind(&other))),
        }
    }
}
impl Decode for Vec<u8> {
    fn decode(v: libsql::Value) -> Result<Self, String> {
        match v {
            libsql::Value::Blob(b) => Ok(b),
            libsql::Value::Text(s) => Ok(s.into_bytes()),
            other => Err(format!("expected BLOB, got {}", kind(&other))),
        }
    }
}
impl<T: Decode> Decode for Option<T> {
    fn decode(v: libsql::Value) -> Result<Self, String> {
        match v {
            libsql::Value::Null => Ok(None),
            other => T::decode(other).map(Some),
        }
    }
}

// ---------------------------------------------------------------------------------------
// Rows

/// One result row: column names and values.
#[derive(Debug, Clone)]
pub struct Row {
    columns: Arc<Vec<String>>,
    values: Vec<libsql::Value>,
}

impl Row {
    pub fn columns(&self) -> &[String] {
        &self.columns
    }
    pub fn len(&self) -> usize {
        self.values.len()
    }
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }
    /// The raw value at `index`.
    pub fn value(&self, index: usize) -> Option<&libsql::Value> {
        self.values.get(index)
    }
    /// The value of the column called `name`.
    pub fn get<T: Decode>(&self, name: &str) -> Result<T, DbError> {
        let i = self
            .columns
            .iter()
            .position(|c| c == name)
            .ok_or_else(|| DbError::ColumnDecode { column: name.into(), message: "no such column".into() })?;
        self.at(i)
    }
    /// The value at `index`.
    pub fn at<T: Decode>(&self, index: usize) -> Result<T, DbError> {
        let v = self
            .values
            .get(index)
            .cloned()
            .ok_or_else(|| DbError::ColumnDecode { column: index.to_string(), message: "no such column".into() })?;
        T::decode(v).map_err(|message| DbError::ColumnDecode {
            column: self.columns.get(index).cloned().unwrap_or_else(|| index.to_string()),
            message,
        })
    }
}

/// Build a value from a row. Derive it for structs (`#[derive(FromRow)]`, by column
/// name); tuples read columns in order.
pub trait FromRow: Sized {
    fn from_row(row: &Row) -> Result<Self, DbError>;
}

macro_rules! tuple_from_row {
    ($($t:ident $i:tt),+) => {
        impl<$($t: Decode),+> FromRow for ($($t,)+) {
            fn from_row(row: &Row) -> Result<Self, DbError> {
                Ok(($(row.at::<$t>($i)?,)+))
            }
        }
    };
}
tuple_from_row!(A 0);
tuple_from_row!(A 0, B 1);
tuple_from_row!(A 0, B 1, C 2);
tuple_from_row!(A 0, B 1, C 2, D 3);
tuple_from_row!(A 0, B 1, C 2, D 3, E 4);
tuple_from_row!(A 0, B 1, C 2, D 3, E 4, F 5);
tuple_from_row!(A 0, B 1, C 2, D 3, E 4, F 5, G 6);
tuple_from_row!(A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7);
tuple_from_row!(A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8);

impl FromRow for Row {
    fn from_row(row: &Row) -> Result<Self, DbError> {
        Ok(row.clone())
    }
}

async fn collect(mut rows: libsql::Rows, limit: Option<usize>) -> Result<Vec<Row>, DbError> {
    let n = rows.column_count();
    let columns: Arc<Vec<String>> =
        Arc::new((0..n).map(|i| rows.column_name(i).unwrap_or_default().to_owned()).collect());
    let mut out = Vec::new();
    while let Some(r) = rows.next().await? {
        let values = (0..n).map(|i| r.get_value(i)).collect::<Result<Vec<_>, _>>()?;
        out.push(Row { columns: columns.clone(), values });
        if limit.is_some_and(|l| out.len() >= l) {
            break;
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------
// Queries

/// SQL text built at run time from trusted parts (table names from a fixed list).
pub struct AssertSqlSafe<T>(pub T);

impl From<AssertSqlSafe<String>> for String {
    fn from(s: AssertSqlSafe<String>) -> String {
        s.0
    }
}
impl From<AssertSqlSafe<&str>> for String {
    fn from(s: AssertSqlSafe<&str>) -> String {
        s.0.to_owned()
    }
}

/// What `execute` reports.
#[derive(Debug, Clone, Copy)]
pub struct QueryResult {
    rows_affected: u64,
    last_insert_rowid: i64,
}

impl QueryResult {
    pub fn rows_affected(&self) -> u64 {
        self.rows_affected
    }
    pub fn last_insert_rowid(&self) -> i64 {
        self.last_insert_rowid
    }
}

pub struct Query {
    sql: String,
    params: Vec<libsql::Value>,
}

pub fn query(sql: impl Into<String>) -> Query {
    Query { sql: sql.into(), params: Vec::new() }
}

impl Query {
    pub fn bind<T: Encode>(mut self, value: T) -> Self {
        self.params.push(value.encode());
        self
    }

    pub async fn execute<'a>(self, e: impl Executor<'a>) -> Result<QueryResult, DbError> {
        let held = hold(e.target()).await?;
        let conn = held.get();
        let rows_affected = conn.execute(&self.sql, self.params).await?;
        Ok(QueryResult { rows_affected, last_insert_rowid: conn.last_insert_rowid() })
    }

    pub async fn fetch_all<'a>(self, e: impl Executor<'a>) -> Result<Vec<Row>, DbError> {
        let held = hold(e.target()).await?;
        let rows = held.get().query(&self.sql, self.params).await?;
        collect(rows, None).await
    }

    pub async fn fetch_optional<'a>(self, e: impl Executor<'a>) -> Result<Option<Row>, DbError> {
        let held = hold(e.target()).await?;
        let rows = held.get().query(&self.sql, self.params).await?;
        Ok(collect(rows, Some(1)).await?.into_iter().next())
    }

    /// Column names of the result, even when it has no rows.
    pub async fn columns<'a>(self, e: impl Executor<'a>) -> Result<Vec<String>, DbError> {
        let held = hold(e.target()).await?;
        let rows = held.get().query(&self.sql, self.params).await?;
        Ok((0..rows.column_count()).map(|i| rows.column_name(i).unwrap_or_default().to_owned()).collect())
    }
}

pub struct QueryAs<T> {
    inner: Query,
    _t: std::marker::PhantomData<fn() -> T>,
}

pub fn query_as<T: FromRow>(sql: impl Into<String>) -> QueryAs<T> {
    QueryAs { inner: query(sql), _t: std::marker::PhantomData }
}

impl<T: FromRow> QueryAs<T> {
    pub fn bind<V: Encode>(mut self, value: V) -> Self {
        self.inner = self.inner.bind(value);
        self
    }

    pub async fn fetch_all<'a>(self, e: impl Executor<'a>) -> Result<Vec<T>, DbError> {
        self.inner.fetch_all(e).await?.iter().map(T::from_row).collect()
    }

    pub async fn fetch_optional<'a>(self, e: impl Executor<'a>) -> Result<Option<T>, DbError> {
        self.inner.fetch_optional(e).await?.as_ref().map(T::from_row).transpose()
    }

    pub async fn fetch_one<'a>(self, e: impl Executor<'a>) -> Result<T, DbError> {
        self.fetch_optional(e).await?.ok_or(DbError::RowNotFound)
    }
}

/// Several statements separated by `;` with no parameters (schema scripts).
pub struct RawSql(String);

pub fn raw_sql(sql: impl Into<String>) -> RawSql {
    RawSql(sql.into())
}

impl RawSql {
    pub async fn execute<'a>(self, e: impl Executor<'a>) -> Result<(), DbError> {
        let held = hold(e.target()).await?;
        held.get().execute_batch(&self.0).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(FromRow, Debug, PartialEq)]
    struct Item {
        id: i64,
        name: String,
        price: Option<f64>,
        active: bool,
    }

    async fn pool(name: &str) -> SqlitePool {
        let path = std::env::temp_dir().join(format!("quotient-db-{name}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        open(&format!("sqlite://{}", path.display())).await.unwrap()
    }

    #[tokio::test]
    async fn queries_rows_and_transactions() {
        let db = pool("basics").await;
        raw_sql("CREATE TABLE p (id INTEGER PRIMARY KEY); CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE, price REAL, active INTEGER NOT NULL DEFAULT 1, p INTEGER REFERENCES p(id), data BLOB)")
            .execute(&db)
            .await
            .unwrap();
        let r = query("INSERT INTO items (name, price) VALUES (?, ?)").bind("pipe").bind(Some(1.5)).execute(&db).await.unwrap();
        assert_eq!((r.rows_affected(), r.last_insert_rowid()), (1, 1));
        let item: Item = query_as("SELECT id, name, price, active FROM items WHERE id = ?").bind(1).fetch_one(&db).await.unwrap();
        assert_eq!(item, Item { id: 1, name: "pipe".into(), price: Some(1.5), active: true });
        let (n,): (i64,) = query_as("SELECT COUNT(*) FROM items").fetch_one(&db).await.unwrap();
        assert_eq!(n, 1);
        assert!(matches!(query_as::<(i64,)>("SELECT id FROM items WHERE id = 9").fetch_one(&db).await, Err(DbError::RowNotFound)));

        // Unique and foreign-key violations are recognisable.
        let dup = query("INSERT INTO items (name) VALUES ('pipe')").execute(&db).await.unwrap_err();
        assert!(matches!(&dup, DbError::Database(e) if e.is_unique_violation()), "{dup}");
        let fk = query("INSERT INTO items (name, p) VALUES ('x', 99)").execute(&db).await.unwrap_err();
        assert!(matches!(&fk, DbError::Database(e) if e.is_foreign_key_violation()), "{fk}");

        // Rolled back, dropped and committed transactions.
        let mut tx = db.begin_with("BEGIN IMMEDIATE").await.unwrap();
        query("INSERT INTO items (name) VALUES ('a')").execute(&mut *tx).await.unwrap();
        tx.rollback().await.unwrap();
        {
            let mut tx = db.begin().await.unwrap();
            query("INSERT INTO items (name) VALUES ('b')").execute(&mut *tx).await.unwrap();
        }
        let mut tx = db.begin().await.unwrap();
        query("INSERT INTO items (name) VALUES ('c')").execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        let names: Vec<(String,)> = query_as("SELECT name FROM items ORDER BY id").fetch_all(&db).await.unwrap();
        assert_eq!(names, vec![("pipe".to_owned(),), ("c".to_owned(),)]);

        query("UPDATE items SET data = ? WHERE id = 1").bind(vec![1u8, 2, 3]).execute(&db).await.unwrap();
        let (data,): (Vec<u8>,) = query_as("SELECT data FROM items WHERE id = 1").fetch_one(&db).await.unwrap();
        assert_eq!(data, vec![1, 2, 3]);
        let cols = query("SELECT * FROM items LIMIT 0").columns(&db).await.unwrap();
        assert_eq!(cols[..2], ["id".to_owned(), "name".to_owned()]);
    }
}
