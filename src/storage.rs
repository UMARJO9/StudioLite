//! Settings and chats kept between sessions, in JSON files with one value per key.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

use serde::{Serialize, de::DeserializeOwned};
use serde_json::value::{RawValue, to_raw_value};

const FOLDER: &str = "StudioLite";
/// Where versions built on Tauri kept the same files.
const OLD_FOLDER: &str = "com.mehvar.studiolite";
const FILES: [&str; 2] = ["settings.json", "chats.json"];
/// Changes made in quick succession are written once.
const WRITE_DELAY: Duration = Duration::from_millis(200);

/// The folder with the program's data. On the first start, takes over the old version's files;
/// the originals stay where they are.
pub fn data_dir() -> PathBuf {
    let base = dirs::data_dir().unwrap_or_else(std::env::temp_dir);
    let dir = base.join(FOLDER);
    take_over(&base.join(OLD_FOLDER), &dir);
    dir
}

fn take_over(old: &Path, new: &Path) {
    if new.exists() || !old.exists() || std::fs::create_dir_all(new).is_err() {
        return;
    }
    for file in FILES {
        if old.join(file).exists()
            && let Err(e) = std::fs::copy(old.join(file), new.join(file))
        {
            eprintln!("could not take over {file}: {e}");
        }
    }
}

type Values = BTreeMap<String, Box<RawValue>>;

#[derive(Default)]
struct Content {
    /// None until the file is first needed.
    values: Option<Values>,
    /// Keys changed here and not written yet.
    changed: BTreeSet<String>,
    /// A write is on its way.
    scheduled: bool,
    /// What the file looked like when it was last read or written here. Another window of the
    /// program may change it.
    seen: Option<Stamp>,
}

/// When a file was changed, and its size.
type Stamp = (SystemTime, u64);

fn stamp(path: &Path) -> Option<Stamp> {
    let data = std::fs::metadata(path).ok()?;
    Some((data.modified().ok()?, data.len()))
}

struct Shared {
    path: PathBuf,
    content: Mutex<Content>,
    /// Held while writing, so that an older state never replaces a newer one.
    writing: Mutex<()>,
}

/// Cheap to clone; may be used from any thread.
#[derive(Clone)]
pub struct JsonFile(Arc<Shared>);

impl JsonFile {
    pub fn new(path: PathBuf) -> Self {
        let content = Mutex::default();
        Self(Arc::new(Shared {
            path,
            content,
            writing: Mutex::new(()),
        }))
    }

    /// The stored value, or None if there is none.
    pub fn get<T: DeserializeOwned>(&self, key: &str) -> io::Result<Option<T>> {
        let content = self.0.loaded()?;
        let value = content.values.as_ref().and_then(|values| values.get(key));
        Ok(value
            .map(|value| serde_json::from_str(value.get()))
            .transpose()?)
    }

    /// Changes the value now and the file shortly after.
    pub fn set<T: Serialize>(&self, key: &str, value: &T) -> io::Result<()> {
        let value = to_raw_value(value)?;
        let mut content = self.0.loaded()?;
        if let Some(values) = &mut content.values {
            values.insert(key.to_string(), value);
        }
        content.changed.insert(key.to_string());
        if !std::mem::replace(&mut content.scheduled, true) {
            let file = self.clone();
            std::thread::spawn(move || {
                std::thread::sleep(WRITE_DELAY);
                file.flush();
            });
        }
        Ok(())
    }

    /// Writes pending changes. Must be called before the program ends.
    pub fn flush(&self) {
        if let Err(e) = self.0.write() {
            eprintln!("could not save {}: {e}", self.0.path.display());
        }
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Content> {
        self.content.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn loaded(&self) -> io::Result<MutexGuard<'_, Content>> {
        let mut content = self.lock();
        if content.values.is_none() || content.seen != stamp(&self.path) {
            // What another window has saved, except for what was changed here since.
            let mut values = self.read()?;
            if let Some(own) = content.values.take() {
                let changed = content.changed.iter();
                let kept = changed.filter_map(|key| Some((key.clone(), own.get(key)?.clone())));
                values.extend(kept);
            }
            content.values = Some(values);
            content.seen = stamp(&self.path);
        }
        Ok(content)
    }

    fn read(&self) -> io::Result<Values> {
        let text = match std::fs::read(&self.path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Values::new()),
            Err(e) => return Err(e),
        };
        match serde_json::from_slice(&text) {
            Ok(values) => Ok(values),
            Err(e) => {
                // The next save would erase whatever can still be rescued from the damaged file.
                let copy = self.path.with_extension("json.broken");
                eprintln!(
                    "{} is damaged ({e}), kept as {}",
                    self.path.display(),
                    copy.display()
                );
                std::fs::rename(&self.path, copy)?;
                Ok(Values::new())
            }
        }
    }

