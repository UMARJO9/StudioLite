use std::path::{Path, PathBuf};

use serde::Serialize;
use tokio::process::Command;

use crate::backend::config::{GIT_LOG_MAX_LIMIT, GIT_TIMEOUT};
use crate::backend::error::{AppError, AppResult};
use crate::backend::fs::{path_in_project, project_dir};
use crate::backend::paths;
use crate::backend::process::{command, run_capture};
use crate::text::git_changes::{self, ChangedFile};
use crate::text::git_patch::Patch;

fn git(project: &Path) -> Command {
    let mut cmd = command(paths::git());
    cmd.arg("-C").arg(project);
    // Background refreshes must not take index.lock away from a git the user runs by hand.
    cmd.env("GIT_OPTIONAL_LOCKS", "0");
    cmd.env("GIT_TERMINAL_PROMPT", "0");
    cmd
}

/// Runs git and returns stdout, or None when git exits with an error.
async fn try_git(project: &Path, args: &[&str]) -> AppResult<Result<Vec<u8>, String>> {
    let mut cmd = git(project);
    cmd.args(args);
    let out = run_capture(cmd, "git", GIT_TIMEOUT).await?;
    if out.status.success() {
        Ok(Ok(out.stdout))
    } else {
        Ok(Err(String::from_utf8_lossy(&out.stderr).trim().to_string()))
    }
}

async fn run_git(project: &Path, args: &[&str]) -> AppResult<Vec<u8>> {
    try_git(project, args).await?.map_err(AppError::Git)
}

/// Files below `project` that git tracks or would track, or None without git.
pub async fn known_files(project: &Path) -> Option<Vec<String>> {
    let args = [
        "ls-files",
        "-z",
        "--cached",
        "--others",
        "--exclude-standard",
    ];
    let stdout = try_git(project, &args).await.ok()?.ok()?;
    let text = String::from_utf8_lossy(&stdout);
    let files = text.split('\0').filter(|path| !path.is_empty());
    Some(files.map(String::from).collect())
}

/// Root of the repository containing `project`, or None if it is not inside one.
pub async fn toplevel(project: &Path) -> AppResult<Option<PathBuf>> {
    match try_git(project, &["rev-parse", "--show-toplevel"]).await? {
        Ok(stdout) => {
            let path = String::from_utf8_lossy(&stdout).trim().to_string();
            if path.is_empty() {
                return Ok(None);
            }
            let path = PathBuf::from(path);
            Ok(Some(dunce::canonicalize(&path).unwrap_or(path)))
        }
        Err(_) => Ok(None),
    }
}

async fn require_repo(project: &Path) -> AppResult<PathBuf> {
    toplevel(project).await?.ok_or(AppError::NotGitRepo)
}

