//! Read-only access to the SQLite stores of the Grok Build source, and the message blobs they
//! share.
//!
//! Grok Build TUI 2.x (`session.sqlite`), the desktop app's newer sessions (`state.vscdb`) and
//! the old Cursor CLI (`store.db`) keep a conversation as content-addressed blobs: each message
//! is one JSON blob keyed by its SHA-256, and a protobuf root blob lists the message IDs in
//! order. Only the root's message-ID list is decoded; every other protobuf field is ignored.
//!
//! Databases are opened read-only (falling back to `immutable=1` when a writer holds a lock)
//! and never written or copied.

use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

/// Root blobs nest a few levels at most; deeper searches only find unrelated data.
const MAX_ROOT_DEPTH: usize = 3;

/// Open a SQLite database read-only. Never creates, writes or copies it.
pub(crate) fn open_readonly(path: &Path) -> Option<Connection> {
    if !path.is_file() {
        return None;
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    if let Ok(connection) = Connection::open_with_flags(path, flags) {
        let _ = connection.busy_timeout(Duration::from_secs(2));
        if readable(&connection) {
            return Some(connection);
        }
    }
    // A writer holding an exclusive lock, or a missing `-shm` we may not create: read the file
    // as it is on disk, ignoring the WAL.
    let uri = format!("file:{}?immutable=1", uri_path(path));
    let connection = Connection::open_with_flags(uri, flags | OpenFlags::SQLITE_OPEN_URI).ok()?;
    readable(&connection).then_some(connection)
}

fn readable(connection: &Connection) -> bool {
    connection
        .query_row("select count(*) from sqlite_master", [], |row| {
            row.get::<_, i64>(0)
        })
        .is_ok()
}

/// Percent-encode a filesystem path for a `file:` URI; `C:\x` becomes `/C:/x`.
fn uri_path(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    let mut out = String::with_capacity(raw.len() + 8);
    if raw.as_bytes().get(1) == Some(&b':') {
        out.push('/');
    }
    for character in raw.chars() {
        match character {
            '%' | '?' | '#' | ' ' => out.push_str(&format!("%{:02X}", character as u32)),
            _ => out.push(character),
        }
    }
    out
}

pub(crate) fn has_table(connection: &Connection, table: &str) -> bool {
    connection
        .query_row(
            "select 1 from sqlite_master where type = 'table' and name = ?1",
            [table],
            |_| Ok(()),
        )
        .optional()
        .ok()
        .flatten()
        .is_some()
}

/// Text and blob columns alike, as bytes.
pub(crate) fn value_bytes(value: ValueRef<'_>) -> Option<Vec<u8>> {
    match value {
        ValueRef::Text(bytes) | ValueRef::Blob(bytes) => Some(bytes.to_vec()),
        _ => None,
    }
}

/// One `key → value` lookup in a `cursorDiskKV`-style table.
pub(crate) fn kv_get(connection: &Connection, table: &str, key: &str) -> Option<Vec<u8>> {
    let mut statement = connection
        .prepare_cached(&format!("select value from {table} where key = ?1"))
        .ok()?;
    statement
        .query_row([key], |row| Ok(value_bytes(row.get_ref(0)?)))
        .optional()
        .ok()
        .flatten()
        .flatten()
}

pub(crate) fn kv_json(connection: &Connection, table: &str, key: &str) -> Option<Value> {
    kv_get(connection, table, key).and_then(|bytes| json_of(&bytes))
}

/// Parse bytes as JSON when they look like a JSON object or array.
pub(crate) fn json_of(bytes: &[u8]) -> Option<Value> {
    let first = bytes.iter().find(|byte| !byte.is_ascii_whitespace())?;
    if *first != b'{' && *first != b'[' {
        return None;
    }
    serde_json::from_slice(bytes).ok()
}

// ----------------------------- Blob stores -----------------------------

/// Where a conversation's blobs live.
pub(crate) enum BlobStore<'a> {
    /// `cursorDiskKV` rows keyed `agentKv:blob:<sha256 hex>` (TUI 2.x, desktop app).
    AgentKv(&'a Connection),
    /// The old Cursor CLI `blobs(id, data)` table, keyed by the hex ID.
    Blobs(&'a Connection),
}

impl BlobStore<'_> {
    pub(crate) fn get(&self, id: &str) -> Option<Vec<u8>> {
        match self {
            Self::AgentKv(connection) => {
                kv_get(connection, "cursorDiskKV", &format!("agentKv:blob:{id}"))
            }
            Self::Blobs(connection) => {
                let mut statement = connection
                    .prepare_cached("select data from blobs where id = ?1")
                    .ok()?;
                statement
                    .query_row([id], |row| Ok(value_bytes(row.get_ref(0)?)))
                    .optional()
                    .ok()
                    .flatten()
                    .flatten()
            }
        }
    }

    /// Every JSON blob in insertion order. Only meaningful for a store that holds one
    /// conversation (a TUI 2.x `session.sqlite`).
    pub(crate) fn all_json_in_insert_order(&self) -> Vec<(String, Value)> {
        let (sql, prefix) = match self {
            Self::AgentKv(_) => (
                "select key, value from cursorDiskKV where key >= 'agentKv:blob:' \
                 and key < 'agentKv:blob;' order by rowid",
                "agentKv:blob:",
            ),
            Self::Blobs(_) => ("select id, data from blobs order by rowid", ""),
        };
        let connection = match self {
            Self::AgentKv(connection) | Self::Blobs(connection) => connection,
        };
        let Ok(mut statement) = connection.prepare(sql) else {
            return Vec::new();
        };
        let rows = statement.query_map([], |row| {
            let key: String = match row.get_ref(0)? {
                ValueRef::Text(bytes) => String::from_utf8_lossy(bytes).to_string(),
                ValueRef::Blob(bytes) => hex(bytes),
                _ => String::new(),
            };
            Ok((key, value_bytes(row.get_ref(1)?)))
        });
        let Ok(rows) = rows else {
            return Vec::new();
        };
        rows.filter_map(Result::ok)
            .filter_map(|(key, bytes)| {
                let value = json_of(&bytes?)?;
                Some((key.trim_start_matches(prefix).to_string(), value))
            })
            .collect()
    }
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    let text = text.trim();
    if text.len() % 2 != 0 {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(text.get(index..index + 2)?, 16).ok())
        .collect()
}

// ----------------------------- Protobuf -----------------------------

/// One wire-format field. Only length-delimited values are kept; numbers are skipped.
enum Field<'a> {
    Bytes(u32, &'a [u8]),
    Other,
}

fn varint(bytes: &[u8], position: &mut usize) -> Option<u64> {
    let mut value = 0u64;
    let mut shift = 0u32;
    loop {
        let byte = *bytes.get(*position)?;
        *position += 1;
        value |= u64::from(byte & 0x7f) << shift;
        if byte < 0x80 {
            return Some(value);
        }
        shift += 7;
        if shift > 63 {
            return None;
        }
    }
}

/// Decode one protobuf message's top-level fields; `None` when the bytes are not one.
fn fields(bytes: &[u8]) -> Option<Vec<Field<'_>>> {
    let mut out = Vec::new();
    let mut position = 0usize;
    while position < bytes.len() {
        let key = varint(bytes, &mut position)?;
        let number = u32::try_from(key >> 3).ok()?;
        if number == 0 {
            return None;
        }
        match key & 7 {
            0 => {
                varint(bytes, &mut position)?;
                out.push(Field::Other);
            }
            1 => {
                position = position.checked_add(8)?;
                out.push(Field::Other);
            }
            2 => {
                let length = usize::try_from(varint(bytes, &mut position)?).ok()?;
                let end = position.checked_add(length)?;
                out.push(Field::Bytes(number, bytes.get(position..end)?));
                position = end;
            }
            5 => {
                position = position.checked_add(4)?;
                out.push(Field::Other);
            }
            _ => return None,
        }
        if position > bytes.len() {
            return None;
        }
    }
    Some(out)
}

