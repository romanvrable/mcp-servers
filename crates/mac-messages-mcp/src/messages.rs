use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, Utc};
use rusqlite::{Connection, OpenFlags, params_from_iter};

use crate::applescript::{build_send_direct_script, build_send_file_script, run_applescript};
use crate::attributed::extract_body_from_attributed;
use crate::config::{addressbook_root, messages_db_path, use_test_data};
use crate::fuzzy::{clean_name, fuzzy_match_contacts, wratio};

const APPLE_EPOCH_OFFSET_SECS: i64 = 978_307_200; // 2001-01-01T00:00:00Z
const MAX_HOURS: i64 = 10 * 365 * 24; // 87,600 hours (10 years)
const CONTACTS_CACHE_TTL: Duration = Duration::from_secs(300);

const FDA_HINT: &str = "Please grant Full Disk Access permission to your terminal/MCP host in System Settings > Privacy & Security > Full Disk Access and restart the application.";

#[derive(Debug, Clone)]
pub struct ContactMatch {
    pub name: String,
    pub phone: String,
    pub score: f64,
}

#[derive(Debug, Clone)]
struct ContactDetail {
    nickname: String,
}

#[derive(Debug, Clone)]
struct CachedContacts {
    loaded_at: Instant,
    /// Normalized phone number or lowercased email -> full display name.
    contacts: BTreeMap<String, String>,
    details: HashMap<String, ContactDetail>,
}

struct RawContactRow {
    first_name: String,
    last_name: String,
    nickname: String,
    phone: Option<String>,
    email: Option<String>,
}

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

pub struct MessagesBridge {
    db_path: PathBuf,
    addressbook_root: PathBuf,
    use_test_data: bool,
    contacts_cache: Mutex<Option<CachedContacts>>,
    recent_read_matches: Mutex<Vec<ContactMatch>>,
    recent_send_matches: Mutex<Vec<ContactMatch>>,
}

impl MessagesBridge {
    pub fn from_env() -> Self {
        Self::new(messages_db_path(), addressbook_root(), use_test_data())
    }

    pub fn new(db_path: PathBuf, addressbook_root: PathBuf, use_test_data: bool) -> Self {
        Self {
            db_path,
            addressbook_root,
            use_test_data,
            contacts_cache: Mutex::new(None),
            recent_read_matches: Mutex::new(Vec::new()),
            recent_send_matches: Mutex::new(Vec::new()),
        }
    }

    pub fn db_exists(&self) -> bool {
        self.db_path.exists()
    }

    fn open_messages_db(&self) -> Result<Connection, String> {
        if !self.db_path.exists() {
            return Err(format!(
                "Messages database not found at {}. {FDA_HINT}",
                self.db_path.display()
            ));
        }
        Connection::open_with_flags(
            &self.db_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|err| format!("Cannot access Messages database: {err}. {FDA_HINT}"))
    }

    fn addressbook_db_paths(&self) -> Vec<PathBuf> {
        let mut paths = Vec::new();
        let sources_dir = self.addressbook_root.join("Sources");
        if let Ok(entries) = fs::read_dir(&sources_dir) {
            for entry in entries.flatten() {
                let candidate = entry.path().join("AddressBook-v22.abcddb");
                if candidate.is_file() {
                    paths.push(candidate);
                }
            }
        }
        let toplevel = self.addressbook_root.join("AddressBook-v22.abcddb");
        if toplevel.is_file() {
            paths.push(toplevel);
        }
        paths.sort();
        paths
    }

    fn load_addressbook_contacts(&self) -> CachedContacts {
        let mut rows = Vec::new();

        if self.use_test_data {
            rows.push(RawContactRow {
                first_name: "TEST".into(),
                last_name: "TEST".into(),
                nickname: String::new(),
                phone: Some("+11111111111".into()),
                email: None,
            });
            return build_cached_contacts(rows);
        }

        const PHONE_QUERY: &str = "
            SELECT
                ZABCDRECORD.ZFIRSTNAME,
                ZABCDRECORD.ZLASTNAME,
                ZABCDRECORD.ZNICKNAME,
                ZABCDPHONENUMBER.ZFULLNUMBER
            FROM ZABCDRECORD
            LEFT JOIN ZABCDPHONENUMBER ON ZABCDRECORD.Z_PK = ZABCDPHONENUMBER.ZOWNER
            WHERE ZABCDPHONENUMBER.ZFULLNUMBER IS NOT NULL
            ORDER BY
                ZABCDRECORD.ZLASTNAME,
                ZABCDRECORD.ZFIRSTNAME,
                ZABCDPHONENUMBER.ZORDERINGINDEX ASC
        ";

        const EMAIL_QUERY: &str = "
            SELECT
                ZABCDRECORD.ZFIRSTNAME,
                ZABCDRECORD.ZLASTNAME,
                ZABCDRECORD.ZNICKNAME,
                ZABCDEMAILADDRESS.ZADDRESS
            FROM ZABCDRECORD
            LEFT JOIN ZABCDEMAILADDRESS ON ZABCDRECORD.Z_PK = ZABCDEMAILADDRESS.ZOWNER
            WHERE ZABCDEMAILADDRESS.ZADDRESS IS NOT NULL
            ORDER BY
                ZABCDRECORD.ZLASTNAME,
                ZABCDRECORD.ZFIRSTNAME
        ";

        for db_path in self.addressbook_db_paths() {
            let Ok(conn) = Connection::open_with_flags(
                &db_path,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            ) else {
                tracing::warn!(path = %db_path.display(), "unable to open AddressBook database");
                continue;
            };

            if let Ok(mut stmt) = conn.prepare(PHONE_QUERY)
                && let Ok(iter) = stmt.query_map([], |row| {
                    Ok(RawContactRow {
                        first_name: row.get::<_, Option<String>>(0)?.unwrap_or_default(),
                        last_name: row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                        nickname: row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                        phone: row.get::<_, Option<String>>(3)?,
                        email: None,
                    })
                })
            {
                for item in iter.flatten() {
                    rows.push(item);
                }
            }

            if let Ok(mut stmt) = conn.prepare(EMAIL_QUERY)
                && let Ok(iter) = stmt.query_map([], |row| {
                    Ok(RawContactRow {
                        first_name: row.get::<_, Option<String>>(0)?.unwrap_or_default(),
                        last_name: row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                        nickname: row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                        phone: None,
                        email: row.get::<_, Option<String>>(3)?,
                    })
                })
            {
                for item in iter.flatten() {
                    rows.push(item);
                }
            }
        }

        build_cached_contacts(rows)
    }

