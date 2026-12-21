use std::cmp::Reverse;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use nucleo_matcher::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use rusqlite::{Connection, OptionalExtension, params};

use crate::smart::{ClipboardKind, classify_content, make_preview_line};

const MAX_UNPINNED_RECORDS: i64 = 200;
const MAX_STORED_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone)]
pub struct ClipboardRecord {
    pub id: i64,
    pub content: String,
    pub preview_line: String,
    pub source_app: String,
    pub kind: ClipboardKind,
    pub pinned: bool,
    pub created_epoch_secs: u64,
    pub char_count: usize,
    pub image_path: Option<PathBuf>,
    pub image_width: Option<u32>,
    pub image_height: Option<u32>,
}

pub struct ClipboardStore {
    conn: Mutex<Connection>,
}

impl ClipboardStore {
    pub fn open_file(path: &Path) -> rusqlite::Result<Self> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = Connection::open(path)?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> rusqlite::Result<Self> {
        let conn = Connection::open_in_memory()?;
        Self::init(conn)
    }

    fn init(conn: Connection) -> rusqlite::Result<Self> {
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA secure_delete = ON;
            PRAGMA busy_timeout = 3000;
            CREATE TABLE IF NOT EXISTS clipboard_items (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                content TEXT NOT NULL,
                preview_line TEXT NOT NULL,
                source_app TEXT NOT NULL,
                kind TEXT NOT NULL,
                pinned INTEGER NOT NULL DEFAULT 0,
                created_at INTEGER NOT NULL,
                char_count INTEGER NOT NULL,
                image_path TEXT,
                image_width INTEGER,
                image_height INTEGER
            );
            CREATE INDEX IF NOT EXISTS idx_clip_order
                ON clipboard_items(pinned DESC, created_at DESC, id DESC);
            ",
        )?;
        migrate_image_columns(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub fn record_text(&self, raw: &str, source_app: &str) -> rusqlite::Result<Option<ClipboardRecord>> {
        let content = truncate_utf8(raw, MAX_STORED_BYTES);
        if content.trim().is_empty() {
            return Ok(None);
        }
        let now = now_epoch_secs();
        let kind = classify_content(&content);
        let preview = make_preview_line(&content);
        let char_count = content.chars().count();

        let conn = self.conn.lock().expect("clipboard store poisoned");

        // 去重：若已存在完全相同内容，直接刷新时间戳并保留原置顶状态
        let existing: Option<(i64, i64)> = conn
            .query_row(
                "SELECT id, pinned FROM clipboard_items WHERE content = ?1 LIMIT 1",
                params![content],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;

        let (id, pinned) = if let Some((existing_id, pinned_int)) = existing {
            conn.execute(
                "UPDATE clipboard_items SET created_at = ?1, source_app = ?2 WHERE id = ?3",
                params![now as i64, source_app, existing_id],
            )?;
            (existing_id, pinned_int != 0)
        } else {
            conn.execute(
                "INSERT INTO clipboard_items (content, preview_line, source_app, kind, pinned, created_at, char_count)
                 VALUES (?1, ?2, ?3, ?4, 0, ?5, ?6)",
                params![
                    content,
                    preview,
                    source_app,
                    kind.as_str(),
                    now as i64,
                    char_count as i64
                ],
            )?;
            let new_id = conn.last_insert_rowid();
            prune_unpinned_and_cleanup(&conn)?;
            (new_id, false)
        };

        Ok(Some(ClipboardRecord {
            id,
            content,
            preview_line: preview,
            source_app: source_app.to_string(),
            kind,
            pinned,
            created_epoch_secs: now,
            char_count,
            image_path: None,
            image_width: None,
            image_height: None,
        }))
    }

    pub fn record_image(
        &self,
        png_bytes: &[u8],
        width: u32,
        height: u32,
        source_app: &str,
        images_dir: &Path,
    ) -> rusqlite::Result<Option<ClipboardRecord>> {
        if png_bytes.is_empty() || width == 0 || height == 0 {
            return Ok(None);
        }

        let hash = fnv1a_64(png_bytes);
        let content = format!("image:{hash:016x}");
        let preview_line = format!("图片 · {width} × {height}");
        let target_path = images_dir.join(format!("{hash:016x}.png"));
        let now = now_epoch_secs();

        let conn = self.conn.lock().expect("clipboard store poisoned");

        let existing: Option<(i64, i64, Option<String>)> = conn
            .query_row(
                "SELECT id, pinned, image_path FROM clipboard_items WHERE content = ?1 LIMIT 1",
                params![content],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;

        let (id, pinned, final_path) = if let Some((existing_id, pinned_int, existing_path)) =
            existing
        {
            let resolved_path = existing_path
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| target_path.clone());
            if !resolved_path.exists() {
                write_png_atomically(&resolved_path, png_bytes)
                    .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
            }
            conn.execute(
                "UPDATE clipboard_items SET created_at = ?1, source_app = ?2, image_path = ?3 WHERE id = ?4",
                params![
                    now as i64,
                    source_app,
                    resolved_path.to_string_lossy().as_ref(),
                    existing_id
                ],
            )?;
            (existing_id, pinned_int != 0, resolved_path)
        } else {
            write_png_atomically(&target_path, png_bytes)
                .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
            conn.execute(
                "INSERT INTO clipboard_items (content, preview_line, source_app, kind, pinned, created_at, char_count, image_path, image_width, image_height)
                 VALUES (?1, ?2, ?3, ?4, 0, ?5, 0, ?6, ?7, ?8)",
                params![
                    content,
                    preview_line,
                    source_app,
                    ClipboardKind::Image.as_str(),
                    now as i64,
                    target_path.to_string_lossy().as_ref(),
                    width as i64,
                    height as i64,
                ],
            )?;
            let new_id = conn.last_insert_rowid();
            prune_unpinned_and_cleanup(&conn)?;
            (new_id, false, target_path)
        };

        Ok(Some(ClipboardRecord {
            id,
            content,
            preview_line,
            source_app: source_app.to_string(),
            kind: ClipboardKind::Image,
            pinned,
            created_epoch_secs: now,
            char_count: 0,
            image_path: Some(final_path),
            image_width: Some(width),
            image_height: Some(height),
        }))
    }

    pub fn list(&self, filter: &str, limit: usize) -> Vec<ClipboardRecord> {
        if limit == 0 {
            return Vec::new();
        }
        let Ok(conn) = self.conn.lock() else {
            return Vec::new();
        };
        let sql = "SELECT id, content, preview_line, source_app, kind, pinned, created_at, char_count, image_path, image_width, image_height
                   FROM clipboard_items
                   ORDER BY pinned DESC, created_at DESC, id DESC
                   LIMIT 250";
        let Ok(mut stmt) = conn.prepare(sql) else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map([], |r| {
            let kind_str: String = r.get(4)?;
            let image_path: Option<String> = r.get(8)?;
            let image_width: Option<i64> = r.get(9)?;
            let image_height: Option<i64> = r.get(10)?;
            Ok(ClipboardRecord {
                id: r.get(0)?,
                content: r.get(1)?,
                preview_line: r.get(2)?,
                source_app: r.get(3)?,
                kind: ClipboardKind::from_str_lossy(&kind_str),
                pinned: r.get::<_, i64>(5)? != 0,
                created_epoch_secs: r.get::<_, i64>(6)?.max(0) as u64,
                char_count: r.get::<_, i64>(7)?.max(0) as usize,
                image_path: image_path.filter(|s| !s.is_empty()).map(PathBuf::from),
                image_width: image_width.and_then(|v| u32::try_from(v).ok()),
                image_height: image_height.and_then(|v| u32::try_from(v).ok()),
            })
        }) else {
            return Vec::new();
        };

        let mut items: Vec<ClipboardRecord> = rows.flatten().collect();
        let trimmed = filter.trim();
        if trimmed.is_empty() {
            items.truncate(limit);
            return items;
        }

        let tokens: Vec<String> = trimmed.split_whitespace().map(str::to_lowercase).collect();
        let mut literal_out = Vec::new();
        for item in &items {
            let hay_content = item.content.to_lowercase();
            let hay_preview = item.preview_line.to_lowercase();
            let hay_app = item.source_app.to_lowercase();
            let hay_badge = item.kind.badge().to_lowercase();
            let all_matched = tokens.iter().all(|tok| {
                hay_content.contains(tok)
                    || hay_preview.contains(tok)
                    || hay_app.contains(tok)
                    || hay_badge.contains(tok)
            });
            if all_matched {
                literal_out.push(item.clone());
                if literal_out.len() >= limit {
                    break;
                }
            }
        }
        if !literal_out.is_empty() {
            return literal_out;
        }

        let mut matcher = Matcher::new(Config::DEFAULT);
        let pattern = Pattern::new(
            trimmed,
            CaseMatching::Ignore,
            Normalization::Smart,
            AtomKind::Fuzzy,
        );
        let mut buf = Vec::new();
        let mut scored: Vec<(usize, u32, ClipboardRecord)> = Vec::new();
        for (idx, item) in items.into_iter().enumerate() {
            let haystack = format!(
                "{} {} {} {}",
                item.content,
                item.preview_line,
                item.source_app,
                item.kind.badge()
            );
            buf.clear();
            if let Some(score) = pattern.score(Utf32Str::new(&haystack, &mut buf), &mut matcher) {
                scored.push((idx, score, item));
            }
        }
        scored.sort_by_key(|&(idx, score, _)| (Reverse(score), idx));
        scored
            .into_iter()
            .take(limit)
            .map(|(_, _, item)| item)
            .collect()
    }

    pub fn toggle_pin(&self, id: i64) -> Option<bool> {
        let conn = self.conn.lock().ok()?;
        let cur: i64 = conn
            .query_row(
                "SELECT pinned FROM clipboard_items WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()
            .ok()??;
        let next = if cur != 0 { 0 } else { 1 };
        conn.execute(
            "UPDATE clipboard_items SET pinned = ?1 WHERE id = ?2",
            params![next, id],
        )
        .ok()?;
        Some(next != 0)
    }

    pub fn delete(&self, id: i64) {
        if let Ok(conn) = self.conn.lock() {
            let candidate: Option<String> = conn
                .query_row(
                    "SELECT image_path FROM clipboard_items WHERE id = ?1",
                    params![id],
                    |r| r.get(0),
                )
                .optional()
                .ok()
                .flatten()
                .flatten();
            let _ = conn.execute("DELETE FROM clipboard_items WHERE id = ?1", params![id]);
            if let Some(path) = candidate {
                cleanup_orphan_images(&conn, &[path]);
            }
        }
    }

    pub fn clear_unpinned(&self) {
        if let Ok(conn) = self.conn.lock() {
            let candidates = query_image_paths(
                &conn,
                "SELECT image_path FROM clipboard_items WHERE pinned = 0 AND image_path IS NOT NULL",
                [],
            );
            let _ = conn.execute("DELETE FROM clipboard_items WHERE pinned = 0", []);
            cleanup_orphan_images(&conn, &candidates);
        }
    }

    pub fn count(&self) -> usize {
        self.conn
            .lock()
            .ok()
            .and_then(|c| {
                c.query_row("SELECT COUNT(*) FROM clipboard_items", [], |r| {
                    r.get::<_, i64>(0)
                })
                .ok()
            })
            .map(|n| n.max(0) as usize)
            .unwrap_or(0)
    }
}

pub(crate) fn fnv1a_64(bytes: &[u8]) -> u64 {
    const OFFSET_BASIS: u64 = 0xcbf29ce484222325;
    const PRIME: u64 = 0x100000001b3;
    let mut hash = OFFSET_BASIS;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(PRIME);
    }
    hash
}

fn migrate_image_columns(conn: &Connection) -> rusqlite::Result<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(clipboard_items)")?;
    let existing: HashSet<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))?
        .filter_map(Result::ok)
        .collect();
    if !existing.contains("image_path") {
        conn.execute("ALTER TABLE clipboard_items ADD COLUMN image_path TEXT", [])?;
    }
    if !existing.contains("image_width") {
        conn.execute(
            "ALTER TABLE clipboard_items ADD COLUMN image_width INTEGER",
            [],
        )?;
    }
    if !existing.contains("image_height") {
        conn.execute(
            "ALTER TABLE clipboard_items ADD COLUMN image_height INTEGER",
            [],
        )?;
    }
    Ok(())
}