    fn write(&self) -> io::Result<()> {
        let _writing = self.writing.lock().unwrap_or_else(|e| e.into_inner());
        let (json, changed) = {
            self.lock().scheduled = false;
            // Only the keys changed here replace what is in the file by now.
            let mut content = self.loaded()?;
            if content.changed.is_empty() {
                return Ok(());
            }
            let json = serde_json::to_vec(&content.values)?;
            (json, std::mem::take(&mut content.changed))
        };
        // Written aside and swapped in: a crash half-way must not damage the file.
        let extension = format!("json.{}.tmp", std::process::id());
        let temporary = self.path.with_extension(extension);
        let result = self
            .path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&temporary, json))
            .and_then(|()| std::fs::rename(&temporary, &self.path));
        let mut content = self.lock();
        match &result {
            Ok(()) => content.seen = stamp(&self.path),
            Err(_) => content.changed.extend(changed),
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("studiolite-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn remembers_values() {
        let dir = temp_dir("storage");
        let file = JsonFile::new(dir.join("a.json"));
        assert_eq!(file.get::<u32>("x").unwrap(), None);
        file.set("x", &1).unwrap();
        file.set("y", &vec!["ж"]).unwrap();
        file.flush();
        let again = JsonFile::new(dir.join("a.json"));
        assert_eq!(again.get::<u32>("x").unwrap(), Some(1));
        assert_eq!(
            again.get::<Vec<String>>("y").unwrap(),
            Some(vec!["ж".to_string()])
        );
        assert!(again.get::<u32>("y").is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn keeps_a_damaged_file_aside() {
        let dir = temp_dir("damaged");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.json"), "{\"x\": [1, 2").unwrap();
        let file = JsonFile::new(dir.join("a.json"));
        file.set("y", &1).unwrap();
        file.flush();
        assert_eq!(
            std::fs::read_to_string(dir.join("a.json")).unwrap(),
            "{\"y\":1}"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("a.json.broken")).unwrap(),
            "{\"x\": [1, 2"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn takes_over_the_old_versions_files_once() {
        let dir = temp_dir("takeover");
        let (old, new) = (dir.join("old"), dir.join("new"));
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("settings.json"), "{\"lastProject\":\"/a\"}").unwrap();
        take_over(&old, &new);
        let last = JsonFile::new(new.join("settings.json")).get::<String>("lastProject");
        assert_eq!(last.unwrap().as_deref(), Some("/a"));
        std::fs::write(new.join("settings.json"), "{}").unwrap();
        take_over(&old, &new);
        assert_eq!(
            std::fs::read_to_string(new.join("settings.json")).unwrap(),
            "{}"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn two_windows_do_not_undo_each_other() {
        let dir = temp_dir("shared");
        let (a, b) = (
            JsonFile::new(dir.join("s.json")),
            JsonFile::new(dir.join("s.json")),
        );
        a.set("one", &1).unwrap();
        a.flush();
        assert_eq!(b.get::<i32>("one").unwrap(), Some(1));
        b.set("two", &2).unwrap();
        b.flush();
        // The first window has not read the file since, and has a change of its own.
        a.set("three", &3).unwrap();
        a.flush();
        let c = JsonFile::new(dir.join("s.json"));
        let all = ["one", "two", "three"].map(|key| c.get::<i32>(key).unwrap());
        assert_eq!(all, [Some(1), Some(2), Some(3)]);
        assert_eq!(a.get::<i32>("two").unwrap(), Some(2));
        let _ = std::fs::remove_dir_all(dir);
    }
}