    fn get_cached_contacts_inner(&self) -> CachedContacts {
        let mut guard = self.contacts_cache.lock().expect("contacts cache lock");
        if let Some(cached) = guard.as_ref()
            && cached.loaded_at.elapsed() < CONTACTS_CACHE_TTL
        {
            return cached.clone();
        }
        let fresh = self.load_addressbook_contacts();
        *guard = Some(fresh.clone());
        fresh
    }

    pub fn get_cached_contacts(&self) -> BTreeMap<String, String> {
        self.get_cached_contacts_inner().contacts
    }

    pub fn find_contact_by_name(&self, name: &str) -> Vec<ContactMatch> {
        let cached = self.get_cached_contacts_inner();
        let mut candidates = Vec::new();
        for (handle, full_name) in &cached.contacts {
            candidates.push((full_name.clone(), handle.clone()));
            if let Some(detail) = cached.details.get(handle)
                && !detail.nickname.is_empty()
            {
                candidates.push((detail.nickname.clone(), handle.clone()));
            }
        }

        let matches = fuzzy_match_contacts(name, &candidates, 0.6);
        let mut dedup: HashMap<String, ContactMatch> = HashMap::new();
        for (matched_name, handle, score) in matches {
            let replace = dedup.get(&handle).is_none_or(|prev| score > prev.score);
            if replace {
                let display_name = cached
                    .contacts
                    .get(&handle)
                    .cloned()
                    .unwrap_or(matched_name);
                dedup.insert(
                    handle.clone(),
                    ContactMatch {
                        name: display_name,
                        phone: handle,
                        score,
                    },
                );
            }
        }

        let mut results: Vec<ContactMatch> = dedup.into_values().collect();
        results.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| a.name.cmp(&b.name))
        });
        results
    }

    fn get_chat_mapping(conn: &Connection) -> HashMap<String, String> {
        let mut map = HashMap::new();
        let Ok(mut stmt) = conn.prepare("SELECT room_name, display_name FROM chat") else {
            return map;
        };
        let Ok(rows) = stmt.query_map([], |row| {
            Ok((
                row.get::<_, Option<String>>(0)?,
                row.get::<_, Option<String>>(1)?,
            ))
        }) else {
            return map;
        };
        for row in rows.flatten() {
            if let (Some(room), Some(display)) = row
                && !room.is_empty()
                && !display.is_empty()
            {
                map.insert(room, display);
            }
        }
        map
    }

    fn resolve_contact_name(
        &self,
        conn: &Connection,
        handle_id: Option<i64>,
        cached: &CachedContacts,
    ) -> String {
        let Some(hid) = handle_id else {
            return "Unknown".to_string();
        };
        let handle_val: Option<String> = conn
            .query_row("SELECT id FROM handle WHERE ROWID = ?1", [hid], |row| {
                row.get(0)
            })
            .ok();
        let Some(handle_val) = handle_val else {
            return "Unknown".to_string();
        };

        if handle_val.contains('@') {
            let lower = handle_val.trim().to_lowercase();
            if let Some(name) = cached.contacts.get(&lower) {
                return name.clone();
            }
        } else {
            let norm = normalize_phone_number(&handle_val);
            if let Some(name) = cached.contacts.get(&norm) {
                return name.clone();
            }
            if norm.starts_with('1') && norm.len() > 10 {
                if let Some(name) = cached.contacts.get(&norm[1..]) {
                    return name.clone();
                }
            } else if norm.len() == 10
                && let Some(name) = cached.contacts.get(&format!("1{norm}"))
            {
                return name.clone();
            }
        }

        // Fall back to chat display_name if present.
        let chat_name: Option<String> = conn
            .query_row(
                "SELECT c.display_name
                 FROM handle h
                 JOIN chat_handle_join chj ON h.ROWID = chj.handle_id
                 JOIN chat c ON chj.chat_id = c.ROWID
                 WHERE h.id = ?1
                 LIMIT 1",
                [&handle_val],
                |row| row.get(0),
            )
            .ok()
            .flatten();
        if let Some(name) = chat_name.filter(|s| !s.trim().is_empty()) {
            return name;
        }

        handle_val
    }

    fn find_handles_by_phone(conn: &Connection, phone: &str) -> Vec<i64> {
        let normalized = normalize_phone_number(phone);
        if normalized.is_empty() {
            return Vec::new();
        }
        let formats = phone_formats(&normalized);
        let placeholders = vec!["?"; formats.len()].join(", ");
        let sql = format!("SELECT ROWID FROM handle WHERE id IN ({placeholders})");
        let Ok(mut stmt) = conn.prepare(&sql) else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map(params_from_iter(formats.iter()), |row| row.get::<_, i64>(0))
        else {
            return Vec::new();
        };
        rows.flatten().collect()
    }

    pub fn get_recent_messages(&self, hours: i64, contact: Option<&str>) -> String {
        if hours < 0 {
            return "Error: Hours cannot be negative. Please provide a positive number."
                .to_string();
        }
        if hours > MAX_HOURS {
            return format!(
                "Error: Hours value too large. Maximum allowed is {MAX_HOURS} hours (10 years)."
            );
        }

        let conn = match self.open_messages_db() {
            Ok(c) => c,
            Err(e) => return format!("Error accessing messages: {e}"),
        };

        let mut handle_ids: Option<Vec<i64>> = None;

        if let Some(raw_contact) = contact.map(str::trim).filter(|s| !s.is_empty()) {
            let mut resolved_contact = raw_contact.to_string();

            if let Some(rest) = resolved_contact
                .strip_prefix("contact:")
                .or_else(|| resolved_contact.strip_prefix("CONTACT:"))
            {
                let rest = rest.trim();
                if rest.is_empty() {
                    return "Error: Invalid contact selection format. Use 'contact:N' where N is a positive number.".to_string();
                }
                let Ok(num) = rest.parse::<isize>() else {
                    return "Error: Contact selection must be a number. Use 'contact:N' where N is a positive number.".to_string();
                };
                if num < 1 {
                    return "Error: Contact selection must be a positive number (starting from 1)."
                        .to_string();
                }
                let matches = self
                    .recent_read_matches
                    .lock()
                    .expect("recent_read_matches lock");
                if matches.is_empty() {
                    return "No recent contact matches available. Please search for a contact first."
                        .to_string();
                }
                let idx = (num - 1) as usize;
                if idx >= matches.len() {
                    return format!(
                        "Invalid selection. Please choose a number between 1 and {}.",
                        matches.len()
                    );
                }
                resolved_contact = matches[idx].phone.clone();
            }

            let looks_like_handle = resolved_contact.chars().all(|c| {
                c.is_ascii_digit() || matches!(c, '+' | '-' | ' ' | '(' | ')' | '@' | '.')
            });

            if !looks_like_handle {
                let matches = self.find_contact_by_name(&resolved_contact);
                if matches.is_empty() {
                    return format!("No contacts found matching '{resolved_contact}'.");
                }
                if matches.len() == 1 {
                    resolved_contact = matches[0].phone.clone();
                } else {
                    let list = matches
                        .iter()
                        .take(10)
                        .enumerate()
                        .map(|(i, c)| format!("{}. {} ({})", i + 1, c.name, c.phone))
                        .collect::<Vec<_>>()
                        .join("\n");
                    *self
                        .recent_read_matches
                        .lock()
                        .expect("recent_read_matches lock") = matches;
                    return format!(
                        "Multiple contacts found matching '{resolved_contact}'. Please specify which one using 'contact:N' where N is the number:\n{list}"
                    );
                }
            }

            let ids = if resolved_contact.contains('@') {
                let mut stmt =
                    match conn.prepare("SELECT ROWID FROM handle WHERE lower(id) = lower(?1)") {
                        Ok(s) => s,
                        Err(e) => return format!("Error accessing messages: {e}"),
                    };
                stmt.query_map([&resolved_contact], |row| row.get::<_, i64>(0))
                    .ok()
                    .map(|rows| rows.flatten().collect::<Vec<_>>())
                    .unwrap_or_default()
            } else {
                Self::find_handles_by_phone(&conn, &resolved_contact)
            };

            if ids.is_empty() {
                let norm = normalize_phone_number(&resolved_contact);
                let pattern = if norm.is_empty() {
                    format!("%{resolved_contact}%")
                } else {
                    format!("%{norm}%")
                };
                let count: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM message m JOIN handle h ON m.handle_id = h.ROWID WHERE h.id LIKE ?1",
                        [&pattern],
                        |row| row.get(0),
                    )
                    .unwrap_or(-1);
                if count == 0 {
                    return format!("No message history found with '{resolved_contact}'.");
                }
                return format!(
                    "Could not find any messages with contact '{resolved_contact}'. Verify the phone number or email is correct."
                );
            }

            handle_ids = Some(ids);
        }

        let cutoff_ns = cutoff_apple_ns(hours);
        let mut sql = String::from(
            "SELECT
                m.ROWID,
                m.date,
                m.text,
                m.attributedBody,
                m.is_from_me,
                m.handle_id,
                m.cache_roomnames
             FROM message m
             WHERE (CASE WHEN abs(m.date) > 10000000000 THEN m.date ELSE m.date * 1000000000 END) > ?1 ",
        );
        let mut params: Vec<rusqlite::types::Value> =
            vec![rusqlite::types::Value::Integer(cutoff_ns)];

        if let Some(ids) = handle_ids {
            let placeholders = (0..ids.len())
                .map(|i| format!("?{}", i + 2))
                .collect::<Vec<_>>()
                .join(", ");
            sql.push_str(&format!("AND m.handle_id IN ({placeholders}) "));
            for id in ids {
                params.push(rusqlite::types::Value::Integer(id));
            }
        }
        sql.push_str("ORDER BY m.date DESC LIMIT 100");

        let mut stmt = match conn.prepare(&sql) {
            Ok(s) => s,
            Err(e) => return format!("Error accessing messages: {e}"),
        };
        let rows = match stmt.query_map(params_from_iter(params.iter()), |row| {
            Ok(MessageRow {
                date: row.get::<_, Option<i64>>(1)?.unwrap_or(0),
                text: row.get::<_, Option<String>>(2)?,
                attributed_body: row.get::<_, Option<Vec<u8>>>(3)?,
                is_from_me: row.get::<_, Option<i64>>(4)?.unwrap_or(0) != 0,
                handle_id: row.get::<_, Option<i64>>(5)?,
                cache_roomnames: row.get::<_, Option<String>>(6)?,
            })
        }) {
            Ok(r) => r.flatten().collect::<Vec<_>>(),
            Err(e) => return format!("Error accessing messages: {e}"),
        };

        if rows.is_empty() {
            return "No messages found in the specified time period.".to_string();
        }

        let chat_mapping = Self::get_chat_mapping(&conn);
        let cached = self.get_cached_contacts_inner();
        let mut formatted = Vec::new();

        for msg in rows {
            let Some(body) = msg.extract_body() else {
                continue;
            };
            let date_str = format_apple_timestamp(msg.date);
            let direction = if msg.is_from_me {
                "You".to_string()
            } else {
                self.resolve_contact_name(&conn, msg.handle_id, &cached)
            };
            let mut prefix = format!("[{date_str}]");
            if let Some(room) = msg.cache_roomnames.as_deref()
                && let Some(group_name) = chat_mapping.get(room)
            {
                prefix.push_str(&format!(" [{group_name}]"));
            }
            formatted.push(format!("{prefix} {direction}: {body}"));
        }

        if formatted.is_empty() {
            return "No messages found in the specified time period.".to_string();
        }
        formatted.join("\n")
    }

    pub fn fuzzy_search_messages(&self, search_term: &str, hours: i64, threshold: f64) -> String {
        if search_term.trim().is_empty() {
            return "Error: Search term cannot be empty.".to_string();
        }
        if hours <= 0 {
            return "Error: Hours must be a positive integer.".to_string();
        }
        if hours > MAX_HOURS {
            return format!(
                "Error: Hours value too large. Maximum allowed is {MAX_HOURS} hours (10 years)."
            );
        }
        if !(0.0..=1.0).contains(&threshold) {
            return "Error: Threshold must be between 0.0 and 1.0.".to_string();
        }

        let conn = match self.open_messages_db() {
            Ok(c) => c,
            Err(e) => return format!("Error accessing messages: {e}"),
        };

        let cutoff_ns = cutoff_apple_ns(hours);
        let mut stmt = match conn.prepare(
            "SELECT
                m.ROWID,
                m.date,
                m.text,
                m.attributedBody,
                m.is_from_me,
                m.handle_id,
                m.cache_roomnames
             FROM message m
             WHERE (CASE WHEN abs(m.date) > 10000000000 THEN m.date ELSE m.date * 1000000000 END) > ?1
             ORDER BY m.date DESC
             LIMIT 500",
        ) {
            Ok(s) => s,
            Err(e) => return format!("Error accessing messages: {e}"),
        };

        let rows: Vec<MessageRow> = match stmt.query_map([cutoff_ns], |row| {
            Ok(MessageRow {
                date: row.get::<_, Option<i64>>(1)?.unwrap_or(0),
                text: row.get::<_, Option<String>>(2)?,
                attributed_body: row.get::<_, Option<Vec<u8>>>(3)?,
                is_from_me: row.get::<_, Option<i64>>(4)?.unwrap_or(0) != 0,
                handle_id: row.get::<_, Option<i64>>(5)?,
                cache_roomnames: row.get::<_, Option<String>>(6)?,
            })
        }) {
            Ok(r) => r.flatten().collect(),
            Err(e) => return format!("Error accessing messages: {e}"),
        };

        if rows.is_empty() {
            return format!("No messages found in the last {hours} hours to search.");
        }

        let cleaned_term = clean_name(search_term).to_lowercase();
        let mut matched: Vec<(String, MessageRow, f64)> = Vec::new();
        let mut had_any_content = false;

        for msg in rows {
            let Some(body) = msg.extract_body() else {
                continue;
            };
            if body.trim().is_empty() {
                continue;
            }
            had_any_content = true;
            let score = wratio(&cleaned_term, &body);
            if score >= threshold {
                matched.push((body, msg, score));
            }
        }

        if !had_any_content {
            return format!("No message content found to search in the last {hours} hours.");
        }
        if matched.is_empty() {
            return format!(
                "No messages found matching '{search_term}' with a threshold of {threshold} in the last {hours} hours."
            );
        }

        matched.sort_by(|a, b| b.2.total_cmp(&a.2));
        let chat_mapping = Self::get_chat_mapping(&conn);
        let cached = self.get_cached_contacts_inner();
        let mut formatted = Vec::with_capacity(matched.len());

        for (body, msg, score) in &matched {
            let date_str = format_apple_timestamp(msg.date);
            let direction = if msg.is_from_me {
                "You".to_string()
            } else {
                self.resolve_contact_name(&conn, msg.handle_id, &cached)
            };
            let mut prefix = format!("[{date_str}] (Score: {score:.2})");
            if let Some(room) = msg.cache_roomnames.as_deref()
                && let Some(group_name) = chat_mapping.get(room)
            {
                prefix.push_str(&format!(" [{group_name}]"));
            }
            formatted.push(format!("{prefix} {direction}: {body}"));
        }

        format!(
            "Found {} messages matching '{search_term}':\n{}",
            matched.len(),
            formatted.join("\n")
        )
    }

    pub fn get_chats(&self) -> String {
        let conn = match self.open_messages_db() {
            Ok(c) => c,
            Err(e) => return format!("Error accessing chats: {e}"),
        };
        let mut stmt = match conn.prepare(
            "SELECT chat_identifier, display_name FROM chat WHERE display_name IS NOT NULL",
        ) {
            Ok(s) => s,
            Err(e) => return format!("Error accessing chats: {e}"),
        };
        let chats: Vec<(String, String)> = match stmt.query_map([], |row| {
            Ok((
                row.get::<_, Option<String>>(0)?.unwrap_or_default(),
                row.get::<_, Option<String>>(1)?.unwrap_or_default(),
            ))
        }) {
            Ok(rows) => rows
                .flatten()
                .filter(|(_, display)| !display.trim().is_empty())
                .collect(),
            Err(e) => return format!("Error accessing chats: {e}"),
        };

        if chats.is_empty() {
            return "No named group chats found.".to_string();
        }

        let lines = chats
            .iter()
            .enumerate()
            .map(|(i, (id, name))| format!("{}. {name} (ID: {id})", i + 1))
            .collect::<Vec<_>>()
            .join("\n");
        format!("Available group chats:\n{lines}")
    }

    pub fn check_imessage_availability(&self, recipient: &str) -> Result<bool, String> {
        let conn = self.open_messages_db()?;
        let lookup_vals = if recipient.contains('@') {
            vec![recipient.trim().to_string()]
        } else {
            let norm = normalize_phone_number(recipient);
            if norm.is_empty() {
                return Ok(false);
            }
            phone_formats(&norm)
        };

        let placeholders = vec!["?"; lookup_vals.len()].join(", ");
        let sql = format!(
            "SELECT
                h.ROWID,
                h.service,
                COUNT(m.guid) AS text_count,
                COUNT(CASE WHEN m.error != 0 THEN 1 END) AS errors
             FROM handle h
             LEFT JOIN message m ON h.ROWID = m.handle_id
             WHERE h.id IN ({placeholders})
             GROUP BY h.ROWID, h.service"
        );
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| format!("SQLite prepare failed: {e}"))?;
        let rows = stmt
            .query_map(params_from_iter(lookup_vals.iter()), |row| {
                Ok((
                    row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                ))
            })
            .map_err(|e| format!("SQLite query failed: {e}"))?;

        for row in rows.flatten() {
            let (service, text_count, errors) = row;
            if errors < text_count && matches!(service.as_str(), "iMessage" | "iMessageLite") {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn send_message(&self, recipient: &str, message: &str, group_chat: bool) -> String {
        let recipient = recipient.trim();
        if group_chat {
            return send_message_to_recipient(recipient, message, None, true);
        }

        if let Some(rest) = recipient
            .strip_prefix("contact:")
            .or_else(|| recipient.strip_prefix("CONTACT:"))
        {
            let Ok(num) = rest.trim().parse::<isize>() else {
                return "Error selecting contact: expected 'contact:N' where N is a positive integer.".to_string();
            };
            let matches = self
                .recent_send_matches
                .lock()
                .expect("recent_send_matches lock");
            if matches.is_empty() {
                return "No recent contact matches available. Please search for a contact first."
                    .to_string();
            }
            if num < 1 || (num as usize) > matches.len() {
                return format!(
                    "Invalid selection. Please choose a number between 1 and {}.",
                    matches.len()
                );
            }
            let chosen = matches[(num - 1) as usize].clone();
            drop(matches);
            return send_message_to_recipient(&chosen.phone, message, Some(&chosen.name), false);
        }

        if !recipient.is_empty()
            && recipient
                .chars()
                .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | ' ' | '(' | ')'))
        {
            let clean = normalize_phone_number(recipient);
            return send_message_to_recipient(&clean, message, None, false);
        }

        if recipient.contains('@') {
            return send_message_to_recipient(recipient, message, None, false);
        }

        let contacts = self.find_contact_by_name(recipient);
        if contacts.is_empty() {
            return format!("Error: Could not find any contact matching '{recipient}'");
        }
        if contacts.len() == 1 {
            return send_message_to_recipient(
                &contacts[0].phone,
                message,
                Some(&contacts[0].name),
                false,
            );
        }

        let list = contacts
            .iter()
            .take(10)
            .enumerate()
            .map(|(i, c)| format!("{}. {} ({})", i + 1, c.name, c.phone))
            .collect::<Vec<_>>()
            .join("\n");
        *self
            .recent_send_matches
            .lock()
            .expect("recent_send_matches lock") = contacts;
        format!(
            "Multiple contacts found matching '{recipient}'. Please specify which one using 'contact:N' where N is the number:\n{list}"
        )
    }

    pub fn check_messages_db_access(&self) -> String {
        let mut status = Vec::new();
        if !self.db_path.exists() {
            return format!(
                "ERROR: Messages database not found at {}. {FDA_HINT}",
                self.db_path.display()
            );
        }
        status.push(format!(
            "Database file exists at: {}",
            self.db_path.display()
        ));

        match File::open(&self.db_path).and_then(|mut f| {
            let mut byte = [0u8; 1];
            f.read(&mut byte).map(|_| ())
        }) {
            Ok(()) => status.push("File is readable".to_string()),
            Err(err) => {
                return format!(
                    "ERROR: Cannot read {}: {err}. {FDA_HINT}",
                    self.db_path.display()
                );
            }
        }

        match self.open_messages_db() {
            Ok(conn) => {
                status.push("Successfully connected to database".to_string());
                if let Ok(count) = conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| {
                    r.get::<_, i64>(0)
                }) {
                    status.push(format!("Database contains {count} tables"));
                }
                if let Ok(mut stmt) = conn.prepare(
                    "SELECT name FROM sqlite_master WHERE type='table' AND name IN ('message', 'handle', 'chat')",
                ) && let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0))
                {
                    let tables: Vec<String> = rows.flatten().collect();
                    if tables.iter().any(|t| t == "message") && tables.iter().any(|t| t == "handle")
                    {
                        status.push("Required tables (message, handle) are present".to_string());
                    } else {
                        status.push(format!(
                            "WARNING: Some required tables are missing. Found: {}",
                            tables.join(", ")
                        ));
                    }
                }
            }
            Err(err) => return format!("ERROR: {err}"),
        }

        status.join("\n")
    }

    pub fn check_addressbook_access(&self) -> String {
        let mut status = Vec::new();
        let sources_dir = self.addressbook_root.join("Sources");
        let db_paths = self.addressbook_db_paths();
        if db_paths.is_empty() {
            return format!(
                "ERROR: No AddressBook databases found under {} or {}. {FDA_HINT}",
                self.addressbook_root.display(),
                sources_dir.display()
            );
        }

        status.push(format!(
            "Found {} AddressBook database files:",
            db_paths.len()
        ));
        for p in &db_paths {
            status.push(format!(" - {}", p.display()));
        }

        for db_path in &db_paths {
            match File::open(db_path).and_then(|mut f| {
                let mut byte = [0u8; 1];
                f.read(&mut byte).map(|_| ())
            }) {
                Ok(()) => status.push(format!("File is readable: {}", db_path.display())),
                Err(err) => {
                    status.push(format!(
                        "ERROR: Cannot read {}: {err}. {FDA_HINT}",
                        db_path.display()
                    ));
                    continue;
                }
            }

            match Connection::open_with_flags(
                db_path,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            ) {
                Ok(conn) => {
                    status.push(format!(
                        "Successfully connected to database: {}",
                        db_path.display()
                    ));
                    if let Ok(count) =
                        conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| {
                            r.get::<_, i64>(0)
                        })
                    {
                        status.push(format!("Database contains {count} tables"));
                    }
                    if let Ok(mut stmt) = conn.prepare(
                        "SELECT name FROM sqlite_master WHERE type='table' AND name IN ('ZABCDRECORD', 'ZABCDPHONENUMBER')",
                    ) && let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0))
                    {
                        let tables: Vec<String> = rows.flatten().collect();
                        if tables.iter().any(|t| t == "ZABCDRECORD")
                            && tables.iter().any(|t| t == "ZABCDPHONENUMBER")
                        {
                            status.push(
                                "Required tables (ZABCDRECORD, ZABCDPHONENUMBER) are present"
                                    .to_string(),
                            );
                        } else {
                            status.push(format!(
                                "WARNING: Some required tables are missing. Found: {}",
                                tables.join(", ")
                            ));
                        }
                    }
                    if let Ok(contact_count) =
                        conn.query_row("SELECT COUNT(*) FROM ZABCDRECORD", [], |r| {
                            r.get::<_, i64>(0)
                        })
                    {
                        status.push(format!("Database contains {contact_count} contacts"));
                    }
                }
                Err(err) => {
                    status.push(format!(
                        "ERROR: Database connection error for {}: {err}. {FDA_HINT}",
                        db_path.display()
                    ));
                }
            }
        }

        let contacts = self.load_addressbook_contacts().contacts;
        if !contacts.is_empty() {
            status.push(format!(
                "Successfully retrieved {} contacts with phone numbers or emails",
                contacts.len()
            ));
        } else {
            status.push(format!(
                "WARNING: No contacts with phone numbers or emails found. {FDA_HINT}"
            ));
        }

        status.join("\n")
    }
}

