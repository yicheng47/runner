use std::collections::BTreeMap;
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};
use serde_json::json;

pub use runner_core::protocol::mcp::McpClientStatus;

pub use runner_core::protocol::mcp::McpClientId;

fn args_match_current(args: &[String]) -> bool {
    args.is_empty()
}

pub fn copilot_status_at(path: &Path, binary_path: &str) -> Result<McpClientStatus> {
    claude_code_status_at(path, binary_path)
}

fn json_args(value: Option<&serde_json::Value>) -> Vec<String> {
    value
        .and_then(|value| value.as_array())
        .map(|args| {
            args.iter()
                .filter_map(|arg| arg.as_str().map(ToOwned::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

pub fn claude_code_status_at(path: &Path, binary_path: &str) -> Result<McpClientStatus> {
    if !path.exists() {
        return Ok(McpClientStatus::empty());
    }
    let raw = std::fs::read_to_string(path)
        .map_err(|e| Error::msg(format!("read {}: {e}", path.display())))?;
    if raw.trim().is_empty() {
        return Ok(McpClientStatus::empty());
    }
    let val: serde_json::Value = serde_json::from_str(&raw)
        .map_err(|e| Error::msg(format!("parse {}: {e}", path.display())))?;
    let entry = val
        .get("mcpServers")
        .and_then(|servers| servers.get("runner"));
    let Some(entry) = entry else {
        return Ok(McpClientStatus::empty());
    };
    let command = entry
        .get("command")
        .and_then(|command| command.as_str())
        .map(ToOwned::to_owned);
    let args = json_args(entry.get("args"));
    let matches_current = command.as_deref() == Some(binary_path) && args_match_current(&args);
    Ok(McpClientStatus {
        registered: true,
        matches_current,
        command,
        args,
    })
}

fn toml_args(item: Option<&toml_edit::Item>) -> Vec<String> {
    item.and_then(|item| item.as_array())
        .map(|args| {
            args.iter()
                .filter_map(|arg| arg.as_str().map(ToOwned::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

pub fn codex_status_at(path: &Path, binary_path: &str) -> Result<McpClientStatus> {
    if !path.exists() {
        return Ok(McpClientStatus::empty());
    }
    let raw = std::fs::read_to_string(path)
        .map_err(|e| Error::msg(format!("read {}: {e}", path.display())))?;
    let doc: toml_edit::DocumentMut = raw
        .parse()
        .map_err(|e| Error::msg(format!("parse {}: {e}", path.display())))?;
    let entry = doc
        .get("mcp_servers")
        .and_then(|item| item.as_table_like())
        .and_then(|servers| servers.get("runner"));
    let Some(entry) = entry else {
        return Ok(McpClientStatus::empty());
    };
    let entry_table = entry
        .as_table_like()
        .ok_or_else(|| Error::msg("mcp_servers.runner is not a table"))?;
    let command = entry_table
        .get("command")
        .and_then(|command| command.as_str())
        .map(ToOwned::to_owned);
    let args = toml_args(entry_table.get("args"));
    let matches_current = command.as_deref() == Some(binary_path) && args_match_current(&args);
    Ok(McpClientStatus {
        registered: true,
        matches_current,
        command,
        args,
    })
}

pub fn remove_runner_entry(client: McpClientId, path: &Path, binary_path: &str) -> Result<bool> {
    let status = client.status_at(path, binary_path)?;
    if !status.registered || !status.matches_current {
        return Ok(false);
    }
    write_entry_at(path, client, "runner", None, false)?;
    Ok(true)
}

pub use runner_core::protocol::mcp::McpServerDefinition;

pub use runner_core::protocol::mcp::McpServerClientEntry;

pub use runner_core::protocol::mcp::McpServerEntry;

pub use runner_core::protocol::mcp::McpCatalog;

#[derive(Clone)]
pub enum NativeEntry {
    Claude(serde_json::Value),
    Json(serde_json::Value, crate::runtimes::McpJsonParser),
    Toml(toml_edit::Table),
}

impl NativeEntry {
    fn definition(&self) -> Option<McpServerDefinition> {
        match self {
            Self::Claude(value) => McpServerDefinition::from_claude(value),
            Self::Json(value, parse) => parse(value),
            Self::Toml(table) => McpServerDefinition::from_toml(table),
        }
    }

    fn disabled(&self, client: McpClientId) -> bool {
        match (client, self) {
            (McpClientId::Codex, Self::Toml(table)) => {
                table.get("enabled").and_then(toml_edit::Item::as_bool) == Some(false)
            }
            (
                McpClientId::OpenCode | McpClientId::Antigravity,
                Self::Claude(value) | Self::Json(value, _),
            ) => value.get("disabled").and_then(serde_json::Value::as_bool) == Some(true),
            _ => false,
        }
    }

    fn text(&self, name: &str) -> String {
        match self {
            Self::Claude(value) | Self::Json(value, _) => {
                serde_json::to_string_pretty(value).expect("a serde_json::Value always serializes")
            }
            Self::Toml(table) => {
                let mut doc = toml_edit::DocumentMut::new();
                let mut parent = toml_edit::Table::new();
                parent.set_implicit(true);
                parent.insert(name, toml_edit::Item::Table(table.clone()));
                doc.insert("mcp_servers", toml_edit::Item::Table(parent));
                doc.to_string()
            }
        }
    }
}

fn read_config(path: &Path) -> Result<String> {
    match std::fs::read_to_string(path) {
        Ok(raw) => Ok(raw),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(Error::msg(format!("read {}: {e}", path.display()))),
    }
}

fn read_entries_at(path: &Path, client: McpClientId) -> Result<BTreeMap<String, NativeEntry>> {
    if let Some(result) = crate::runtimes::adapter(client.runtime()).read_mcp_entries(path) {
        return result;
    }
    let raw = read_config(path)?;
    if raw.trim().is_empty() {
        return Ok(BTreeMap::new());
    }
    if client.is_json() {
        let value: serde_json::Value = serde_json::from_str(&raw)
            .map_err(|e| Error::msg(format!("parse {}: {e}", path.display())))?;
        let object = value
            .as_object()
            .ok_or_else(|| Error::msg(format!("{} is not a JSON object", path.display())))?;
        match object.get("mcpServers") {
            None => Ok(BTreeMap::new()),
            Some(servers) => Ok(servers
                .as_object()
                .ok_or_else(|| {
                    Error::msg(format!(
                        "{}::mcpServers is not a JSON object",
                        path.display()
                    ))
                })?
                .iter()
                .map(|(name, value)| (name.clone(), NativeEntry::Claude(value.clone())))
                .collect()),
        }
    } else {
        let doc: toml_edit::DocumentMut = raw
            .parse()
            .map_err(|e| Error::msg(format!("parse {}: {e}", path.display())))?;
        let Some(servers) = doc.get("mcp_servers") else {
            return Ok(BTreeMap::new());
        };
        servers
            .as_table_like()
            .ok_or_else(|| Error::msg(format!("{}: mcp_servers is not a table", path.display())))?
            .iter()
            .map(|(name, item)| {
                let table = item.clone().into_table().map_err(|_| {
                    Error::msg(format!(
                        "{}: mcp_servers.{name} is not a table",
                        path.display()
                    ))
                })?;
                Ok((name.into(), NativeEntry::Toml(table)))
            })
            .collect()
    }
}

fn catalog_at(paths: &BTreeMap<McpClientId, PathBuf>) -> McpCatalog {
    let sources: BTreeMap<_, _> = paths
        .iter()
        .map(|(&client, path)| (client, read_entries_at(path, client)))
        .collect();
    let mut entries = BTreeMap::<String, McpServerEntry>::new();
    for (&client, source) in &sources {
        if let Ok(servers) = source {
            for (name, native) in servers {
                entries
                    .entry(name.clone())
                    .or_insert_with(|| McpServerEntry {
                        name: name.clone(),
                        clients: BTreeMap::new(),
                    })
                    .clients
                    .insert(
                        client,
                        McpServerClientEntry {
                            registered: true,
                            disabled: native.disabled(client),
                            native_text: native.text(name),
                            definition: native.definition(),
                            ..Default::default()
                        },
                    );
            }
        }
    }
    for entry in entries.values_mut() {
        let snapshots = entry.clients.clone();
        for (&client, source) in &sources {
            let slot = entry.clients.entry(client).or_default();
            slot.error = source.as_ref().err().map(ToString::to_string);
            slot.conflicting = slot.registered
                && snapshots.iter().any(|(&other, copy)| {
                    other != client
                        && (copy.definition != slot.definition
                            || (copy.definition.is_none() && copy.native_text != slot.native_text))
                });
        }
    }
    McpCatalog {
        servers: entries.into_values().collect(),
        client_paths: paths
            .get(&McpClientId::Trae)
            .cloned()
            .into_iter()
            .map(|path| (McpClientId::Trae, path))
            .collect(),
    }
}

fn client_paths(home: &Path) -> BTreeMap<McpClientId, PathBuf> {
    client_paths_with_env(home, &Default::default())
}
fn client_paths_with_env(
    home: &Path,
    env: &BTreeMap<String, String>,
) -> BTreeMap<McpClientId, PathBuf> {
    McpClientId::all()
        .into_iter()
        .map(|client| {
            (
                client,
                crate::runtimes::adapter(client.runtime())
                    .mcp_path(home, env)
                    .expect("MCP client has a config path"),
            )
        })
        .collect()
}

pub fn mcp_catalog(home: &Path) -> Result<McpCatalog> {
    mcp_catalog_with_env(home, &Default::default())
}
pub(crate) fn account_mcp_env(
    core: &crate::AppCore,
    id: Option<&str>,
    name: Option<&str>,
) -> Result<BTreeMap<String, String>> {
    let env = core
        .runtime_shell_env
        .read()
        .map_err(|_| Error::msg("runtime shell environment lock poisoned"))?
        .vars
        .clone();
    let mut env =
        crate::runtimes::claude_code::accounts::sharing::account_config_env(&core.db, env, id)?;
    if let Some(id) = id {
        let state = crate::runtimes::claude_code::accounts::load(&core.db)?;
        if let Some(account) = state
            .accounts
            .iter()
            .find(|a| a.id == id)
            .filter(|_| state.sharing.contains_key(id))
        {
            let own = crate::runtimes::claude_code::accounts::sharing::mcp_path(account);
            if name.is_none()
                || name.is_some_and(|name| {
                    read_entries_at(&own, McpClientId::ClaudeCode)
                        .is_ok_and(|entries| entries.contains_key(name))
                })
            {
                env.insert(
                    crate::runtimes::claude_code::accounts::sharing::MAIN_MCP.into(),
                    own.to_string_lossy().into_owned(),
                );
            }
        }
    }
    Ok(env)
}

pub(crate) fn account_mcp_catalog(
    core: &crate::AppCore,
    home: &Path,
    id: Option<&str>,
) -> Result<McpCatalog> {
    let own_env = account_mcp_env(core, id, None)?;
    let shared_env = crate::runtimes::claude_code::accounts::sharing::account_config_env(
        &core.db,
        own_env.clone(),
        id,
    )?;
    let mut catalog = mcp_catalog_with_env(home, &shared_env)?;
    if own_env == shared_env {
        return Ok(catalog);
    }
    let own = mcp_catalog_with_env(home, &own_env)?;
    for entry in own.servers {
        let Some(slot) = entry
            .clients
            .get(&McpClientId::ClaudeCode)
            .filter(|slot| slot.registered)
        else {
            continue;
        };
        if let Some(existing) = catalog.servers.iter_mut().find(|s| s.name == entry.name) {
            existing
                .clients
                .insert(McpClientId::ClaudeCode, slot.clone());
        } else {
            catalog.servers.push(entry);
        }
    }
    catalog.servers.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(catalog)
}

pub fn mcp_catalog_with_env(home: &Path, env: &BTreeMap<String, String>) -> Result<McpCatalog> {
    Ok(catalog_at(&client_paths_with_env(home, env)))
}

// Every toml_edit node here comes out of the parser, which records a span on each one.
const PARSED_SPAN: &str = "a parsed TOML document keeps its spans";

// serde_json validates and locates values; splice only the owned member so unrelated
// JSON whitespace, ordering, and number/string spellings survive byte for byte.
pub(crate) struct JsonMember {
    pub(crate) key: String,
    pub(crate) key_start: usize,
    pub(crate) value: std::ops::Range<usize>,
    comma: Option<usize>,
}

pub(crate) fn json_members(raw: &str) -> Result<(Vec<JsonMember>, usize)> {
    let mut offset = raw
        .find('{')
        .ok_or_else(|| Error::msg("expected JSON object"))?
        + 1;
    let mut members = Vec::new();
    loop {
        offset += raw[offset..].len() - raw[offset..].trim_start().len();
        match raw.as_bytes().get(offset) {
            Some(b'}') => return Ok((members, offset)),
            Some(_) => {}
            None => return Err(Error::msg("unterminated JSON object")),
        }
        let key_start = offset;
        let mut keys = serde_json::Deserializer::from_str(&raw[offset..]).into_iter::<String>();
        let key = keys
            .next()
            .ok_or_else(|| Error::msg("unterminated JSON object"))?
            .map_err(|e| Error::msg(e.to_string()))?;
        offset += keys.byte_offset();
        offset += raw[offset..]
            .find(':')
            .ok_or_else(|| Error::msg("expected ':' after a JSON member key"))?
            + 1;
        offset += raw[offset..].len() - raw[offset..].trim_start().len();
        let start = offset;
        let mut values =
            serde_json::Deserializer::from_str(&raw[offset..]).into_iter::<serde::de::IgnoredAny>();
        values
            .next()
            .ok_or_else(|| Error::msg("unterminated JSON object"))?
            .map_err(|e| Error::msg(e.to_string()))?;
        offset += values.byte_offset();
        let end = offset;
        offset += raw[offset..].len() - raw[offset..].trim_start().len();
        let comma = (raw.as_bytes().get(offset) == Some(&b',')).then_some(offset);
        if comma.is_some() {
            offset += 1;
        }
        members.push(JsonMember {
            key,
            key_start,
            value: start..end,
            comma,
        });
    }
}

fn replace_json_member(raw: &str, name: &str, value: Option<&serde_json::Value>) -> Result<String> {
    let (members, close) = json_members(raw)?;
    let mut out = raw.to_owned();
    if let Some((index, member)) = members.iter().enumerate().find(|(_, m)| m.key == name) {
        if let Some(value) = value {
            out.replace_range(
                member.value.clone(),
                &serde_json::to_string_pretty(value)
                    .expect("a serde_json::Value always serializes"),
            );
        } else {
            out.replace_range(member.key_start..member.value.end, "");
            if let Some(comma) = member.comma {
                let shifted = comma - (member.value.end - member.key_start);
                out.replace_range(shifted..shifted + 1, "");
            } else if index > 0 {
                let comma = members[index - 1]
                    .comma
                    .expect("a member followed by another member is comma-terminated");
                out.replace_range(comma..comma + 1, "");
            }
        }
    } else if let Some(value) = value {
        let text = format!(
            "{}: {}",
            serde_json::to_string(name).expect("a string always serializes"),
            serde_json::to_string_pretty(value).expect("a serde_json::Value always serializes")
        );
        out.insert_str(close, &text);
        if let Some(last) = members.last() {
            out.insert(last.value.end, ',');
        }
    }
    Ok(out)
}

fn line_range(raw: &str, span: std::ops::Range<usize>) -> std::ops::Range<usize> {
    let start = raw[..span.start].rfind('\n').map_or(0, |i| i + 1);
    let end = raw[span.end..]
        .find('\n')
        .map_or(raw.len(), |i| span.end + i + 1);
    start..end
}

fn table_ranges(raw: &str, table: &toml_edit::Table, ranges: &mut Vec<std::ops::Range<usize>>) {
    if !table.is_implicit() && !table.is_dotted() {
        if let Some(span) = table.span().filter(|s| !s.is_empty()) {
            let mut range = line_range(raw, span);
            if let Some(prefix) = table.decor().prefix().and_then(|p| p.span()) {
                range.start = range.start.min(prefix.start);
            }
            ranges.push(range);
        }
    }
    for (keys, value) in table.get_values() {
        if let (Some(key), Some(value)) = (keys.first().and_then(|k| k.span()), value.span()) {
            let mut range = line_range(raw, key.start..value.end);
            if let Some(prefix) = keys
                .first()
                .and_then(|key| key.leaf_decor().prefix())
                .and_then(|prefix| prefix.span())
            {
                range.start = range.start.min(prefix.start);
            }
            ranges.push(range);
        }
    }
    for (_, item) in table.iter() {
        match item {
            toml_edit::Item::Table(child) => table_ranges(raw, child, ranges),
            toml_edit::Item::ArrayOfTables(array) => {
                for child in array.iter() {
                    table_ranges(raw, child, ranges);
                }
            }
            _ => {}
        }
    }
}

fn inline_entry_text(table: toml_edit::Table) -> String {
    let mut inline = table.into_inline_table();
    inline.fmt();
    inline.to_string()
}

// DocumentMut emits LF after every value/header. Use the parser's original spans
// for the write boundary so CRLF, an absent final newline, and interleaved tables survive.
fn splice_toml_entry(
    raw: &str,
    name: &str,
    replacement: Option<toml_edit::Table>,
) -> Result<String> {
    let parsed = toml_edit::Document::parse(raw).map_err(|e| Error::msg(e.to_string()))?;
    let parent = parsed.get("mcp_servers");
    let mut out = raw.to_owned();
    if let Some(inline) = parent.and_then(toml_edit::Item::as_inline_table) {
        let members: Vec<_> = inline
            .iter()
            .map(|(key, value)| {
                (
                    key,
                    inline
                        .key(key)
                        .expect("the key comes from this table")
                        .span()
                        .expect(PARSED_SPAN),
                    value.span().expect(PARSED_SPAN),
                )
            })
            .collect();
        let span = inline.span().expect(PARSED_SPAN);
        if let Some((index, (_, key, value))) = members
            .iter()
            .enumerate()
            .find(|(_, (key, _, _))| *key == name)
        {
            if let Some(table) = replacement {
                out.replace_range(value.clone(), &inline_entry_text(table));
            } else {
                let mut range = key.start..value.end;
                if let Some((_, next, _)) = members.get(index + 1) {
                    if let Some(comma) = raw[value.end..next.start].find(',') {
                        range.end = value.end + comma + 1;
                    }
                } else if index > 0 {
                    let previous = &members[index - 1].2;
                    if let Some(comma) = raw[previous.end..key.start].find(',') {
                        range.start = previous.end + comma;
                    }
                } else if let Some(comma) = raw[value.end..span.end - 1].find(',') {
                    range.end = value.end + comma + 1;
                }
                out.replace_range(range, "");
            }
        } else if let Some(table) = replacement {
            let text = format!(
                "{} = {}",
                toml_edit::Key::new(name),
                inline_entry_text(table)
            );
            out.insert_str(span.end - 1, &text);
            if let Some((_, _, last)) = members.last() {
                if !raw[last.end..span.end - 1].contains(',') {
                    out.insert(last.end, ',');
                }
            }
        }
        out.parse::<toml_edit::DocumentMut>()
            .map_err(|e| Error::msg(format!("Cannot update this TOML entry in place: {e}")))?;
        return Ok(out);
    }
    let existing = parent.and_then(|p| p.get(name));
    if let Some(value) = existing.and_then(toml_edit::Item::as_inline_table) {
        if let Some(table) = replacement {
            out.replace_range(value.span().expect(PARSED_SPAN), &inline_entry_text(table));
        } else {
            let key = parent
                .expect("the entry was read out of this parent")
                .as_table()
                .expect("a non-inline parent holding an entry is a table")
                .key(name)
                .expect("the entry was read out of this parent")
                .span()
                .expect(PARSED_SPAN);
            out.replace_range(
                line_range(raw, key.start..value.span().expect(PARSED_SPAN).end),
                "",
            );
        }
        return Ok(out);
    }
    let mut ranges = Vec::new();
    if let Some(table) = existing.and_then(toml_edit::Item::as_table) {
        table_ranges(raw, table, &mut ranges);
    }
    ranges.sort_by_key(|r| r.start);
    let mut merged: Vec<std::ops::Range<usize>> = Vec::new();
    for range in ranges {
        if let Some(last) = merged.last_mut().filter(|last| last.end >= range.start) {
            last.end = last.end.max(range.end);
        } else {
            merged.push(range);
        }
    }
    let append = existing
        .and_then(toml_edit::Item::as_table)
        .is_some_and(toml_edit::Table::is_dotted);
    let insertion = merged.first().map_or(raw.len(), |range| range.start);
    for range in merged.iter().rev() {
        out.replace_range(range.clone(), "");
    }
    let insertion = if append { out.len() } else { insertion };
    if let Some(mut table) = replacement {
        table.set_implicit(false);
        table.set_dotted(false);
        let mut text = NativeEntry::Toml(table).text(name);
        if insertion > 0 && !out[..insertion].ends_with('\n') {
            text.insert(0, '\n');
        }
        out.insert_str(insertion, &text);
    }
    // Reject unusual dotted/inline forms we cannot patch without altering another entry.
    out.parse::<toml_edit::DocumentMut>()
        .map_err(|e| Error::msg(format!("Cannot update this TOML entry in place: {e}")))?;
    Ok(out)
}

fn write_entry_at(
    path: &Path,
    client: McpClientId,
    name: &str,
    entry: Option<NativeEntry>,
    merge: bool,
) -> Result<()> {
    if client == McpClientId::Trae {
        return crate::runtimes::codex::codex_trust::with_config_lock(|| {
            write_entry_at_unlocked(path, client, name, entry, merge)
        });
    }
    write_entry_at_unlocked(path, client, name, entry, merge)
}

fn write_entry_at_unlocked(
    path: &Path,
    client: McpClientId,
    name: &str,
    entry: Option<NativeEntry>,
    merge: bool,
) -> Result<()> {
    if let Some(result) =
        crate::runtimes::adapter(client.runtime()).write_mcp_entry(path, name, entry.clone(), merge)
    {
        return result;
    }
    let raw = read_config(path)?;
    let existing = read_entries_at(path, client)?;
    if entry.is_none() && !existing.contains_key(name) {
        return Ok(());
    }
    let output = if client.is_json() {
        let raw = if raw.trim().is_empty() { "{}" } else { &raw };
        let (members, _) = json_members(raw)?;
        let server_member = members.iter().find(|m| m.key == "mcpServers");
        let value = match entry {
            Some(NativeEntry::Claude(mut value)) => {
                if merge {
                    if let Some(NativeEntry::Claude(old)) = existing.get(name) {
                        let mut base = old.as_object().cloned().unwrap_or_default();
                        if client.config().preserve_disabled {
                            if let Some(disabled) = base.get("disabled") {
                                value["disabled"] = disabled.clone();
                            }
                        }
                        for key in ["type", "command", "args", "env", "url", "headers"] {
                            base.remove(key);
                        }
                        base.extend(
                            value
                                .as_object()
                                .expect("a Claude entry is validated as a JSON object")
                                .clone(),
                        );
                        value = serde_json::Value::Object(base);
                    }
                }
                Some(value)
            }
            None => None,
            _ => unreachable!(),
        };
        if let Some(member) = server_member {
            let updated = replace_json_member(&raw[member.value.clone()], name, value.as_ref())?;
            let mut out = raw.to_owned();
            out.replace_range(member.value.clone(), &updated);
            out
        } else {
            let value = value.expect("a removal with no mcpServers member returned early");
            replace_json_member(raw, "mcpServers", Some(&json!({ name: value })))?
        }
    } else {
        let replacement = match entry {
            Some(NativeEntry::Toml(mut table)) => {
                if merge {
                    if let Some(NativeEntry::Toml(old)) = existing.get(name) {
                        let definition = McpServerDefinition::from_toml(&table)
                            .expect("a merge always writes a table built from a definition");
                        table = old.clone();
                        definition.write_toml(&mut table);
                        if let NativeEntry::Toml(native) = translated(&definition, client)? {
                            if let Some(kind) = native.get("type") {
                                table["type"] = kind.clone();
                                table.remove("http_headers");
                                table.remove("headers");
                                if let Some(headers) = native.get("headers") {
                                    table["headers"] = headers.clone();
                                }
                            }
                        }
                    }
                }
                Some(table)
            }
            None => None,
            _ => unreachable!(),
        };
        splice_toml_entry(&raw, name, replacement)
            .map_err(|e| Error::msg(format!("{}: {e}", path.display())))?
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| Error::msg(format!("mkdir {}: {e}", parent.display())))?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    options.mode(0o600);
    options
        .open(path)
        .and_then(|mut file| file.write_all(output.as_bytes()))
        .map_err(|e| Error::msg(format!("write {}: {e}", path.display())))
}

fn translated(definition: &McpServerDefinition, client: McpClientId) -> Result<NativeEntry> {
    (client.config().translate)(definition)
}

pub(crate) fn json_entry(definition: &McpServerDefinition) -> Result<NativeEntry> {
    Ok(NativeEntry::Claude(definition.to_claude()))
}

pub(crate) fn toml_entry(definition: &McpServerDefinition) -> Result<NativeEntry> {
    let mut table = toml_edit::Table::new();
    definition.write_toml(&mut table);
    Ok(NativeEntry::Toml(table))
}

fn copy_at(
    paths: &BTreeMap<McpClientId, PathBuf>,
    from: McpClientId,
    to: McpClientId,
    name: &str,
) -> Result<()> {
    let source = read_entries_at(&paths[&from], from)?;
    let entry = source.get(name).ok_or_else(|| {
        Error::msg(format!(
            "{}: {name} is not registered",
            paths[&from].display()
        ))
    })?;
    let definition = entry.definition().ok_or_else(|| {
        Error::msg(format!(
            "{name} cannot be translated; add it with {}'s CLI",
            to.label()
        ))
    })?;
    write_entry_at(
        &paths[&to],
        to,
        name,
        Some(translated(&definition, to)?),
        true,
    )
}

pub fn mcp_copy_server(home: &Path, from: McpClientId, to: McpClientId, name: &str) -> Result<()> {
    copy_at(&client_paths(home), from, to, name)
}

pub fn mcp_remove_server(home: &Path, client: McpClientId, name: &str) -> Result<()> {
    mcp_remove_server_with_env(home, &Default::default(), client, name)
}
pub fn mcp_remove_server_with_env(
    home: &Path,
    env: &BTreeMap<String, String>,
    client: McpClientId,
    name: &str,
) -> Result<()> {
    write_entry_at(
        &client_paths_with_env(home, env)[&client],
        client,
        name,
        None,
        false,
    )
}
pub fn mcp_copy_server_with_env(
    home: &Path,
    env: &BTreeMap<String, String>,
    from: McpClientId,
    to: McpClientId,
    name: &str,
) -> Result<()> {
    copy_at(&client_paths_with_env(home, env), from, to, name)
}

fn parse_native(client: McpClientId, name: &str, text: &str) -> Result<NativeEntry> {
    if client.is_json() {
        let value: serde_json::Value =
            serde_json::from_str(text).map_err(|e| Error::msg(format!("Invalid JSON: {e}")))?;
        if !value.is_object() {
            return Err(Error::msg("The MCP entry must be a JSON object"));
        }
        Ok(
            match crate::runtimes::adapter(client.runtime()).mcp_json_parser() {
                Some(parse) => NativeEntry::Json(value, parse),
                None => NativeEntry::Claude(value),
            },
        )
    } else {
        let mut doc: toml_edit::DocumentMut = text
            .parse()
            .map_err(|e| Error::msg(format!("Invalid TOML: {e}")))?;
        if let Some(servers) = doc.get("mcp_servers") {
            let servers = servers
                .as_table_like()
                .ok_or_else(|| Error::msg("mcp_servers must be a table"))?;
            if doc.len() != 1 || servers.len() != 1 || !servers.contains_key(name) {
                return Err(Error::msg(format!("Edit only the mcp_servers.{name} table; rename servers through the agent's CLI")));
            }
            let table = servers
                .get(name)
                .expect("contains_key was checked above")
                .clone()
                .into_table()
                .map_err(|_| Error::msg("The MCP entry must be a TOML table"))?;
            Ok(NativeEntry::Toml(table))
        } else {
            Ok(NativeEntry::Toml(std::mem::take(doc.as_table_mut())))
        }
    }
}

pub fn validate_mcp_edit(
    client: McpClientId,
    name: &str,
    text: &str,
    also: &[McpClientId],
) -> Result<()> {
    also_update_entries(client, &parse_native(client, name, text)?, also).map(|_| ())
}

/// The entry each also-update target will receive, translated before any
/// file is written so a target that cannot take it leaves every file alone.
fn also_update_entries(
    client: McpClientId,
    native: &NativeEntry,
    also: &[McpClientId],
) -> Result<Vec<(McpClientId, NativeEntry)>> {
    let targets: Vec<_> = McpClientId::all()
        .into_iter()
        .filter(|&other| other != client && also.contains(&other))
        .collect();
    if targets.is_empty() {
        return Ok(Vec::new());
    }
    let Some(definition) = native.definition() else {
        return Err(Error::msg("This transport cannot be translated. Turn off Also update and edit each agent's config with its own CLI."));
    };
    targets
        .into_iter()
        .map(|other| {
            translated(&definition, other)
                .map(|entry| (other, entry))
                .map_err(|e| {
                    Error::msg(format!("{e}. Turn off Also update for {}.", other.label()))
                })
        })
        .collect()
}

fn edit_at(
    paths: &BTreeMap<McpClientId, PathBuf>,
    client: McpClientId,
    name: &str,
    text: &str,
    also: &[McpClientId],
) -> Result<()> {
    let native = parse_native(client, name, text)?;
    let targets = also_update_entries(client, &native, also)?;
    let mut errors = Vec::new();
    if let Err(e) = write_entry_at(&paths[&client], client, name, Some(native), false) {
        errors.push(e.to_string());
    }
    for (other, entry) in targets {
        if let Err(e) = write_entry_at(&paths[&other], other, name, Some(entry), true) {
            errors.push(e.to_string());
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(Error::msg(errors.join("\n")))
    }
}

pub fn mcp_edit_server(
    home: &Path,
    client: McpClientId,
    name: &str,
    native_text: &str,
    also: &[McpClientId],
) -> Result<()> {
    edit_at(&client_paths(home), client, name, native_text, also)
}
pub fn mcp_edit_server_with_env(
    home: &Path,
    env: &BTreeMap<String, String>,
    client: McpClientId,
    name: &str,
    native_text: &str,
    also: &[McpClientId],
) -> Result<()> {
    edit_at(
        &client_paths_with_env(home, env),
        client,
        name,
        native_text,
        also,
    )
}

#[cfg(test)]
#[path = "mcp_tests.rs"]
mod tests;

#[cfg(unix)]
#[test]
fn mcp_catalog_golden() {
    let home = tempfile::tempdir().unwrap();
    let mut rows = Vec::new();
    for client in McpClientId::all() {
        let path = client.config_path(home.path());
        let definition = McpServerDefinition::Stdio {
            command: "/golden/runner-mcp".into(),
            args: Vec::new(),
            env: BTreeMap::new(),
        };
        let status = |path: &Path| client.status_at(path, "/golden/runner-mcp").unwrap();
        let empty = status(&path);
        write_entry_at(
            &path,
            client,
            "runner",
            Some(translated(&definition, client).unwrap()),
            false,
        )
        .unwrap();
        let registered = status(&path);
        let written = std::fs::read_to_string(&path).unwrap();
        let removed = remove_runner_entry(client, &path, "/golden/runner-mcp").unwrap();
        let after = std::fs::read_to_string(&path).unwrap();
        rows.push(serde_json::json!({"client":client,"key":client.key(),"runtime":client.runtime(),"label":client.label(),"config_file":client.config_file(),"path":path,"json":client.is_json(),"entry_key":client.entry_key("runner"),"empty":empty,"registered":registered,"written":written,"removed":removed,"after":after}));
    }
    let parses: Vec<_> = ["codex","claude_code","claude-code","ClaudeCode","antigravity","copilot","trae","pi","shell","unknown",""].into_iter().map(|raw| {
        let result = McpClientId::parse(raw);
        serde_json::json!({"raw":raw,"value":result.as_ref().ok(),"error":result.err().map(|error|error.to_string())})
    }).collect();
    let deserialize: Vec<_> = [r#""ClaudeCode""#,r#""Codex""#,r#""Trae""#,r#""Copilot""#,r#""Antigravity""#,r#""claude_code""#,r#""unknown""#,r#"{"Codex":null}"#,r#"{"Codex":1}"#,r#"{}"#,r#"null"#,r#"7"#].into_iter().map(|raw| {
        let result = serde_json::from_str::<McpClientId>(raw);
        serde_json::json!({"raw":raw,"value":result.as_ref().ok(),"error":result.err().map(|error|error.to_string())})
    }).collect();
    let mut ordered = McpClientId::all().to_vec();
    ordered.sort();
    let for_runtime: Vec<_> = crate::model::Runtime::ALL.into_iter().map(|runtime| serde_json::json!({"runtime":runtime,"client":McpClientId::for_runtime(runtime)})).collect();
    crate::golden::assert_golden(
        "catalog-mcp",
        crate::golden::normalize(
            serde_json::json!({"clients":rows,"parse":parses,"deserialize":deserialize,"sorted":ordered,"for_runtime":for_runtime}),
            home.path(),
        ),
    );
}

#[cfg(test)]
#[allow(non_upper_case_globals)]
mod test_clients {
    use super::McpClientId;
    pub const ClaudeCode: McpClientId = McpClientId::ClaudeCode;
    pub const Codex: McpClientId = McpClientId::Codex;
    pub const Trae: McpClientId = McpClientId::Trae;
    pub const Copilot: McpClientId = McpClientId::Copilot;
    pub const Antigravity: McpClientId = McpClientId::Antigravity;
}

pub trait McpDefinitionExt: Sized {
    fn from_toml(table: &toml_edit::Table) -> Option<Self>;
    fn write_toml(&self, table: &mut toml_edit::Table);
}
impl McpDefinitionExt for McpServerDefinition {
    fn from_toml(table: &toml_edit::Table) -> Option<Self> {
        let strings = |key: &str| -> Option<BTreeMap<String, String>> {
            match table.get(key) {
                None => Some(BTreeMap::new()),
                Some(v) => v
                    .as_table_like()?
                    .iter()
                    .map(|(k, v)| Some((k.into(), v.as_str()?.into())))
                    .collect(),
            }
        };
        if let Some(command) = table.get("command").and_then(toml_edit::Item::as_str) {
            let args = match table.get("args") {
                None => Vec::new(),
                Some(v) => v
                    .as_array()?
                    .iter()
                    .map(|a| a.as_str().map(str::to_owned))
                    .collect::<Option<_>>()?,
            };
            return Some(Self::Stdio {
                command: command.into(),
                args,
                env: strings("env")?,
            });
        }
        Some(Self::Http {
            url: table.get("url")?.as_str()?.into(),
            headers: strings(if table.contains_key("headers") {
                "headers"
            } else {
                "http_headers"
            })?,
        })
    }
    fn write_toml(&self, table: &mut toml_edit::Table) {
        let map = |values: &BTreeMap<String, String>| {
            let mut result = toml_edit::InlineTable::new();
            for (key, value) in values {
                result.insert(key, value.as_str().into());
            }
            toml_edit::value(result)
        };
        match self {
            Self::Stdio { command, args, env } => {
                table.remove("url");
                table.remove("http_headers");
                table["command"] = toml_edit::value(command);
                table["args"] = toml_edit::value(args.iter().collect::<toml_edit::Array>());
                table["env"] = map(env);
            }
            Self::Http { url, headers } => {
                for key in ["command", "args", "env"] {
                    table.remove(key);
                }
                table["url"] = toml_edit::value(url);
                table["http_headers"] = map(headers);
            }
        }
    }
}

pub trait McpClientExt {
    fn config(self) -> &'static crate::runtimes::McpConfig;
    fn status_at(self, path: &Path, binary_path: &str) -> Result<McpClientStatus>;
}
impl McpClientExt for McpClientId {
    fn config(self) -> &'static crate::runtimes::McpConfig {
        crate::runtimes::adapter(self.runtime())
            .mcp()
            .expect("an MCP client has config support")
    }
    fn status_at(self, path: &Path, binary_path: &str) -> Result<McpClientStatus> {
        if let Some(entries) = crate::runtimes::adapter(self.runtime()).read_mcp_entries(path) {
            let entries = entries?;
            let Some(entry) = entries.get("runner") else {
                return Ok(McpClientStatus::empty());
            };
            let Some(McpServerDefinition::Stdio { command, args, .. }) = entry.definition() else {
                return Ok(McpClientStatus {
                    registered: true,
                    ..McpClientStatus::empty()
                });
            };
            return Ok(McpClientStatus {
                registered: true,
                matches_current: command == binary_path && args_match_current(&args),
                command: Some(command),
                args,
            });
        }
        if self.is_json() {
            claude_code_status_at(path, binary_path)
        } else {
            codex_status_at(path, binary_path)
        }
    }
}

#[test]
fn grok_toml_roundtrip_preserves_comments_and_translates_http_headers() {
    let home = tempfile::tempdir().unwrap();
    let config = home.path().join("custom grok");
    std::fs::create_dir(&config).unwrap();
    let path = config.join("config.toml");
    let env = BTreeMap::from([("GROK_HOME".into(), config.display().to_string())]);
    let before="# preserved\n[models]\ndefault = 'account-model'\n\n[mcp_servers.other]\ncommand = 'other' # preserved\n\n[mcp_servers.web]\nurl = 'https://old.example/mcp'\nheaders = { TOKEN = 'old' }\nenabled = false\ncustom = 7 # preserved\n";
    std::fs::write(&path, before).unwrap();
    let client = McpClientId::Grok;
    let catalog = mcp_catalog_with_env(home.path(), &env).unwrap();
    assert!(catalog
        .servers
        .iter()
        .any(|server| server.name == "web" && server.clients[&client].registered));
    mcp_edit_server_with_env(home.path(),&env,client,"web","[mcp_servers.web]\nurl = 'https://new.example/mcp'\nheaders = { TOKEN = 'new' }\nenabled = false\ncustom = 7 # preserved\n",&[McpClientId::Codex]).unwrap();
    let codex = home.path().join(".codex/config.toml");
    let written = std::fs::read_to_string(&codex).unwrap();
    assert!(written.contains("http_headers"));
    assert!(written.contains("new"));
    let definition = McpServerDefinition::Http {
        url: "https://final.example/mcp".into(),
        headers: BTreeMap::from([("TOKEN".into(), "final".into())]),
    };
    write_entry_at(
        &path,
        client,
        "web",
        Some(translated(&definition, client).unwrap()),
        true,
    )
    .unwrap();
    let written = std::fs::read_to_string(&path).unwrap();
    assert!(!written.contains("http_headers"));
    assert!(written.contains("custom = 7 # preserved"));
    assert!(written.contains("enabled = false"));
    assert!(written.contains("command = 'other' # preserved"));
    let stdio = McpServerDefinition::Stdio {
        command: "true".into(),
        args: vec!["--flag".into(), "空格 quoted".into()],
        env: Default::default(),
    };
    write_entry_at(
        &path,
        client,
        "web",
        Some(translated(&stdio, client).unwrap()),
        true,
    )
    .unwrap();
    let written = std::fs::read_to_string(&path).unwrap();
    assert!(!written.contains("headers"));
    assert!(!written.contains("url ="));
    assert!(written.contains("custom = 7 # preserved"));
    mcp_remove_server_with_env(home.path(), &env, client, "web").unwrap();
    assert!(std::fs::read_to_string(&path)
        .unwrap()
        .starts_with("# preserved\n[models]\ndefault = 'account-model'"));
    assert!(!home.path().join(".grok").exists());
}

#[test]
fn native_json_mcp_decoders_are_scoped_to_their_runtime() {
    for value in [
        json!({"type":"local","command":["tool","argument"],"environment":{"KEY":"value"}}),
        json!({"type":"remote","url":"https://example.test/mcp","headers":{"KEY":"value"}}),
    ] {
        let text = value.to_string();
        let opencode = parse_native(McpClientId::OpenCode, "server", &text).unwrap();
        assert!(opencode.definition().is_some());
        assert_eq!(
            opencode.text("server"),
            serde_json::to_string_pretty(&value).unwrap()
        );
        let claude = parse_native(McpClientId::ClaudeCode, "server", &text).unwrap();
        assert!(claude.definition().is_none());
    }
    let legacy = json!({"type":"local","command":"tool","args":["argument"],"env":{"KEY":"value"}});
    assert!(
        parse_native(McpClientId::Copilot, "server", &legacy.to_string())
            .unwrap()
            .definition()
            .is_some()
    );
    assert!(
        parse_native(McpClientId::OpenCode, "server", &legacy.to_string())
            .unwrap()
            .definition()
            .is_none()
    );
}

#[test]
fn opencode_v2_mcp_copy_edit_remove_preserves_native_config() {
    let root = tempfile::tempdir().unwrap();
    let env = BTreeMap::from([(
        "XDG_CONFIG_HOME".into(),
        root.path().join("xdg").display().to_string(),
    )]);
    let path = root.path().join("xdg/opencode/opencode.jsonc");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path,"{ // retained\n\"model\":\"p/model\",\"mcp\":{\"timeout\":{\"startup\":1000},\"servers\":{\"foreign\":{\"type\":\"remote\",\"url\":\"https://foreign\"}}}}\n").unwrap();
    mcp_edit_server_with_env(root.path(),&env,McpClientId::OpenCode,"local",r#"{"type":"local","command":["tool","空 格"],"environment":{"KEY":"value"},"disabled":true,"codemode":false}"#,&[McpClientId::Codex]).unwrap();
    let catalog = catalog_at(&client_paths_with_env(root.path(), &env));
    let server = catalog.servers.iter().find(|s| s.name == "local").unwrap();
    assert_eq!(
        server.clients[&McpClientId::OpenCode].definition,
        server.clients[&McpClientId::Codex].definition
    );
    mcp_copy_server_with_env(
        root.path(),
        &env,
        McpClientId::Codex,
        McpClientId::OpenCode,
        "local",
    )
    .unwrap();
    let raw = std::fs::read_to_string(&path).unwrap();
    assert!(raw.contains("// retained"));
    assert!(raw.contains("\"disabled\": true"));
    assert!(raw.contains("\"codemode\": false"));
    mcp_remove_server_with_env(root.path(), &env, McpClientId::OpenCode, "local").unwrap();
    assert!(crate::runtimes::opencode::mcp::read(&path)
        .unwrap()
        .contains_key("foreign"));
}

#[test]
fn account_mcp_catalog_keeps_own_servers_and_scopes_shared_writes() {
    let temp = tempfile::tempdir().unwrap();
    let core = crate::test_support::test_core_in(temp.path().join("data"));
    let main = temp.path().join("main");
    let work = temp.path().join("work");
    for folder in [&main, &work] {
        std::fs::create_dir_all(folder).unwrap();
    }
    std::fs::write(
        main.join(".claude.json"),
        r#"{"mcpServers":{"shared":{"command":"main"}}}"#,
    )
    .unwrap();
    std::fs::write(
        work.join(".claude.json"),
        r#"{"mcpServers":{"own":{"command":"work"}}}"#,
    )
    .unwrap();
    let mut state = serde_json::json!({"accounts":[{"id":"main","name":"Main","folder":main,"native":false},{"id":"work","name":"Work","folder":work,"native":false}],"main_id":"main","active_id":"main"});
    crate::db::app_state_set(
        &core.db.get().unwrap(),
        "claude_accounts",
        &state.to_string(),
    )
    .unwrap();
    let own = account_mcp_catalog(&core, temp.path(), Some("work")).unwrap();
    assert!(own.servers.iter().any(|s| s.name == "own"));
    assert!(!own.servers.iter().any(|s| s.name == "shared"));
    state["sharing"] = serde_json::json!({"work":{"main_folder":main,"folder":work,"links":[]}});
    crate::db::app_state_set(
        &core.db.get().unwrap(),
        "claude_accounts",
        &state.to_string(),
    )
    .unwrap();
    let shared = account_mcp_catalog(&core, temp.path(), Some("work")).unwrap();
    for name in ["own", "shared"] {
        assert!(shared
            .servers
            .iter()
            .any(|s| s.name == name && s.clients[&McpClientId::ClaudeCode].registered));
    }
    let env = account_mcp_env(&core, Some("work"), Some("own")).unwrap();
    mcp_edit_server_with_env(
        temp.path(),
        &env,
        McpClientId::ClaudeCode,
        "own",
        r#"{"command":"edited"}"#,
        &[],
    )
    .unwrap();
    assert!(std::fs::read_to_string(work.join(".claude.json"))
        .unwrap()
        .contains("edited"));
    let env = account_mcp_env(&core, Some("work"), Some("shared")).unwrap();
    mcp_remove_server_with_env(temp.path(), &env, McpClientId::ClaudeCode, "shared").unwrap();
    assert!(!std::fs::read_to_string(main.join(".claude.json"))
        .unwrap()
        .contains("shared"));
    assert!(std::fs::read_to_string(work.join(".claude.json"))
        .unwrap()
        .contains("own"));
}

#[test]
fn codex_and_json_mcp_catalog_distinguishes_enabled_omitted_and_disabled_flags_and_preserves_runner_edits(
) {
    let home = tempfile::tempdir().unwrap();
    let codex_dir = home.path().join(".codex");
    std::fs::create_dir_all(&codex_dir).unwrap();
    let codex_path = codex_dir.join("config.toml");
    let initial = concat!(
        "# user comment\n",
        "[models]\n",
        "default = \"gpt-5\"\n\n",
        "[mcp_servers.explicit_on]\n",
        "command = \"srv-on\"\n",
        "enabled = true\n\n",
        "[mcp_servers.codex_custom_disabled]\n",
        "command = \"srv-extra\"\n",
        "enabled = true\n",
        "disabled = true\n\n",
        "[mcp_servers.omitted_flag]\n",
        "command = \"srv-default\"\n\n",
        "[mcp_servers.explicit_off]\n",
        "command = \"srv-off\"\n",
        "enabled = false\n",
        "custom_note = \"keep-me\"\n\n",
        "[mcp_servers.runner]\n",
        "command = \"ordinary-runner-mcp\"\n",
        "enabled = false\n",
        "extra_tag = 42\n",
    );
    std::fs::write(&codex_path, initial).unwrap();

    let opencode_dir = home.path().join(".config/opencode");
    std::fs::create_dir_all(&opencode_dir).unwrap();
    std::fs::write(
        opencode_dir.join("opencode.jsonc"),
        r#"{
  "mcp": {
    "servers": {
      "oc_off": { "type": "local", "command": ["oc-off"], "disabled": true },
      "oc_on": { "type": "local", "command": ["oc-on"], "disabled": false },
      "oc_custom_enabled": { "type": "local", "command": ["oc-custom"], "enabled": false }
    }
  }
}"#,
    )
    .unwrap();

    let agy_dir = home.path().join(".gemini/config");
    std::fs::create_dir_all(&agy_dir).unwrap();
    std::fs::write(
        agy_dir.join("mcp_config.json"),
        r#"{
  "mcpServers": {
    "agy_off": { "command": "agy-off", "disabled": true },
    "agy_custom_enabled": { "command": "agy-custom", "enabled": false }
  }
}"#,
    )
    .unwrap();

    std::fs::write(
        home.path().join(".claude.json"),
        r#"{
  "mcpServers": {
    "claude_custom_flags": { "command": "claude-srv", "disabled": true, "enabled": false }
  }
}"#,
    )
    .unwrap();

    let env = BTreeMap::from([(
        "XDG_CONFIG_HOME".to_owned(),
        home.path().join(".config").to_string_lossy().into_owned(),
    )]);
    let catalog = mcp_catalog_with_env(home.path(), &env).unwrap();
    let slot = |catalog: &McpCatalog, name: &str, client: McpClientId| {
        catalog
            .servers
            .iter()
            .find(|entry| entry.name == name)
            .unwrap()
            .clients[&client]
            .clone()
    };

    let on = slot(&catalog, "explicit_on", McpClientId::Codex);
    assert!(on.registered && !on.disabled);
    let custom_codex = slot(&catalog, "codex_custom_disabled", McpClientId::Codex);
    assert!(custom_codex.registered && !custom_codex.disabled);
    let omitted = slot(&catalog, "omitted_flag", McpClientId::Codex);
    assert!(omitted.registered && !omitted.disabled);
    let off = slot(&catalog, "explicit_off", McpClientId::Codex);
    assert!(off.registered && off.disabled);
    let runner_entry = slot(&catalog, "runner", McpClientId::Codex);
    assert!(runner_entry.registered && runner_entry.disabled);

    let oc_off = slot(&catalog, "oc_off", McpClientId::OpenCode);
    assert!(oc_off.registered && oc_off.disabled);
    let oc_on = slot(&catalog, "oc_on", McpClientId::OpenCode);
    assert!(oc_on.registered && !oc_on.disabled);
    let oc_custom = slot(&catalog, "oc_custom_enabled", McpClientId::OpenCode);
    assert!(oc_custom.registered && !oc_custom.disabled);

    let agy_off = slot(&catalog, "agy_off", McpClientId::Antigravity);
    assert!(agy_off.registered && agy_off.disabled);
    let agy_custom = slot(&catalog, "agy_custom_enabled", McpClientId::Antigravity);
    assert!(agy_custom.registered && !agy_custom.disabled);

    let claude_custom = slot(&catalog, "claude_custom_flags", McpClientId::ClaudeCode);
    assert!(claude_custom.registered && !claude_custom.disabled);

    // Edit the custom-field Codex entry and confirm its unknown `disabled = true` stays intact
    // without marking the entry disabled.
    mcp_edit_server_with_env(
        home.path(),
        &env,
        McpClientId::Codex,
        "codex_custom_disabled",
        &custom_codex
            .native_text
            .replace("srv-extra", "srv-extra-v2"),
        &[],
    )
    .unwrap();
    let custom_after = slot(
        &mcp_catalog_with_env(home.path(), &env).unwrap(),
        "codex_custom_disabled",
        McpClientId::Codex,
    );
    assert!(custom_after.registered && !custom_after.disabled);
    assert!(custom_after.native_text.contains("disabled = true"));
    assert!(custom_after.native_text.contains("srv-extra-v2"));

    // Edit ordinary `runner` entry while keeping `enabled = false` and custom fields intact.
    mcp_edit_server_with_env(
        home.path(),
        &env,
        McpClientId::Codex,
        "runner",
        "[mcp_servers.runner]\ncommand = \"ordinary-runner-mcp-v2\"\nenabled = false\nextra_tag = 42\n",
        &[],
    )
    .unwrap();
    let written = std::fs::read_to_string(&codex_path).unwrap();
    assert!(written.contains("# user comment"), "{written}");
    assert!(written.contains("[models]"), "{written}");
    assert!(written.contains("custom_note = \"keep-me\""), "{written}");
    assert!(
        written.contains("command = \"ordinary-runner-mcp-v2\""),
        "{written}"
    );
    assert!(written.contains("extra_tag = 42"), "{written}");

    let refreshed = mcp_catalog_with_env(home.path(), &env).unwrap();
    let runner_after = slot(&refreshed, "runner", McpClientId::Codex);
    assert!(runner_after.registered && runner_after.disabled);
    assert_eq!(
        runner_after.definition,
        Some(McpServerDefinition::Stdio {
            command: "ordinary-runner-mcp-v2".into(),
            args: vec![],
            env: BTreeMap::new(),
        })
    );
    let off_after = slot(&refreshed, "explicit_off", McpClientId::Codex);
    assert!(off_after.registered && off_after.disabled);

    // Re-enabling `explicit_off` in native TOML clears `disabled` on refresh.
    mcp_edit_server_with_env(
        home.path(),
        &env,
        McpClientId::Codex,
        "explicit_off",
        "[mcp_servers.explicit_off]\ncommand = \"srv-off\"\nenabled = true\ncustom_note = \"keep-me\"\n",
        &[],
    )
    .unwrap();
    let refreshed2 = mcp_catalog_with_env(home.path(), &env).unwrap();
    let off_reenabled = slot(&refreshed2, "explicit_off", McpClientId::Codex);
    assert!(off_reenabled.registered && !off_reenabled.disabled);

    // Backwards compatibility: omitted `disabled` field in wire JSON defaults to false.
    let decoded: McpServerClientEntry = serde_json::from_value(json!({
        "registered": true,
        "native_text": "",
        "definition": null,
        "conflicting": false,
        "error": null
    }))
    .unwrap();
    assert!(decoded.registered && !decoded.disabled);
}
