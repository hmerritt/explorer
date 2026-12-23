use super::*;
use crate::explorer::{
    entry::FileEntry,
    filesystem::{EntryVisibility, should_hide_entry_with_metadata},
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use std::{
    collections::HashMap,
    ffi::{OsStr, OsString},
};

// Ordered rowids let SQLite and FTS return shallow matches first without sorting
// or buffering the entire result set. The low bits are DFS traversal order.
const SHIFT: u32 = 48;
pub(super) const MASK: i64 = (1 << SHIFT) - 1;
pub(super) const DIR: i64 = 1;
pub(super) const DOT: i64 = 2;
pub(super) const HIDDEN: i64 = 4;

#[cfg(unix)]
pub(super) fn encode(s: &OsStr) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    s.as_bytes().to_vec()
}
#[cfg(windows)]
pub(super) fn encode(s: &OsStr) -> Vec<u8> {
    use std::os::windows::ffi::OsStrExt;
    // Normal names use UTF-8. NUL cannot occur in a filename, so it tags
    // the uncommon case of raw UTF-16 with unpaired surrogates.
    if let Some(text) = s.to_str() {
        return text.as_bytes().to_vec();
    }
    std::iter::once(0)
        .chain(s.encode_wide().flat_map(u16::to_le_bytes))
        .collect()
}

pub(super) fn decode(bytes: Vec<u8>) -> Result<OsString> {
    #[cfg(windows)]
    let name = if let Some(bytes) = bytes.strip_prefix(&[0]) {
        use std::os::windows::ffi::OsStringExt;
        if bytes.len() % 2 != 0 {
            return Err("Invalid name in index".into());
        }
        OsString::from_wide(
            &bytes
                .chunks_exact(2)
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
                .collect::<Vec<_>>(),
        )
    } else {
        OsString::from(String::from_utf8(bytes)?)
    };
    #[cfg(unix)]
    let name = {
        use std::os::unix::ffi::OsStringExt;
        OsString::from_vec(bytes)
    };
    if Path::new(&name).file_name() != Some(&name) || name.as_encoded_bytes().contains(&0) {
        return Err("Invalid name in index".into());
    }
    Ok(name)
}

pub(super) fn create(path: &Path) -> Result<Connection> {
    let conn = Connection::open(path)?;
    conn.execute_batch(
        "
        PRAGMA journal_mode=DELETE;
        PRAGMA synchronous=NORMAL;
        PRAGMA cache_size=-32768;
        CREATE TABLE entries(id INTEGER PRIMARY KEY, parent INTEGER NOT NULL,
            name BLOB NOT NULL, folded TEXT NOT NULL, flags INTEGER NOT NULL, last INTEGER,
            UNIQUE(parent,name));
        CREATE INDEX directories ON entries(id) WHERE flags&1!=0;
        CREATE TABLE state(seq INTEGER, base INTEGER, depth INTEGER, count INTEGER);
        INSERT INTO state VALUES(0,0,0,0);
        CREATE VIRTUAL TABLE grams USING fts5(folded, content='entries', content_rowid='id',
            tokenize='trigram case_sensitive 1', detail=none, columnsize=0);
        CREATE TRIGGER add_name AFTER INSERT ON entries BEGIN
          INSERT INTO grams(rowid, folded) VALUES(new.id,new.folded);
        END;
        CREATE TRIGGER remove_name AFTER DELETE ON entries BEGIN
          INSERT INTO grams(grams,rowid,folded) VALUES('delete',old.id,old.folded);
        END;
        PRAGMA user_version=1;
    ",
    )?;
    Ok(conn)
}

pub(super) fn open(path: &Path, write: bool) -> Result<Connection> {
    let flags = if write {
        OpenFlags::SQLITE_OPEN_READ_WRITE
    } else {
        OpenFlags::SQLITE_OPEN_READ_ONLY
    };
    let conn = Connection::open_with_flags(path, flags)?;
    conn.busy_timeout(Duration::from_secs(2))?;
    conn.execute_batch("PRAGMA cache_size=-16384; PRAGMA trusted_schema=OFF;")?;
    if conn.query_row("PRAGMA user_version", [], |r| r.get::<_, i32>(0))? != 1 {
        return Err("Unsupported index version. Rebuild this index.".into());
    }
    Ok(conn)
}