struct MessageRow {
    date: i64,
    text: Option<String>,
    attributed_body: Option<Vec<u8>>,
    is_from_me: bool,
    handle_id: Option<i64>,
    cache_roomnames: Option<String>,
}

impl MessageRow {
    fn extract_body(&self) -> Option<String> {
        if let Some(t) = self.text.as_deref().filter(|s| !s.is_empty()) {
            return Some(t.to_string());
        }
        self.attributed_body
            .as_deref()
            .and_then(extract_body_from_attributed)
            .filter(|s| !s.is_empty())
    }
}

fn build_cached_contacts(rows: Vec<RawContactRow>) -> CachedContacts {
    let mut contacts = BTreeMap::new();
    let mut details = HashMap::new();

    for row in rows {
        let first = row.first_name.trim();
        let last = row.last_name.trim();
        let full_name = match (first.is_empty(), last.is_empty()) {
            (false, false) => format!("{first} {last}"),
            (false, true) => first.to_string(),
            (true, false) => last.to_string(),
            (true, true) => continue,
        };
        let nickname = row.nickname.trim().to_string();

        if let Some(email) = row.email.filter(|e| !e.trim().is_empty())
            && row.phone.is_none()
        {
            let key = email.trim().to_lowercase();
            contacts.insert(key.clone(), full_name);
            details.insert(key, ContactDetail { nickname });
            continue;
        }

        if let Some(mut phone) = row.phone {
            if let Some((before, _)) = phone.split_once("X-IMAGETYPE") {
                phone = before.to_string();
            }
            let normalized = normalize_phone_number(&phone);
            if !normalized.is_empty() {
                contacts.insert(normalized.clone(), full_name);
                details.insert(normalized, ContactDetail { nickname });
            }
        }
    }

    CachedContacts {
        loaded_at: Instant::now(),
        contacts,
        details,
    }
}

