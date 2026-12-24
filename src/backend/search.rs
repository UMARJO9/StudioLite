//! Reads the project's files in search of text.

use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use regex::Regex;

use crate::backend::config::MAX_VIEW_BYTES;
use crate::backend::events::Channel;
use crate::text::search::{self, TextHit};

pub const MAX_HITS: usize = 2000;
/// Results are reported after each block, so that the first ones come soon and in order.
const BLOCK: usize = 1000;
const MAX_THREADS: usize = 8;

pub struct Part {
    pub hits: Vec<TextHit>,
    pub first: bool,
    pub last: bool,
    pub cut: bool,
}

/// The same text the viewer shows, or None if the file is not text.
fn read(path: &Path, buffer: &mut Vec<u8>) -> Option<()> {
    buffer.clear();
    // A pipe would never end, and opening one waits for whoever writes to it.
    if !std::fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let file = File::open(path).ok()?;
    file.take(MAX_VIEW_BYTES).read_to_end(buffer).ok()?;
    let binary = buffer.iter().take(8000).any(|b| *b == 0);
    (!binary).then_some(())
}

fn in_file(root: &Path, path: &str, pattern: &Regex, buffer: &mut Vec<u8>) -> Vec<TextHit> {
    if read(&root.join(path), buffer).is_none() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(buffer);
    if text.contains('\r') {
        // Lines have to be counted as in the viewer.
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        return search::lines(path, &text, pattern, MAX_HITS + 1);
    }
    search::lines(path, &text, pattern, MAX_HITS + 1)
}

pub fn run(
    root: &Path,
    files: &[String],
    query: &str,
    is_current: &(dyn Fn() -> bool + Sync),
    parts: &Channel<Part>,
) {
    let send = |hits, first, last, cut| {
        parts.send(Part {
            hits,
            first,
            last,
            cut,
        });
    };
    let Some(pattern) = search::pattern(query) else {
        return send(Vec::new(), true, true, false);
    };
    let mut files: Vec<&String> = files
        .iter()
        .filter(|f| !search::is_binary_name(f))
        .collect();
    files.sort_by_key(|file| search::kind_rank(file));
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get().min(MAX_THREADS));
    let mut count = 0;
    let mut first = true;
    for block in files.chunks(BLOCK) {
        let next = AtomicUsize::new(0);
        let found: Mutex<Vec<(usize, Vec<TextHit>)>> = Mutex::default();
        std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| {
                    let mut buffer = Vec::new();
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some(path) = block.get(index).filter(|_| is_current()) else {
                            return;
                        };
                        let hits = in_file(root, path, &pattern, &mut buffer);
                        if !hits.is_empty() {
                            found.lock().unwrap().push((index, hits));
                        }
                    }
                });
            }
        });
        if !is_current() {
            return;
        }
        let mut found = found.into_inner().unwrap();
        found.sort_unstable_by_key(|(index, _)| *index);
        let mut hits: Vec<TextHit> = found.into_iter().flat_map(|(_, hits)| hits).collect();
        let space = MAX_HITS - count;
        if hits.len() > space {
            hits.truncate(space);
            return send(hits, first, true, true);
        }
        count += hits.len();
        if !hits.is_empty() {
            send(hits, first, false, false);
            first = false;
        }
    }
    send(Vec::new(), first, true, false);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    fn search(root: &Path, files: &[String], query: &str) -> (Vec<TextHit>, bool, usize) {
        let parts: Arc<Mutex<Vec<Part>>> = Default::default();
        let sink = parts.clone();
        let channel = Channel::new(move |part| sink.lock().unwrap().push(part));
        run(root, files, query, &|| true, &channel);
        let parts = std::mem::take(&mut *parts.lock().unwrap());
        assert!(parts[0].first && parts[1..].iter().all(|p| !p.first));
        assert!(parts.last().unwrap().last);
        let (cut, count) = (parts.last().unwrap().cut, parts.len());
        (parts.into_iter().flat_map(|p| p.hits).collect(), cut, count)
    }

    #[test]
    fn reads_files_in_order() {
        let name = format!("studiolite-search-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("folder.kt")).unwrap();
        let mut files = vec!["folder.kt".to_string(), "gone.kt".into(), "z.md".into()];
        std::fs::write(root.join("z.md"), "x\rNeedle").unwrap();
        for i in 0..BLOCK + 5 {
            files.push(format!("{i:05}.kt"));
            std::fs::write(root.join(&files[i + 3]), "\n needle").unwrap();
        }
        files.push("binary.kt".into());
        std::fs::write(root.join("binary.kt"), "needle\0").unwrap();
        let (hits, cut, _) = search(&root, &files, "needle");
        assert_eq!((hits.len(), cut), (BLOCK + 6, false));
        assert!(hits.is_sorted_by_key(|hit| hit.path.clone()));
        assert_eq!(hits.last().unwrap().line, 1);
        assert_eq!(search(&root, &files, "nothing like that").0, []);

        std::fs::write(root.join("00000.kt"), "needle\n".repeat(MAX_HITS * 2)).unwrap();
        let (hits, cut, _) = search(&root, &files, "needle");
        assert_eq!((hits.len(), cut), (MAX_HITS, true));

        // Stopped by a newer search: nothing more is said.
        let told = Arc::new(AtomicBool::new(false));
        let sink = told.clone();
        let channel = Channel::new(move |_| sink.store(true, Ordering::Relaxed));
        run(&root, &files, "needle", &|| false, &channel);
        assert!(!told.load(Ordering::Relaxed));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    #[ignore = "measures a folder given in SEARCH_ROOT"]
    fn speed() {
        let root = std::env::var("SEARCH_ROOT").unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let files = runtime.block_on(crate::backend::fs::list_files(root.clone()));
        let files = files.unwrap();
        for query in ["zzqqxx", "MainActivity", "fn"] {
            let start = std::time::Instant::now();
            let names = search::names(&files, query, 200).1;
            let by_name = start.elapsed();
            let hits = search(Path::new(&root), &files, query).0.len();
            let all = start.elapsed();
            println!(
                "{} files, {query}: {names} {by_name:?}, {hits} {all:?}",
                files.len()
            );
        }
    }
}