#[derive(Default)]
pub(super) struct Counter {
    pub seq: i64,
    pub depth: i64,
    pub count: i64,
}
impl Counter {
    pub fn load(c: &Connection) -> Result<Self> {
        Ok(c.query_row("SELECT seq,depth,count FROM state", [], |r| {
            Ok(Self {
                seq: r.get(0)?,
                depth: r.get(1)?,
                count: r.get(2)?,
            })
        })?)
    }
    pub fn save(&self, c: &Connection) -> Result<()> {
        c.execute(
            "UPDATE state SET seq=?, depth=?, count=?",
            params![self.seq, self.depth, self.count],
        )?;
        Ok(())
    }
    pub fn insert(&mut self, c: &Connection, parent: i64, name: &OsStr, flags: i64) -> Result<i64> {
        let depth = (parent >> SHIFT) + 1;
        self.seq += 1;
        if depth > 32767 || self.seq > MASK {
            return Err("Index capacity exceeded".into());
        }
        self.depth = self.depth.max(depth);
        self.count += 1;
        let id = (depth << SHIFT) | self.seq;
        c.prepare_cached("INSERT INTO entries(id,parent,name,folded,flags) VALUES(?,?,?,?,?)")?
            .execute(params![
                id,
                parent,
                encode(name),
                name.to_string_lossy().to_lowercase(),
                flags
            ])?;
        Ok(id)
    }
}
pub(super) fn finish_directory(c: &Connection, id: i64, last: i64) -> Result<()> {
    c.prepare_cached("UPDATE entries SET last=? WHERE id=?")?
        .execute([last, id])?;
    Ok(())
}