pub fn normalize_phone_number(phone: &str) -> String {
    phone.chars().filter(|c| c.is_ascii_digit()).collect()
}

pub fn phone_formats(normalized: &str) -> Vec<String> {
    let mut formats = vec![normalized.to_string()];
    if let Some(stripped) = normalized.strip_prefix('1')
        && normalized.len() > 10
    {
        formats.push(stripped.to_string());
        formats.push(format!("+{normalized}"));
    } else if normalized.len() == 10 {
        formats.push(format!("1{normalized}"));
        formats.push(format!("+1{normalized}"));
    } else if !normalized.is_empty() {
        formats.push(format!("+{normalized}"));
    }
    formats
}

fn cutoff_apple_ns(hours: i64) -> i64 {
    let now_secs = Utc::now().timestamp();
    let cutoff_unix = now_secs - hours.saturating_mul(3600);
    let apple_secs = cutoff_unix - APPLE_EPOCH_OFFSET_SECS;
    apple_secs.saturating_mul(1_000_000_000)
}

pub fn format_apple_timestamp(raw_date: i64) -> String {
    let secs = if raw_date.abs() > 10_000_000_000 {
        raw_date / 1_000_000_000
    } else {
        raw_date
    };
    let unix_secs = secs.saturating_add(APPLE_EPOCH_OFFSET_SECS);
    match DateTime::<Utc>::from_timestamp(unix_secs, 0) {
        Some(dt) => dt
            .with_timezone(&Local)
            .format("%Y-%m-%d %H:%M:%S")
            .to_string(),
        None => "Unknown date".to_string(),
    }
}

