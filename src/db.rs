//! SQLite persistence: who may add stickers, and which pack a group is on.
//!
//! Both tables are tiny and every query is a single indexed lookup, so a plain
//! mutex around one connection is enough — no pool needed.

use std::{path::Path, sync::Mutex};

use anyhow::{Context, Result};
use rusqlite::Connection;

pub struct Db {
    conn: Mutex<Connection>,
}

/// A blank database file is created on demand, so the usual reason SQLite
/// refuses to open one ("error code 14") is that its directory is not writable —
/// most often a docker bind mount owned by the host user rather than by the
/// unprivileged user inside the container. Say so, because SQLite does not.
fn open_failure_context(path: &Path) -> String {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let mut msg = format!("opening database {}", path.display());
    if !dir_is_writable(dir) {
        msg.push_str(&format!(
            "; {} is not writable by this process — if it is a mounted host \
             directory, `chown 10001:10001` it, or use a named volume instead",
            dir.display()
        ));
    }
    msg
}

/// Probes by creating a file, since permission bits alone do not account for
/// ownership, ACLs, or a read-only mount.
fn dir_is_writable(dir: &Path) -> bool {
    let probe = dir.join(".stickerbot-write-probe");
    match std::fs::File::create(&probe) {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating database directory {}", parent.display()))?;
        }

        let conn = Connection::open(path).with_context(|| open_failure_context(path))?;
        let db = Self {
            conn: Mutex::new(conn),
        };
        db.migrate()?;
        Ok(db)
    }

    /// An in-memory database, for tests.
    #[cfg(test)]
    pub fn open_in_memory() -> Result<Self> {
        let db = Self {
            conn: Mutex::new(Connection::open_in_memory()?),
        };
        db.migrate()?;
        Ok(db)
    }

    fn migrate(&self) -> Result<()> {
        let conn = self.lock();
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS chosen_users (
                 chat_id INTEGER NOT NULL,
                 user_id INTEGER NOT NULL,
                 PRIMARY KEY (chat_id, user_id)
             );
             CREATE TABLE IF NOT EXISTS packs (
                 chat_id  INTEGER PRIMARY KEY,
                 pack_idx INTEGER NOT NULL DEFAULT 1
             );",
        )
        .context("running database migrations")?;
        Ok(())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        // A panic while holding the lock would poison it, but every critical
        // section here is a single statement that cannot panic.
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Has this user been granted sticker rights in this chat?
    pub fn is_chosen(&self, chat_id: i64, user_id: i64) -> Result<bool> {
        let conn = self.lock();
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM chosen_users WHERE chat_id = ?1 AND user_id = ?2",
            (chat_id, user_id),
            |row| row.get(0),
        )?;
        Ok(count > 0)
    }

    /// Grant or revoke sticker rights. Returns `true` if the user now has them.
    pub fn toggle_chosen(&self, chat_id: i64, user_id: i64) -> Result<bool> {
        let conn = self.lock();
        let removed = conn.execute(
            "DELETE FROM chosen_users WHERE chat_id = ?1 AND user_id = ?2",
            (chat_id, user_id),
        )?;
        if removed > 0 {
            return Ok(false);
        }
        conn.execute(
            "INSERT INTO chosen_users (chat_id, user_id) VALUES (?1, ?2)",
            (chat_id, user_id),
        )?;
        Ok(true)
    }

    /// The pack number this group is currently filling (1-based).
    pub fn pack_idx(&self, chat_id: i64) -> Result<i64> {
        let conn = self.lock();
        let idx = conn
            .query_row(
                "SELECT pack_idx FROM packs WHERE chat_id = ?1",
                (chat_id,),
                |row| row.get(0),
            )
            .or_else(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => Ok(1),
                other => Err(other),
            })?;
        Ok(idx)
    }

    /// Move the group on to its next pack, returning the new index.
    pub fn bump_pack_idx(&self, chat_id: i64) -> Result<i64> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO packs (chat_id, pack_idx) VALUES (?1, 2)
             ON CONFLICT (chat_id) DO UPDATE SET pack_idx = pack_idx + 1",
            (chat_id,),
        )?;
        let idx = conn.query_row(
            "SELECT pack_idx FROM packs WHERE chat_id = ?1",
            (chat_id,),
            |row| row.get(0),
        )?;
        Ok(idx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_a_missing_path_creates_the_file_and_its_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("nested/stickerbot.db");

        let db = Db::open(&path).unwrap();
        assert!(path.exists());
        // Migrations ran, so the schema is usable straight away.
        assert_eq!(db.pack_idx(-100).unwrap(), 1);

        // Reopening keeps what was there.
        drop(db);
        let db = Db::open(&path).unwrap();
        assert_eq!(db.bump_pack_idx(-100).unwrap(), 2);
    }

    #[test]
    fn chosen_users_toggle_on_and_off() {
        let db = Db::open_in_memory().unwrap();
        assert!(!db.is_chosen(-100, 7).unwrap());

        assert!(db.toggle_chosen(-100, 7).unwrap());
        assert!(db.is_chosen(-100, 7).unwrap());
        // Scoped per chat.
        assert!(!db.is_chosen(-200, 7).unwrap());

        assert!(!db.toggle_chosen(-100, 7).unwrap());
        assert!(!db.is_chosen(-100, 7).unwrap());
    }

    #[test]
    fn pack_idx_starts_at_one_and_increments() {
        let db = Db::open_in_memory().unwrap();
        assert_eq!(db.pack_idx(-100).unwrap(), 1);
        assert_eq!(db.bump_pack_idx(-100).unwrap(), 2);
        assert_eq!(db.pack_idx(-100).unwrap(), 2);
        assert_eq!(db.bump_pack_idx(-100).unwrap(), 3);
        // Other chats are unaffected.
        assert_eq!(db.pack_idx(-200).unwrap(), 1);
    }
}