pub(super) fn find(c: &Connection, parent: i64, name: &OsStr) -> Result<Option<(i64, i64)>> {
    Ok(
        c.prepare_cached("SELECT id,flags FROM entries WHERE parent=? AND name=?")?
            .query_row(params![parent, encode(name)], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?,
    )
}
pub(super) fn directory(c: &Connection, relative: &Path) -> Result<Option<i64>> {
    let mut parent = 0;
    for name in relative {
        match find(c, parent, name)? {
            Some((id, flags)) if flags & DIR != 0 => parent = id,
            _ => return Ok(None),
        }
    }
    Ok(Some(parent))
}

pub(super) fn delete_tree(c: &Connection, id: i64) -> Result<i64> {
    let mut todo = vec![id];
    let mut removed = 0;
    let mut children = c.prepare_cached("SELECT id FROM entries WHERE parent=? AND flags&1!=0")?;
    let mut delete = c.prepare_cached("DELETE FROM entries WHERE parent=?")?;
    while let Some(dir) = todo.pop() {
        for child in children.query_map([dir], |r| r.get(0))? {
            todo.push(child?)
        }
        removed += delete.execute([dir])? as i64;
    }
    Ok(removed + c.execute("DELETE FROM entries WHERE id=?", [id])? as i64)
}

// MATCH sees only quoted, three-character terms. The final substring test
// checks adjacency, order and repetitions and treats query syntax literally.
fn trigrams(query: &str) -> Option<String> {
    let chars: Vec<_> = query.chars().take(66).collect();
    let mut terms = Vec::new();
    for gram in chars.windows(3) {
        let term = gram.iter().collect::<String>().replace('"', "\"\"");
        if !terms.contains(&term) {
            terms.push(term)
        }
    }
    (!terms.is_empty()).then(|| format!("\"{}\"", terms.join("\" AND \"")))
}

struct Resolver<'a> {
    conn: &'a Connection,
    sink: Option<&'a monitor::Sink>,
    verified: std::collections::HashSet<PathBuf>,
    root: &'a Path,
    scope: i64,
    mask: i64,
    parents: HashMap<i64, Option<Arc<Path>>>,
}
impl Resolver<'_> {
    fn parent(&mut self, mut id: i64) -> Result<Option<Arc<Path>>> {
        let mut tail = Vec::new();
        let mut base = loop {
            if id == self.scope {
                break Some(Arc::from(self.root));
            }
            if id == 0 {
                break None;
            }
            if let Some(p) = self.parents.get(&id) {
                break p.clone();
            }
            let (next, name, flags): (i64, Vec<u8>, i64) = self
                .conn
                .prepare_cached("SELECT parent,name,flags FROM entries WHERE id=?")?
                .query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            if next < 0 || next >= id {
                return Err("Invalid parent in search index".into());
            }
            if flags & self.mask != 0 {
                self.parents.insert(id, None);
                break None;
            }
            tail.push((id, decode(name)?));
            id = next;
        };
        for (id, name) in tail.into_iter().rev() {
            if self.parents.len() >= 16384 {
                self.parents.clear()
            }
            base = base.map(|p: Arc<Path>| Arc::from(p.join(name)));
            self.parents.insert(id, base.clone());
        }
        Ok(base)
    }
    fn materialize(&mut self, id: i64, visibility: EntryVisibility) -> Result<Option<FileEntry>> {
        let row = self
            .conn
            .prepare_cached("SELECT parent,name,flags FROM entries WHERE id=?")?
            .query_row([id], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, Vec<u8>>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })
            .optional()?;
        let Some((parent, raw, flags)) = row else {
            return Ok(None);
        };
        if flags & self.mask != 0 {
            return Ok(None);
        }
        let Some(parent) = self.parent(parent)? else {
            return Ok(None);
        };
        // An old snapshot may point through a directory replaced by a
        // symlink. Check each ancestor once per page, from the scope down.
        if !self.verified.contains(parent.as_ref()) {
            let mut here = self.root.to_owned();
            for component in parent.strip_prefix(self.root)? {
                here.push(component);
                if !self.verified.contains(&here) {
                    if !real_directory(&here)
                        || super::filesystem::should_hide_entry(component, &here, visibility)
                    {
                        return Ok(None);
                    }
                    if self.verified.len() >= 4096 {
                        self.verified.clear()
                    }
                    self.verified.insert(here.clone());
                }
            }
        }
        let name = decode(raw)?;
        let path = parent.join(&name);
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(e) => {
                if e.kind() == std::io::ErrorKind::NotFound
                    && let Some(sink) = self.sink
                {
                    sink.send(path)
                }
                return Ok(None);
            }
        };
        if should_hide_entry_with_metadata(&name, &path, visibility, &meta) {
            return Ok(None);
        }
        Ok(FileEntry::from_path_with_link_metadata(path, meta))
    }
}

#[derive(Clone)]
pub(in crate::explorer) struct Source {
    pub(super) record: Record,
    pub(super) sink: Option<monitor::Sink>,
    pub database: PathBuf,
    pub root: PathBuf,
    pub visibility: EntryVisibility,
    pub stale: bool,
    pub filtered: bool,
}