fn send_message_to_recipient(
    recipient: &str,
    message: &str,
    contact_name: Option<&str>,
    group_chat: bool,
) -> String {
    let display_name = contact_name.unwrap_or(recipient);

    // Try temp-file UTF-8 approach first so arbitrary Unicode & quotes survive cleanly.
    if let Ok((guard, path_str)) = write_temp_message_file(message) {
        let script = build_send_file_script(&path_str, recipient, group_chat);
        let result = run_applescript(&script);
        drop(guard);
        if result.is_ok() {
            return format!("Message sent successfully to {display_name}");
        }
    }

    send_message_direct(recipient, message, contact_name, group_chat)
}

fn write_temp_message_file(message: &str) -> Result<(TempFileGuard, String), String> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let path =
        std::env::temp_dir().join(format!("mac-messages-mcp-{}-{n}.txt", std::process::id()));

    #[cfg(unix)]
    let mut file = {
        use std::os::unix::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .map_err(|e| format!("temp file create: {e}"))?
    };

    #[cfg(not(unix))]
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|e| format!("temp file create: {e}"))?;

    file.write_all(message.as_bytes())
        .map_err(|e| format!("temp file write: {e}"))?;
    let path_str = path.to_string_lossy().into_owned();
    Ok((TempFileGuard(path), path_str))
}

