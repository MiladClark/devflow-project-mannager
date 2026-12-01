//! Wire types of the Explorer contract (`src/shared/data.ts`, section
//! "explorer"). camelCase JSON; `T | null` fields are `Option<T>` serialized as
//! `null`, optional (`?`) fields are skipped when `None`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DbEngine {
    Postgres,
    Mysql,
    Mariadb,
    Sqlite,
    Mongodb,
    Redis,
}

impl DbEngine {
    pub fn as_str(self) -> &'static str {
        match self {
            DbEngine::Postgres => "postgres",
            DbEngine::Mysql => "mysql",
            DbEngine::Mariadb => "mariadb",
            DbEngine::Sqlite => "sqlite",
            DbEngine::Mongodb => "mongodb",
            DbEngine::Redis => "redis",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            DbEngine::Postgres => "PostgreSQL",
            DbEngine::Mysql => "MySQL",
            DbEngine::Mariadb => "MariaDB",
            DbEngine::Sqlite => "SQLite",
            DbEngine::Mongodb => "MongoDB",
            DbEngine::Redis => "Redis",
        }
    }
    /// Default server port (container port / local service default).
    pub fn default_port(self) -> Option<u16> {
        match self {
            DbEngine::Postgres => Some(5432),
            DbEngine::Mysql | DbEngine::Mariadb => Some(3306),
            DbEngine::Mongodb => Some(27017),
            DbEngine::Redis => Some(6379),
            DbEngine::Sqlite => None,
        }
    }
    pub fn is_sql(self) -> bool {
        matches!(self, DbEngine::Postgres | DbEngine::Mysql | DbEngine::Mariadb | DbEngine::Sqlite)
    }
    pub fn is_mysql_family(self) -> bool {
        matches!(self, DbEngine::Mysql | DbEngine::Mariadb)
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "postgres" | "postgresql" | "pg" => Some(DbEngine::Postgres),
            "mysql" => Some(DbEngine::Mysql),
            "mariadb" => Some(DbEngine::Mariadb),
            "sqlite" | "sqlite3" => Some(DbEngine::Sqlite),
            "mongodb" | "mongo" => Some(DbEngine::Mongodb),
            "redis" | "valkey" => Some(DbEngine::Redis),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SourceOrigin {
    Docker,
    Service,
    Connection,
    File,
    /// on a remote host, reached through an SSH tunnel
    Remote,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SourceStatus {
    Running,
    Stopped,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DataSource {
    pub id: String,
    pub engine: DbEngine,
    pub origin: SourceOrigin,
    pub name: String,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub user: Option<String>,
    pub has_password: bool,
    pub database: Option<String>,
    pub file_path: Option<String>,
    pub status: SourceStatus,
    pub version: Option<String>,
    pub container_id: Option<String>,
    pub container_name: Option<String>,
    pub image: Option<String>,
    pub service_name: Option<String>,
    pub connection_id: Option<String>,
    pub project_ids: Vec<String>,
    pub can_start: bool,
    pub read_only: bool,
    /// remote host (src/shared/remote.ts) this source lives on; absent = this computer
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_id: Option<String>,
}

#[derive(Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SourceCredentials {
    pub user: Option<String>,
    pub password: Option<String>,
    pub database: Option<String>,
    pub remember: Option<bool>,
}

// never print passwords
impl std::fmt::Debug for SourceCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SourceCredentials")
            .field("user", &self.user)
            .field("password", &self.password.as_ref().map(|_| "***"))
            .field("database", &self.database)
            .field("remember", &self.remember)
            .finish()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub needs_credentials: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DbInfo {
    pub name: String,
    pub size_bytes: Option<u64>,
    pub table_count: Option<u64>,
    pub owner: Option<String>,
    pub encoding: Option<String>,
    pub is_system: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ObjectKind {
    Table,
    View,
    MaterializedView,
    Collection,
    Keyspace,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DbObject {
    pub schema: Option<String>,
    pub name: String,
    pub kind: ObjectKind,
    pub rows_estimate: Option<u64>,
    pub size_bytes: Option<u64>,
    pub comment: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SchemaNode {
    pub name: String,
    pub objects: Vec<DbObject>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ColumnInfo {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    pub default_value: Option<String>,
    pub is_primary_key: bool,
    pub is_unique: bool,
    pub is_auto_increment: bool,
    pub comment: Option<String>,
    pub ordinal: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexInfo {
    pub name: String,
    pub columns: Vec<String>,
    pub unique: bool,
    pub primary: bool,
    pub method: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForeignKeyInfo {
    pub name: String,
    pub columns: Vec<String>,
    pub ref_schema: Option<String>,
    pub ref_table: String,
    pub ref_columns: Vec<String>,
    pub on_delete: Option<String>,
    pub on_update: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TableStructure {
    pub object: DbObject,
    pub columns: Vec<ColumnInfo>,
    pub indexes: Vec<IndexInfo>,
    pub foreign_keys: Vec<ForeignKeyInfo>,
    pub primary_key: Vec<String>,
    pub ddl: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResultColumn {
    pub name: String,
    pub data_type: Option<String>,
}

impl ResultColumn {
    pub fn new(name: impl Into<String>, data_type: Option<String>) -> Self {
        Self { name: name.into(), data_type }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FilterOp {
    Eq,
    Neq,
    Lt,
    Lte,
    Gt,
    Gte,
    Like,
    Ilike,
    IsNull,
    NotNull,
    In,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RowFilter {
    pub column: String,
    pub op: FilterOp,
    #[serde(default)]
    pub value: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OrderDir {
    #[default]
    Asc,
    Desc,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RowsRequest {
    #[serde(default)]
    pub offset: u64,
    #[serde(default = "default_limit")]
    pub limit: u64,
    #[serde(default)]
    pub order_by: Option<String>,
    #[serde(default)]
    pub order_dir: Option<OrderDir>,
    #[serde(default)]
    pub filters: Option<Vec<RowFilter>>,
    #[serde(default)]
    pub search: Option<String>,
}

fn default_limit() -> u64 {
    100
}

impl Default for RowsRequest {
    fn default() -> Self {
        Self { offset: 0, limit: 100, order_by: None, order_dir: None, filters: None, search: None }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RowsResult {
    pub columns: Vec<ResultColumn>,
    pub rows: Vec<Vec<Value>>,
    pub total: Option<u64>,
    pub took_ms: u64,
    pub primary_key: Vec<String>,
    pub editable: bool,
    pub reason_not_editable: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct QueryOptions {
    pub max_rows: Option<u64>,
    pub confirm_destructive: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryResultSet {
    pub statement: String,
    pub columns: Vec<ResultColumn>,
    pub rows: Vec<Vec<Value>>,
    pub rows_affected: Option<u64>,
    pub took_ms: u64,
    pub truncated: bool,
    pub notice: Option<String>,
}

impl QueryResultSet {
    pub fn empty(statement: &str) -> Self {
        Self {
            statement: statement.to_string(),
            columns: vec![],
            rows: vec![],
            rows_affected: None,
            took_ms: 0,
            truncated: false,
            notice: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryError {
    pub message: String,
    pub position: Option<u64>,
    pub code: Option<String>,
}

impl QueryError {
    pub fn msg(message: impl Into<String>) -> Self {
        Self { message: message.into(), position: None, code: None }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NeedsConfirmation {
    pub reason: String,
    pub statements: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryResult {
    pub ok: bool,
    pub sets: Vec<QueryResultSet>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<QueryError>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub needs_confirmation: Option<NeedsConfirmation>,
}

impl QueryResult {
    pub fn fail(message: impl Into<String>) -> Self {
        Self { ok: false, sets: vec![], error: Some(QueryError::msg(message)), needs_confirmation: None }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EditKind {
    Update,
    Insert,
    Delete,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RowEdit {
    pub kind: EditKind,
    #[serde(default)]
    pub key: Option<serde_json::Map<String, Value>>,
    #[serde(default)]
    pub values: Option<serde_json::Map<String, Value>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditResult {
    pub ok: bool,
    pub affected: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sql: Option<Vec<String>>,
}

impl EditResult {
    pub fn fail(e: impl Into<String>) -> Self {
        Self { ok: false, affected: 0, error: Some(e.into()), sql: None }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DbUser {
    pub name: String,
    pub host: Option<String>,
    pub superuser: bool,
    pub can_login: bool,
    pub roles: Vec<String>,
    pub privileges: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Access {
    All,
    Readwrite,
    Readonly,
}

#[derive(Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewDbUser {
    pub name: String,
    pub password: String,
    #[serde(default)]
    pub database: Option<String>,
    pub access: Access,
}

// never print passwords
impl std::fmt::Debug for NewDbUser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NewDbUser")
            .field("name", &self.name)
            .field("password", &"***")
            .field("database", &self.database)
            .field("access", &self.access)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Detail {
    pub label: String,
    pub value: String,
}

impl Detail {
    pub fn new(label: impl Into<String>, value: impl Into<String>) -> Self {
        Self { label: label.into(), value: value.into() }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerInfo {
    pub engine: DbEngine,
    pub version: String,
    pub uptime_secs: Option<u64>,
    pub connections: Option<u64>,
    pub max_connections: Option<u64>,
    pub data_size_bytes: Option<u64>,
    pub details: Vec<Detail>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExportFormat {
    Csv,
    Json,
    Sql,
}

impl ExportFormat {
    pub fn ext(self) -> &'static str {
        match self {
            ExportFormat::Csv => "csv",
            ExportFormat::Json => "json",
            ExportFormat::Sql => "sql",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl ActionResult {
    pub fn success() -> Self {
        Self { ok: true, error: None }
    }
    pub fn fail(e: impl Into<String>) -> Self {
        Self { ok: false, error: Some(e.into()) }
    }
    pub fn from_result(r: Result<(), String>) -> Self {
        match r {
            Ok(()) => Self::success(),
            Err(e) => Self::fail(e),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rows: Option<u64>,
}

impl ExportResult {
    pub fn fail(e: impl Into<String>) -> Self {
        Self { ok: false, error: Some(e.into()), path: None, rows: None }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deleted: Option<u64>,
}

// ---- Redis

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RedisType {
    String,
    Hash,
    List,
    Set,
    Zset,
    Stream,
    Other,
}

impl RedisType {
    pub fn parse(s: &str) -> Self {
        match s {
            "string" => RedisType::String,
            "hash" => RedisType::Hash,
            "list" => RedisType::List,
            "set" => RedisType::Set,
            "zset" => RedisType::Zset,
            "stream" => RedisType::Stream,
            _ => RedisType::Other,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RedisKey {
    pub key: String,
    #[serde(rename = "type")]
    pub kind: RedisType,
    pub ttl: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RedisScan {
    pub keys: Vec<RedisKey>,
    pub cursor: String,
    pub done: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RedisValue {
    pub key: String,
    #[serde(rename = "type")]
    pub kind: RedisType,
    pub ttl: Option<i64>,
    pub value: Value,
    pub truncated: bool,
}

// ---- MongoDB

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MongoFindRequest {
    #[serde(default)]
    pub filter: String,
    #[serde(default)]
    pub sort: Option<String>,
    #[serde(default)]
    pub projection: Option<String>,
    #[serde(default)]
    pub skip: u64,
    #[serde(default = "default_limit")]
    pub limit: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MongoFindResult {
    pub docs: Vec<String>,
    pub total: Option<u64>,
    pub took_ms: u64,
}

// ---- shell

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShellResult {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl ShellResult {
    pub fn fail(e: impl Into<String>) -> Self {
        Self { ok: false, session_id: None, error: Some(e.into()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_output_never_shows_passwords() {
        let c: SourceCredentials = serde_json::from_value(serde_json::json!({ "user": "u", "password": "hunter2-secret", "remember": true })).unwrap();
        let s = format!("{c:?}");
        assert!(s.contains("\"u\"") && !s.contains("hunter2-secret"), "{s}");
        let u: NewDbUser =
            serde_json::from_value(serde_json::json!({ "name": "app", "password": "hunter2-secret", "database": null, "access": "readonly" })).unwrap();
        let s = format!("{u:?}");
        assert!(s.contains("app") && !s.contains("hunter2-secret"), "{s}");
    }
}