impl Source {
    fn resolver<'a>(&'a self, c: &'a Connection) -> Result<Resolver<'a>> {
        let relative = self.root.strip_prefix(&self.record.root.0)?;
        if !relative.as_os_str().is_empty() {
            let mut directory = self.record.root.0.clone();
            for component in relative {
                directory.push(component);
                if !real_directory(&directory) {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::NotFound,
                        "Folder is no longer covered by this index",
                    )
                    .into());
                }
            }
        }
        let scope = directory(c, relative)?.ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::NotFound, "Folder not found in index")
        })?;
        let mask = if self.visibility.show_dotfiles {
            0
        } else {
            DOT
        } | if self.visibility.show_hidden_attributes {
            0
        } else {
            HIDDEN
        };
        Ok(Resolver {
            conn: c,
            sink: self.sink.as_ref(),
            verified: Default::default(),
            root: &self.root,
            scope,
            mask,
            parents: HashMap::new(),
        })
    }

    fn connect(&self, cancel: Arc<AtomicBool>) -> Result<Connection> {
        self.record.verify()?;
        let mut c = open(&self.database, false)?;
        c.progress_handler(1000, Some(move || cancel.load(Ordering::Relaxed)))?;
        c.execute_batch("BEGIN")?;
        Ok(c)
    }

    pub fn page(&self, ids: &[i64], cancel: Arc<AtomicBool>) -> Result<Vec<FileEntry>> {
        let c = self.connect(cancel.clone())?;
        let mut resolver = self.resolver(&c)?;
        let mut entries = Vec::new();
        for &id in ids {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            if let Some(entry) = resolver.materialize(id, self.visibility)? {
                entries.push(entry)
            }
        }
        Ok(entries)
    }

    pub fn search(
        &self,
        query: &str,
        cancel: Arc<AtomicBool>,
        first: impl FnOnce(Vec<FileEntry>),
    ) -> Result<Vec<i64>> {
        let c = self.connect(cancel.clone())?;
        let mut resolver = self.resolver(&c)?;
        let mut pending = Some(first);
        let mut page = Vec::new();
        let mut ids = Vec::new();
        if query.trim().is_empty() || query.contains('\0') {
            return Ok(ids);
        }
        let query = query.to_lowercase();
        let terms = trigrams(&query);
        let scope = resolver.scope;
        let (base, depth): (i64, i64) = c.query_row("SELECT base,depth FROM state", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
        let mut ranges = Vec::new();
        if scope == 0 {
            ranges.push((1, i64::MAX))
        } else {
            // DFS intervals prune the immutable build. New records after the
            // build watermark are checked by parent chain, including moves.
            let last: Option<i64> =
                c.query_row("SELECT last FROM entries WHERE id=?", [scope], |r| r.get(0))?;
            for d in ((scope >> SHIFT) + 1)..=depth {
                let start = d << SHIFT;
                if let Some(end) = last {
                    ranges.push((start + (scope & MASK) + 1, start + end))
                }
                ranges.push((start + base + 1, start + MASK));
            }
        }
        let sql = if terms.is_some() {
            "SELECT id,parent,flags,entries.folded FROM grams CROSS JOIN entries ON id=grams.rowid
             WHERE grams MATCH ?1 AND grams.rowid BETWEEN ?2 AND ?3 ORDER BY grams.rowid"
        } else {
            "SELECT id,parent,flags,folded FROM entries WHERE id BETWEEN ?2 AND ?3 AND instr(folded,?1)>0 ORDER BY id"
        };
        let mut stmt = c.prepare(sql)?;
        for (lo, hi) in ranges {
            let mut rows = stmt.query(params![terms.as_deref().unwrap_or(&query), lo, hi])?;
            while let Some(row) = rows.next()? {
                if cancel.load(Ordering::Relaxed) {
                    return Err("Search cancelled".into());
                }
                if row.get::<_, i64>(2)? & resolver.mask != 0
                    || (terms.is_some() && !row.get_ref(3)?.as_str()?.contains(&query))
                {
                    continue;
                }
                let id = row.get(0)?;
                if scope != 0 || resolver.mask != 0 {
                    let parent = row.get(1)?;
                    if resolver.parent(parent)?.is_none() {
                        continue;
                    }
                }
                if pending.is_some() {
                    let Some(entry) = resolver.materialize(id, self.visibility)? else {
                        continue;
                    };
                    page.push(entry);
                    if page.len() == PAGE {
                        pending.take().unwrap()(std::mem::take(&mut page))
                    }
                }
                ids.push(id);
            }
        }
        if let Some(send) = pending {
            send(page)
        }
        Ok(ids)
    }
}

#[cfg(target_os = "linux")]
pub(super) fn restore_watches(
    c: &Connection,
    root: &Path,
    monitor: &Monitor,
    stop: &AtomicBool,
) -> Result<()> {
    let mut resolver = Resolver {
        conn: c,
        sink: None,
        verified: Default::default(),
        root,
        scope: 0,
        mask: 0,
        parents: HashMap::new(),
    };
    let mut stmt = c.prepare("SELECT id FROM entries WHERE flags&1!=0")?;
    for id in stmt.query_map([], |r| r.get(0))? {
        if stop.load(Ordering::Relaxed) || monitor.lost.load(Ordering::Relaxed) {
            break;
        }
        if let Some(dir) = resolver.parent(id?)?
            && real_directory(&dir)
        {
            monitor.directory(&dir)
        }
    }
    Ok(())
}