fn send_message_direct(
    recipient: &str,
    message: &str,
    contact_name: Option<&str>,
    group_chat: bool,
) -> String {
    let display_name = contact_name.unwrap_or(recipient);
    let script = build_send_direct_script(recipient, message, group_chat);
    match run_applescript(&script) {
        Ok(res) => {
            if let Some(err) = res.strip_prefix("error:") {
                if group_chat {
                    format!("Error sending group message: {err}")
                } else {
                    format!("Error sending message: {err}")
                }
            } else if res == "success:iMessage" {
                format!("Message sent successfully via iMessage to {display_name}")
            } else if res == "success:SMS" {
                format!(
                    "Message sent successfully via SMS to {display_name} (iMessage not available)"
                )
            } else if res == "success" {
                if group_chat {
                    format!("Group message sent successfully to {display_name}")
                } else {
                    format!("Message sent successfully to {display_name}")
                }
            } else {
                format!("Unknown result: {res}")
            }
        }
        Err(err) => format!("Error sending message: {err}"),
    }
}

pub fn format_contacts_summary(contacts: &BTreeMap<String, String>) -> String {
    if contacts.is_empty() {
        return "No contacts found in AddressBook.".to_string();
    }
    let mut lines = vec![
        format!("Found {} contacts in AddressBook.", contacts.len()),
        "Sample entries (first 10):".to_string(),
    ];
    for (handle, name) in contacts.iter().take(10) {
        lines.push(format!("{handle} -> {name}"));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use mcp_common::cache::test_dir;

    fn build_attributed_blob(text: &str) -> Vec<u8> {
        let encoded = text.as_bytes();
        let mut out = b"prefixNSString\x01\x00\x84\x01+".to_vec();
        out.push(encoded.len() as u8);
        out.extend_from_slice(encoded);
        out.extend_from_slice(b"tail");
        out
    }

    fn seed_fixture_dbs(root: &Path) -> (PathBuf, PathBuf) {
        fs::create_dir_all(root.join("AddressBook/Sources/TestSource")).unwrap();
        let chat_db = root.join("chat.db");
        let ab_source = root.join("AddressBook/Sources/TestSource/AddressBook-v22.abcddb");
        let ab_top = root.join("AddressBook/AddressBook-v22.abcddb");

        // Seed chat.db
        let conn = Connection::open(&chat_db).unwrap();
        conn.execute_batch(
            "CREATE TABLE handle (ROWID INTEGER PRIMARY KEY, id TEXT, service TEXT);
             CREATE TABLE chat (ROWID INTEGER PRIMARY KEY, chat_identifier TEXT, room_name TEXT, display_name TEXT);
             CREATE TABLE chat_handle_join (chat_id INTEGER, handle_id INTEGER);
             CREATE TABLE message (
                 ROWID INTEGER PRIMARY KEY,
                 guid TEXT,
                 date INTEGER,
                 text TEXT,
                 attributedBody BLOB,
                 is_from_me INTEGER,
                 handle_id INTEGER,
                 cache_roomnames TEXT,
                 error INTEGER DEFAULT 0
             );",
        )
        .unwrap();

        let now_apple_ns = (Utc::now().timestamp() - APPLE_EPOCH_OFFSET_SECS) * 1_000_000_000;
        let recent_1 = now_apple_ns - 600_000_000_000; // 10 min ago
        let recent_2 = now_apple_ns - 300_000_000_000; // 5 min ago
        let old = now_apple_ns - 100 * 3600 * 1_000_000_000; // 100 hours ago

        conn.execute(
            "INSERT INTO handle (ROWID, id, service) VALUES (1, '+15550101001', 'iMessage'), (2, 'jordan@example.com', 'iMessage'), (3, '+15550109999', 'SMS')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO chat (ROWID, chat_identifier, room_name, display_name) VALUES (1, 'chat123456', 'chat123456', 'Weekend Hiking')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO chat_handle_join (chat_id, handle_id) VALUES (1, 1)",
            [],
        )
        .unwrap();

        conn.execute(
            "INSERT INTO message (ROWID, guid, date, text, attributedBody, is_from_me, handle_id, cache_roomnames, error)
             VALUES (1, 'g1', ?1, 'Meet at Cafe Sperl for coffee?', NULL, 0, 1, 'chat123456', 0)",
            [recent_1],
        )
        .unwrap();
        let blob = build_attributed_blob("Sounds great, see you at 10!");
        conn.execute(
            "INSERT INTO message (ROWID, guid, date, text, attributedBody, is_from_me, handle_id, cache_roomnames, error)
             VALUES (2, 'g2', ?1, NULL, ?2, 1, 1, 'chat123456', 0)",
            rusqlite::params![recent_2, blob],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO message (ROWID, guid, date, text, attributedBody, is_from_me, handle_id, cache_roomnames, error)
             VALUES (3, 'g3', ?1, 'Old message outside window', NULL, 0, 2, NULL, 0)",
            [old],
        )
        .unwrap();

        // Seed Source AddressBook (phone + nickname)
        let ab1 = Connection::open(&ab_source).unwrap();
        ab1.execute_batch(
            "CREATE TABLE ZABCDRECORD (Z_PK INTEGER PRIMARY KEY, ZFIRSTNAME TEXT, ZLASTNAME TEXT, ZNICKNAME TEXT);
             CREATE TABLE ZABCDPHONENUMBER (Z_PK INTEGER PRIMARY KEY, ZOWNER INTEGER, ZFULLNUMBER TEXT, ZORDERINGINDEX INTEGER);
             CREATE TABLE ZABCDEMAILADDRESS (Z_PK INTEGER PRIMARY KEY, ZOWNER INTEGER, ZADDRESS TEXT);
             INSERT INTO ZABCDRECORD VALUES (1, 'Alex', 'Rivera', 'Captain');
             INSERT INTO ZABCDRECORD VALUES (2, 'Alex', 'Stone', NULL);
             INSERT INTO ZABCDPHONENUMBER VALUES (1, 1, '+1 (555) 010-1001', 0);
             INSERT INTO ZABCDPHONENUMBER VALUES (2, 2, '+1 (555) 010-2002', 0);",
        )
        .unwrap();

        // Seed Top-level AddressBook (email handle)
        let ab2 = Connection::open(&ab_top).unwrap();
        ab2.execute_batch(
            "CREATE TABLE ZABCDRECORD (Z_PK INTEGER PRIMARY KEY, ZFIRSTNAME TEXT, ZLASTNAME TEXT, ZNICKNAME TEXT);
             CREATE TABLE ZABCDPHONENUMBER (Z_PK INTEGER PRIMARY KEY, ZOWNER INTEGER, ZFULLNUMBER TEXT, ZORDERINGINDEX INTEGER);
             CREATE TABLE ZABCDEMAILADDRESS (Z_PK INTEGER PRIMARY KEY, ZOWNER INTEGER, ZADDRESS TEXT);
             INSERT INTO ZABCDRECORD VALUES (1, 'Jordan', 'Lee', NULL);
             INSERT INTO ZABCDEMAILADDRESS VALUES (1, 1, 'jordan@example.com');",
        )
        .unwrap();

        (chat_db, root.join("AddressBook"))
    }

    #[test]
    fn reads_messages_resolves_contacts_fuzzy_searches_and_checks_availability() {
        let dir = test_dir("mac-messages-fixture");
        let (chat_db, ab_root) = seed_fixture_dbs(&dir);
        let bridge = MessagesBridge::new(chat_db, ab_root, false);

        // Diagnostics pass cleanly.
        let db_diag = bridge.check_messages_db_access();
        assert!(
            db_diag.contains("Required tables (message, handle) are present"),
            "{db_diag}"
        );
        let ab_diag = bridge.check_addressbook_access();
        assert!(
            ab_diag.contains("Successfully retrieved 3 contacts"),
            "{ab_diag}"
        );

        // Contacts include phone + email across both DBs, and nickname lookup works.
        let captain = bridge.find_contact_by_name("Captain");
        assert_eq!(captain.len(), 1);
        assert_eq!(captain[0].name, "Alex Rivera");
        assert_eq!(captain[0].phone, "15550101001");

        let jordan = bridge.find_contact_by_name("Jordan");
        assert_eq!(jordan.len(), 1);
        assert_eq!(jordan[0].phone, "jordan@example.com");

        // Recent messages decode both plain text and attributedBody, with group chat & contact names.
        let recent = bridge.get_recent_messages(24, None);
        assert!(
            recent.contains("[Weekend Hiking] Alex Rivera: Meet at Cafe Sperl for coffee?"),
            "{recent}"
        );
        assert!(
            recent.contains("[Weekend Hiking] You: Sounds great, see you at 10!"),
            "{recent}"
        );
        assert!(!recent.contains("Old message outside window"), "{recent}");

        // Ambiguous name triggers contact:N disambiguation, and contact:1 resolves it.
        let ambig = bridge.get_recent_messages(24, Some("Alex"));
        assert!(ambig.contains("Multiple contacts found"), "{ambig}");
        let pick = bridge.get_recent_messages(24, Some("contact:1"));
        assert!(pick.contains("Cafe Sperl"), "{pick}");

        // Fuzzy message search finds coffee with typo tolerance.
        let search = bridge.fuzzy_search_messages("cofee", 24, 0.6);
        assert!(
            search.contains("Meet at Cafe Sperl for coffee?"),
            "{search}"
        );

        // Group chats list works.
        let chats = bridge.get_chats();
        assert!(chats.contains("Weekend Hiking (ID: chat123456)"), "{chats}");

        // iMessage availability distinguishes iMessage vs SMS.
        assert!(
            bridge
                .check_imessage_availability("+1 555-010-1001")
                .unwrap()
        );
        assert!(
            !bridge
                .check_imessage_availability("+1 555-010-9999")
                .unwrap()
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