fn write_png_atomically(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp_name = format!(
        "{}.tmp",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("clipboard.png")
    );
    let tmp_path = path.with_file_name(tmp_name);
    if let Err(err) = std::fs::write(&tmp_path, bytes) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }
    if let Err(err) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(())
}

fn prune_unpinned_and_cleanup(conn: &Connection) -> rusqlite::Result<()> {
    let candidates = query_image_paths(
        conn,
        "SELECT image_path FROM clipboard_items
         WHERE pinned = 0 AND image_path IS NOT NULL AND id NOT IN (
             SELECT id FROM clipboard_items WHERE pinned = 0 ORDER BY created_at DESC, id DESC LIMIT ?1
         )",
        params![MAX_UNPINNED_RECORDS],
    );
    // 淘汰超出保留上限的未置顶旧记录（置顶项永不自动淘汰）
    conn.execute(
        "DELETE FROM clipboard_items
         WHERE pinned = 0 AND id NOT IN (
            SELECT id FROM clipboard_items WHERE pinned = 0 ORDER BY created_at DESC, id DESC LIMIT ?1
         )",
        params![MAX_UNPINNED_RECORDS],
    )?;
    cleanup_orphan_images(conn, &candidates);
    Ok(())
}

fn query_image_paths<P: rusqlite::Params>(conn: &Connection, sql: &str, params: P) -> Vec<String> {
    let Ok(mut stmt) = conn.prepare(sql) else {
        return Vec::new();
    };
    let Ok(rows) = stmt.query_map(params, |r| r.get::<_, Option<String>>(0)) else {
        return Vec::new();
    };
    rows.flatten()
        .flatten()
        .filter(|s| !s.is_empty())
        .collect()
}

fn cleanup_orphan_images(conn: &Connection, candidate_paths: &[String]) {
    let mut seen = HashSet::new();
    for path in candidate_paths {
        if path.is_empty() || !seen.insert(path.as_str()) {
            continue;
        }
        let still_referenced: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM clipboard_items WHERE image_path = ?1)",
                params![path],
                |r| r.get::<_, i64>(0),
            )
            .map(|v| v != 0)
            .unwrap_or(true);
        if !still_referenced {
            let _ = std::fs::remove_file(Path::new(path));
        }
    }
}

fn truncate_utf8(raw: &str, max_bytes: usize) -> String {
    if raw.len() <= max_bytes {
        return raw.to_string();
    }
    let mut cut = max_bytes;
    while !raw.is_char_boundary(cut) {
        cut -= 1;
    }
    raw[..cut].to_string()
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