/// Branch name, or a short hash when HEAD is detached. None for a repo without commits
/// in detached state (nothing sensible to show).
pub async fn git_branch(project: String) -> AppResult<Option<String>> {
    let project = project_dir(&project)?;
    require_repo(&project).await?;
    if let Ok(out) = try_git(&project, &["symbolic-ref", "--short", "-q", "HEAD"]).await? {
        let name = String::from_utf8_lossy(&out).trim().to_string();
        if !name.is_empty() {
            return Ok(Some(name));
        }
    }
    match try_git(&project, &["rev-parse", "--short", "HEAD"]).await? {
        Ok(out) => {
            let hash = String::from_utf8_lossy(&out).trim().to_string();
            Ok((!hash.is_empty()).then_some(hash))
        }
        Err(_) => Ok(None),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum GitStatusKind {
    Modified,
    Added,
    Untracked,
    Deleted,
    Conflict,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitFileStatus {
    /// Absolute path in the platform's native format.
    pub path: String,
    pub status: GitStatusKind,
    /// git reports a wholly untracked directory as a single entry.
    pub is_dir: bool,
}

fn classify(x: u8, y: u8) -> Option<GitStatusKind> {
    use GitStatusKind::*;
    Some(match (x, y) {
        (b'!', b'!') => return None,
        (b'?', b'?') => Untracked,
        (b'U', _) | (_, b'U') | (b'A', b'A') | (b'D', b'D') => Conflict,
        (b'A', _) => Added,
        (b'D', _) | (_, b'D') => Deleted,
        _ => Modified,
    })
}

/// Parses `git status --porcelain=v1 -z` into (repo-relative path, status).
fn parse_status(raw: &[u8]) -> Vec<(String, GitStatusKind)> {
    let mut result = Vec::new();
    let mut entries = raw.split(|b| *b == 0);
    while let Some(entry) = entries.next() {
        if entry.len() < 4 {
            continue;
        }
        let (x, y) = (entry[0], entry[1]);
        // A rename/copy is followed by one more NUL-terminated field: the original path.
        if matches!(x, b'R' | b'C') || matches!(y, b'R' | b'C') {
            entries.next();
        }
        if let Some(status) = classify(x, y) {
            let status = if matches!(x, b'R' | b'C') {
                GitStatusKind::Added
            } else {
                status
            };
            result.push((String::from_utf8_lossy(&entry[3..]).into_owned(), status));
        }
    }
    result
}

/// A new folder is one entry, unless `each_new` asks for every file in it.
pub async fn git_status(project: String, each_new: bool) -> AppResult<Vec<GitFileStatus>> {
    let project = project_dir(&project)?;
    let root = require_repo(&project).await?;
    let mut args = vec!["status", "--porcelain=v1", "-z"];
    if each_new {
        args.push("--untracked-files=all");
    }
    let raw = run_git(&project, &args).await?;
    Ok(parse_status(&raw)
        .into_iter()
        .map(|(rel, status)| {
            let mut abs = root.clone();
            for part in rel.split('/').filter(|p| !p.is_empty()) {
                abs.push(part);
            }
            GitFileStatus {
                path: abs.to_string_lossy().into_owned(),
                status,
                is_dir: rel.ends_with('/'),
            }
        })
        .collect())
}

#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Commit {
    pub hash: String,
    pub parents: Vec<String>,
    pub author: String,
    /// Author date, unix seconds.
    pub timestamp: i64,
    /// Raw `%D` with full ref names: `HEAD -> refs/heads/main, tag: refs/tags/v1`.
    pub refs: String,
    pub subject: String,
    pub body: String,
}

const LOG_FORMAT: &str = "--format=%H%x1f%P%x1f%an%x1f%at%x1f%D%x1f%s%x1f%b";

fn parse_log(raw: &str) -> Vec<Commit> {
    raw.split('\0')
        .filter_map(|record| {
            let record = record.trim_start_matches('\n');
            let mut fields = record.splitn(7, '\x1f');
            let hash = fields.next()?.to_string();
            if hash.is_empty() {
                return None;
            }
            let parents = fields
                .next()?
                .split_whitespace()
                .map(str::to_string)
                .collect();
            let author = fields.next()?.to_string();
            let timestamp = fields.next()?.trim().parse().unwrap_or(0);
            let refs = fields.next()?.to_string();
            let subject = fields.next()?.to_string();
            let body = fields.next().unwrap_or("").trim().to_string();
            Some(Commit {
                hash,
                parents,
                author,
                timestamp,
                refs,
                subject,
                body,
            })
        })
        .collect()
}

/// `branch` is a full name such as `refs/heads/main`; None for the history of all of them.
pub async fn git_log(
    project: String,
    branch: Option<String>,
    skip: u32,
    limit: u32,
) -> AppResult<Vec<Commit>> {
    let project = project_dir(&project)?;
    require_repo(&project).await?;
    let limit = limit.clamp(1, GIT_LOG_MAX_LIMIT);
    let skip_arg = format!("--skip={skip}");
    let limit_arg = format!("--max-count={limit}");
    let args = [
        "log",
        // Stashes are service commits ("WIP on", "index on"), not history. Must precede --all.
        "--exclude=refs/stash",
        branch.as_deref().unwrap_or("--all"),
        "--topo-order",
        "--decorate=full",
        // Or `log.showSignature` of the user would add lines of its own.
        "--no-show-signature",
        "-z",
        &skip_arg,
        &limit_arg,
        LOG_FORMAT,
        "--",
    ];
    match try_git(&project, &args).await? {
        Ok(stdout) => Ok(parse_log(&String::from_utf8_lossy(&stdout))),
        // A freshly initialised repository has nothing to show; that's not an error.
        Err(stderr) if stderr.contains("does not have any commits") => Ok(Vec::new()),
        Err(stderr) => Err(AppError::Git(stderr)),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Branch {
    /// `main`, `origin/main`
    pub name: String,
    /// `refs/heads/main`, `refs/remotes/origin/main`
    pub full: String,
    pub remote: bool,
    pub current: bool,
    /// Of the last commit, unix seconds.
    pub time: i64,
}

fn parse_branches(raw: &str) -> Vec<Branch> {
    let branch = |line: &str| {
        let mut fields = line.split('\x1f');
        let full = fields.next()?;
        let current = fields.next()? == "*";
        let time = fields.next()?.parse().unwrap_or(0);
        // origin/HEAD only says which branch is the default one.
        if !fields.next()?.is_empty() {
            return None;
        }
        let local = full.strip_prefix("refs/heads/");
        Some(Branch {
            name: local.or(full.strip_prefix("refs/remotes/"))?.into(),
            full: full.into(),
            remote: local.is_none(),
            current,
            time,
        })
    };
    raw.lines().filter_map(branch).collect()
}

/// Local branches and those of remote repositories as of the last fetch, the latest first.
pub async fn git_branches(project: String) -> AppResult<Vec<Branch>> {
    let project = project_dir(&project)?;
    let args = [
        "for-each-ref",
        "--sort=-committerdate",
        "--format=%(refname)%1f%(HEAD)%1f%(committerdate:unix)%1f%(symref)",
        "refs/heads",
        "refs/remotes",
    ];
    let raw = run_git(&project, &args).await?;
    Ok(parse_branches(&String::from_utf8_lossy(&raw)))
}

/// What was put aside with `git stash`, the latest first. The name of each (`stash@{0}`) is
/// where a commit has its branches, and the subject is what git says about it.
pub async fn git_stashes(project: String) -> AppResult<Vec<Commit>> {
    let project = project_dir(&project)?;
    require_repo(&project).await?;
    let format = "--format=%H%x1f%P%x1f%an%x1f%at%x1f%gd%x1f%gs%x1f%b";
    let raw = run_git(&project, &["stash", "list", "-z", format]).await?;
    Ok(parse_log(&String::from_utf8_lossy(&raw)))
}

/// Puts the changes of a stash back into the working files. The stash itself stays.
pub async fn git_stash_apply(project: String, hash: String) -> AppResult<()> {
    let project = project_dir(&project)?;
    is_hash(&hash)?;
    run_git(&project, &["stash", "apply", "--quiet", &hash]).await?;
    Ok(())
}

/// Removes a stash for good. Stashes are numbered anew whenever one is added or removed, so
/// the one to remove is found by its commit.
pub async fn git_stash_drop(project: String, hash: String) -> AppResult<()> {
    let project = project_dir(&project)?;
    is_hash(&hash)?;
    let raw = run_git(&project, &["stash", "list", "--format=%H"]).await?;
    let list = String::from_utf8_lossy(&raw);
    let place = list.lines().position(|line| line.trim() == hash);
    let place = place.ok_or_else(|| {
        AppError::Git(tr!("этого набора уже нет", "this stash is no longer there").into())
    })?;
    let name = format!("stash@{{{place}}}");
    run_git(&project, &["stash", "drop", "--quiet", &name]).await?;
    Ok(())
}

/// Only a commit's own name may get into these commands.
fn is_hash(text: &str) -> AppResult<()> {
    let valid = text.len() >= 7 && text.chars().all(|c| c.is_ascii_hexdigit());
    match valid {
        true => Ok(()),
        false => Err(AppError::InvalidArgument(trf!(
            "коммит «{text}»",
            "commit “{text}”"
        ))),
    }
}

/// What a commit has changed; a merge is compared with its first parent. `untracked` is the
/// commit in which a stash keeps the files git did not know, if it has one.
pub async fn git_changes(
    project: String,
    hash: String,
    parent: Option<String>,
    untracked: Option<String>,
) -> AppResult<Vec<ChangedFile>> {
    let project = project_dir(&project)?;
    let list = async |format: &str, hash: &str, parent: Option<&String>| {
        let mut args = vec!["diff-tree", "-r", "-z", "-M", "--no-commit-id", format];
        match parent {
            Some(parent) => args.push(parent),
            None => args.push("--root"),
        }
        args.extend([hash, "--"]);
        let raw = run_git(&project, &args).await?;
        AppResult::Ok(String::from_utf8_lossy(&raw).into_owned())
    };
    let parent = parent.as_ref();
    let (statuses, numbers) = tokio::try_join!(
        list("--name-status", &hash, parent),
        list("--numstat", &hash, parent)
    )?;
    let mut files = git_changes::parse(&statuses, &numbers);
    if let Some(untracked) = untracked {
        let (statuses, numbers) = tokio::try_join!(
            list("--name-status", &untracked, None),
            list("--numstat", &untracked, None)
        )?;
        let new = git_changes::parse(&statuses, &numbers).into_iter();
        files.extend(new.map(|file| ChangedFile {
            kind: GitStatusKind::Untracked,
            ..file
        }));
    }
    Ok(files)
}

/// What a commit has changed inside one of the files `git_changes` has listed.
pub async fn git_patch(
    project: String,
    hash: String,
    parent: Option<String>,
    file: ChangedFile,
) -> AppResult<Patch> {
    let project = project_dir(&project)?;
    // The project may be a folder of the repository, while the paths are from its root.
    let spec = |path: &String| format!(":(top,literal){path}");
    let path = spec(&file.path);
    let former = file.renamed_from.as_ref().map(spec);
    let mut args = vec![
        "diff-tree",
        "-r",
        "-p",
        "-M",
        "--no-commit-id",
        "--no-color",
    ];
    args.extend(["--no-ext-diff", "--no-textconv"]);
    args.push(parent.as_deref().unwrap_or("--root"));
    args.extend([hash.as_str(), "--", &path]);
    args.extend(former.as_deref());
    let raw = run_git(&project, &args).await?;
    let read = move || Patch::parse(&file.path, &String::from_utf8_lossy(&raw));
    tokio::task::spawn_blocking(read)
        .await
        .map_err(|e| AppError::Git(e.to_string()))
}

/// Who wrote each line of a file, as `git blame --porcelain` says it.
pub async fn git_blame(project: String, file: String) -> AppResult<String> {
    let file = path_in_project(&project, &file)?;
    let (Some(folder), Some(name)) = (file.parent(), file.file_name()) else {
        return Err(AppError::InvalidPath(file.to_string_lossy().into_owned()));
    };
    // From the file's own folder, since it may be in a submodule.
    let mut cmd = git(folder);
    cmd.args(["blame", "--porcelain", "--no-textconv", "--"]);
    cmd.arg(name);
    let out = run_capture(cmd, "git", GIT_TIMEOUT).await?;
    if !out.status.success() {
        let message = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(AppError::Git(message));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_handles_renames_and_untracked_dirs() {
        let raw = b" M app/a.kt\0?? new/\0R  b.kt\0old.kt\0UU c.kt\0 D d.kt\0A  e.kt\0!! ignored\0";
        let parsed = parse_status(raw);
        assert_eq!(
            parsed,
            vec![
                ("app/a.kt".to_string(), GitStatusKind::Modified),
                ("new/".to_string(), GitStatusKind::Untracked),
                ("b.kt".to_string(), GitStatusKind::Added),
                ("c.kt".to_string(), GitStatusKind::Conflict),
                ("d.kt".to_string(), GitStatusKind::Deleted),
                ("e.kt".to_string(), GitStatusKind::Added),
            ]
        );
    }

    #[tokio::test]
    async fn log_leaves_out_stashes() {
        let dir = std::env::temp_dir().join(format!("studiolite-stash-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let config = [
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ];
        let run = async |args: &[&str]| run_git(&dir, &[&config[..], args].concat()).await.unwrap();
        run(&["init", "-q"]).await;
        std::fs::write(dir.join("f"), "1").unwrap();
        run(&["add", "f"]).await;
        run(&["commit", "-q", "-m", "first"]).await;
        std::fs::write(dir.join("f"), "2").unwrap();
        run(&["stash", "-q"]).await;

        let log = git_log(dir.to_string_lossy().into_owned(), None, 0, 10)
            .await
            .unwrap();
        assert_eq!(
            log.iter().map(|c| c.subject.as_str()).collect::<Vec<_>>(),
            ["first"]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn log_parses_records() {
        let raw = "aaa\x1fbbb ccc\x1fAnn\x1f1700000000\x1fHEAD -> refs/heads/main\x1fMerge\x1fline1\nline2\n\0bbb\x1f\x1fBob\x1f1600000000\x1f\x1fInit\x1f\0";
        let commits = parse_log(raw);
        assert_eq!(commits.len(), 2);
        assert_eq!(commits[0].parents, vec!["bbb", "ccc"]);
        assert_eq!(commits[0].body, "line1\nline2");
        assert_eq!(commits[0].refs, "HEAD -> refs/heads/main");
        assert!(commits[1].parents.is_empty());
        assert_eq!(commits[1].subject, "Init");
    }

    #[tokio::test]
    async fn patches_of_all_kinds_of_commits() {
        let dir = std::env::temp_dir().join(format!("studiolite-patch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // The project is a folder of the repository; names have what git treats as patterns.
        let project = dir.join("app");
        std::fs::create_dir_all(&project).unwrap();
        let config = ["-c", "user.name=t", "-c", "user.email=t@t"];
        let sign = ["-c", "commit.gpgsign=false"];
        let run = async |args: &[&str]| {
            let args = [&config[..], &sign, args].concat();
            run_git(&dir, &args).await.unwrap()
        };
        let body = |last: &str| format!("{}{last}\n", "same\n".repeat(20));
        run(&["init", "-q", "-b", "main"]).await;
        std::fs::write(project.join("[a] я.kt"), body("old")).unwrap();
        std::fs::write(dir.join("root.txt"), "1\n").unwrap();
        run(&["add", "."]).await;
        run(&["commit", "-qm", "first"]).await;
        run(&["checkout", "-qb", "side"]).await;
        run(&["mv", "app/[a] я.kt", "app/b.kt"]).await;
        std::fs::write(project.join("b.kt"), body("new")).unwrap();
        std::fs::write(project.join("logo.png"), [0, 1, 2]).unwrap();
        run(&["add", "."]).await;
        run(&["commit", "-qm", "rename"]).await;
        run(&["checkout", "-q", "main"]).await;
        std::fs::write(dir.join("root.txt"), "2\n").unwrap();
        run(&["commit", "-qam", "root"]).await;
        run(&["merge", "-q", "--no-ff", "-m", "merge", "side"]).await;

        let path = project.to_string_lossy().into_owned();
        let log = git_log(path.clone(), None, 0, 10).await.unwrap();
        // File, rows without the untouched ones, whether it is binary.
        let read = async |subject: &str| {
            let commit = log.iter().find(|c| c.subject == subject).unwrap();
            let (hash, parent) = (commit.hash.clone(), commit.parents.first().cloned());
            let files = git_changes(path.clone(), hash.clone(), parent.clone(), None);
            let mut found = Vec::new();
            for file in files.await.unwrap() {
                let patch = git_patch(path.clone(), hash.clone(), parent.clone(), file.clone());
                let patch = patch.await.unwrap();
                let rows = patch
                    .rows
                    .iter()
                    .filter(|r| r.old.is_none() || r.new.is_none());
                let rows = rows.filter(|r| r.old.is_some() || r.new.is_some());
                found.push((file.path, rows.count(), patch.binary));
            }
            found
        };
        let file = |path: &str, rows, binary| (path.to_string(), rows, binary);
        let first = [file("app/[a] я.kt", 21, false), file("root.txt", 1, false)];
        assert_eq!(read("first").await, first);
        let side = [file("app/b.kt", 2, false), file("app/logo.png", 0, true)];
        assert_eq!(read("rename").await, side);
        assert_eq!(read("merge").await, side);
        assert_eq!(read("root").await, [file("root.txt", 2, false)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn lists_what_was_put_aside() {
        let dir = std::env::temp_dir().join(format!("studiolite-stashes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let config = ["-c", "user.name=Анна", "-c", "user.email=t@t"];
        let sign = ["-c", "commit.gpgsign=false"];
        let run = async |args: &[&str]| {
            let args = [&config[..], &sign, args].concat();
            run_git(&dir, &args).await.unwrap()
        };
        run(&["init", "-q", "-b", "main"]).await;
        // Git for Windows changes the ends of lines otherwise.
        run(&["config", "core.autocrlf", "false"]).await;
        std::fs::write(dir.join("a.kt"), "one\n").unwrap();
        run(&["add", "."]).await;
        run(&["commit", "-qm", "first"]).await;
        let path = dir.to_string_lossy().into_owned();
        assert!(git_stashes(path.clone()).await.unwrap().is_empty());

        std::fs::write(dir.join("a.kt"), "two\n").unwrap();
        run(&["stash", "push", "-q", "-m", "правка"]).await;
        std::fs::write(dir.join("a.kt"), "three\n").unwrap();
        std::fs::write(dir.join("new.kt"), "fresh\nlines\n").unwrap();
        run(&["stash", "push", "-q", "-u"]).await;

        let stashes = git_stashes(path.clone()).await.unwrap();
        let names: Vec<&str> = stashes.iter().map(|s| s.refs.as_str()).collect();
        assert_eq!(names, ["stash@{0}", "stash@{1}"]);
        assert!(
            stashes[1].subject.ends_with("правка"),
            "{}",
            stashes[1].subject
        );
        assert_eq!((stashes[0].parents.len(), stashes[1].parents.len()), (3, 2));
        assert_eq!(stashes[0].author, "Анна");

        let latest = &stashes[0];
        let (parent, untracked) = (latest.parents[0].clone(), latest.parents[2].clone());
        let files = git_changes(
            path.clone(),
            latest.hash.clone(),
            Some(parent),
            Some(untracked.clone()),
        );
        let files = files.await.unwrap();
        let short: Vec<_> = files
            .iter()
            .map(|f| (f.path.as_str(), f.kind, f.lines))
            .collect();
        assert_eq!(
            short,
            [
                ("a.kt", GitStatusKind::Modified, Some((1, 1))),
                ("new.kt", GitStatusKind::Untracked, Some((2, 0))),
            ]
        );
        let patch = git_patch(path.clone(), untracked, None, files[1].clone());
        let patch = patch.await.unwrap();
        let lines: Vec<&str> = patch.rows.iter().map(|row| row.text.as_str()).collect();
        assert_eq!(lines, ["fresh", "lines"]);

        // The older one is removed, though it is not the first in the list.
        let (latest, older) = (stashes[0].hash.clone(), stashes[1].hash.clone());
        git_stash_drop(path.clone(), older.clone()).await.unwrap();
        let left = git_stashes(path.clone()).await.unwrap();
        assert_eq!(left.iter().map(|s| &s.hash).collect::<Vec<_>>(), [&latest]);
        assert!(git_stash_drop(path.clone(), older).await.is_err());
        assert!(
            git_stash_drop(path.clone(), "stash@{0}; x".into())
                .await
                .is_err()
        );
        // Applying brings the files back and keeps the stash.
        git_stash_apply(path.clone(), latest).await.unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("a.kt")).unwrap(),
            "three\n"
        );
        assert!(dir.join("new.kt").is_file());
        assert_eq!(git_stashes(path.clone()).await.unwrap().len(), 1);
        // Once more it would write over what is there, which git refuses.
        let again = git_stashes(path.clone()).await.unwrap()[0].hash.clone();
        assert!(git_stash_apply(path, again).await.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