/// What a blob ID points at.
#[derive(Clone)]
enum Resolved {
    Message(Value),
    /// A non-JSON blob: another protobuf node.
    Node(Vec<u8>),
    Missing,
}

/// The messages of a conversation, in order, starting from its root node.
///
/// The root lists message IDs as one repeated 32-byte field; the field number is not assumed.
/// Of the 32-byte fields at one level, the field whose IDs resolve to the most JSON messages
/// is the list. When no field at a level resolves to messages, nested messages and referenced
/// non-JSON blobs are searched, a few levels deep.
pub(crate) fn messages_from_root(store: &BlobStore<'_>, root: &[u8]) -> Vec<(String, Value)> {
    let mut cache: HashMap<String, Resolved> = HashMap::new();
    let mut resolve = |id: &str| -> Resolved {
        if let Some(found) = cache.get(id) {
            return found.clone();
        }
        let resolved = match store.get(id) {
            None => Resolved::Missing,
            Some(bytes) => match json_of(&bytes) {
                Some(value) => Resolved::Message(value),
                None => Resolved::Node(bytes),
            },
        };
        cache.insert(id.to_string(), resolved.clone());
        resolved
    };
    find_message_list(root, &mut resolve, 0).unwrap_or_default()
}

fn find_message_list(
    node: &[u8],
    resolve: &mut dyn FnMut(&str) -> Resolved,
    depth: usize,
) -> Option<Vec<(String, Value)>> {
    let parsed = fields(node)?;
    let mut by_number: Vec<(u32, Vec<String>)> = Vec::new();
    for field in &parsed {
        if let Field::Bytes(number, value) = field {
            if value.len() == 32 {
                let id = hex(value);
                match by_number.iter_mut().find(|(known, _)| known == number) {
                    Some((_, ids)) => ids.push(id),
                    None => by_number.push((*number, vec![id])),
                }
            }
        }
    }
    let mut best: Option<Vec<(String, Value)>> = None;
    let mut nodes: Vec<Vec<u8>> = Vec::new();
    for (_, ids) in &by_number {
        let mut messages = Vec::new();
        for id in ids {
            match resolve(id) {
                Resolved::Message(value) => messages.push((id.clone(), value)),
                Resolved::Node(bytes) => nodes.push(bytes),
                Resolved::Missing => {}
            }
        }
        if messages.len() > best.as_ref().map_or(0, Vec::len) {
            best = Some(messages);
        }
    }
    if best.is_some() || depth >= MAX_ROOT_DEPTH {
        return best;
    }
    for field in &parsed {
        if let Field::Bytes(_, value) = field {
            if value.len() > 2 && value.len() != 32 {
                if let Some(found) = find_message_list(value, resolve, depth + 1) {
                    return Some(found);
                }
            }
        }
    }
    for bytes in nodes {
        if let Some(found) = find_message_list(&bytes, resolve, depth + 1) {
            return Some(found);
        }
    }
    None
}

/// The conversation of a desktop composer's `conversationState`: a protobuf node, as base64
/// (sometimes after a `~`), whose IDs point into the global `agentKv:blob` table.
pub(crate) fn messages_from_conversation_state(
    store: &BlobStore<'_>,
    state: &str,
) -> Vec<(String, Value)> {
    decode_state(state)
        .map(|root| messages_from_root(store, &root))
        .unwrap_or_default()
}

fn decode_state(state: &str) -> Option<Vec<u8>> {
    let text = state.trim();
    let text = text.strip_prefix('~').unwrap_or(text);
    if text.is_empty() {
        return None;
    }
    base64_decode(text).or_else(|| unhex(text))
}

/// Standard or URL-safe base64, padding optional.
fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let mut buffer = 0u32;
    let mut bits = 0u32;
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            b'\n' | b'\r' => continue,
            _ => return None,
        };
        buffer = (buffer << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// The old Cursor CLI keeps its metadata as hex-encoded JSON in `meta(key, value)`.
pub(crate) fn cursor_cli_meta(connection: &Connection) -> Option<Value> {
    let mut statement = connection
        .prepare("select value from meta order by rowid")
        .ok()?;
    let mut rows = statement.query([]).ok()?;
    while let Ok(Some(row)) = rows.next() {
        let Some(bytes) = row.get_ref(0).ok().and_then(value_bytes) else {
            continue;
        };
        if let Some(value) = json_of(&bytes) {
            return Some(value);
        }
        let text = String::from_utf8_lossy(&bytes);
        if let Some(value) = unhex(&text).and_then(|decoded| json_of(&decoded)) {
            return Some(value);
        }
    }
    None
}

pub(crate) fn root_bytes(store: &BlobStore<'_>, root_id: &str) -> Option<Vec<u8>> {
    let id = root_id.trim();
    if id.is_empty() {
        return None;
    }
    store.get(&id.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn varint_bytes(mut value: u64) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let byte = (value & 0x7f) as u8;
            value >>= 7;
            if value == 0 {
                out.push(byte);
                return out;
            }
            out.push(byte | 0x80);
        }
    }

    pub(crate) fn field_bytes(number: u32, value: &[u8]) -> Vec<u8> {
        let mut out = varint_bytes(u64::from(number) << 3 | 2);
        out.extend(varint_bytes(value.len() as u64));
        out.extend_from_slice(value);
        out
    }

    #[test]
    fn base64_and_uri_helpers() {
        assert_eq!(base64_decode("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(base64_decode("aGVsbG8").unwrap(), b"hello");
        assert_eq!(decode_state("~aGk=").unwrap(), b"hi");
        assert_eq!(uri_path(Path::new("/a b/c#d")), "/a%20b/c%23d");
        assert_eq!(uri_path(Path::new("C:\\x\\我")), "/C:/x/我");
    }

    #[test]
    fn root_message_list_is_found_by_resolving_ids() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch("create table cursorDiskKV (key text unique, value blob)")
            .unwrap();
        let ids: Vec<[u8; 32]> = (1..=3u8).map(|n| [n; 32]).collect();
        let messages = [
            r#"{"role":"user","content":"hi"}"#,
            r#"{"role":"assistant","content":[{"type":"text","text":"hello"}]}"#,
            r#"{"role":"user","content":"again"}"#,
        ];
        for (id, message) in ids.iter().zip(messages) {
            connection
                .execute(
                    "insert into cursorDiskKV values (?1, ?2)",
                    (format!("agentKv:blob:{}", hex(id)), message.as_bytes()),
                )
                .unwrap();
        }
        // A nested node holds the list; the root also carries an unrelated 32-byte field.
        let mut list = Vec::new();
        for id in [ids[0], ids[1], ids[2], ids[1]] {
            list.extend(field_bytes(1, &id));
        }
        let mut root = field_bytes(9, b"file:///synthetic/project");
        root.extend(field_bytes(4, &[9u8; 32]));
        root.extend(field_bytes(2, &list));
        let store = BlobStore::AgentKv(&connection);
        let found = messages_from_root(&store, &root);
        let roles: Vec<&str> = found
            .iter()
            .map(|(_, value)| value["role"].as_str().unwrap())
            .collect();
        assert_eq!(roles, ["user", "assistant", "user", "assistant"]);
        assert_eq!(store.all_json_in_insert_order().len(), 3);
    }
}
