//! Branch, file statuses and the commit graph.

use std::collections::HashSet;
use std::path::{MAIN_SEPARATOR_STR, Path};

use super::Model;
use super::viewer::Tab;
use crate::backend::fs::FileEntry;
use crate::backend::git::{self, Branch, Commit, GitStatusKind};
use crate::text::git_changes::{self, ChangedFile, Row};
use crate::text::git_graph::{self, Layout};
use crate::text::git_patch::Patch;
use crate::text::git_refs::{self, RefBadge};
use crate::text::git_status::StatusIndex;

const PAGE: u32 = 300;
/// Stands in the place of a branch for what was put aside with `git stash`.
pub const STASHES: &str = "stash@";

/// Commits as they are shown: a page or several.
#[derive(Default)]
pub struct Log {
    pub commits: Vec<Commit>,
    /// Badges and graph rows, one per commit.
    pub refs: Vec<Vec<RefBadge>>,
    pub graph: Layout,
    pub has_more: bool,
    pub loading: bool,
    pub error: Option<String>,
}

impl Log {
    /// `flat` is for commits that are a list and not a history.
    fn show(&mut self, commits: Vec<Commit>, flat: bool) {
        self.refs = commits.iter().map(|c| git_refs::parse(&c.refs)).collect();
        let links = commits.iter().map(|c| {
            let parents: &[String] = if flat { &[] } else { &c.parents };
            (c.hash.as_str(), parents)
        });
        self.graph = git_graph::layout(links);
        self.commits = commits;
    }
}

pub enum Changes {
    Loading,
    Ready(Vec<ChangedFile>, Vec<Row>),
    Failed(String),
}

/// A file of the chosen commit whose changes are shown.
pub struct OpenChange {
    pub file: ChangedFile,
    /// None while it is being read.
    pub patch: Option<Result<Patch, String>>,
}

/// The tab with the graph.
#[derive(Default)]
pub struct History {
    pub open: bool,
    /// Full name of the only branch to show.
    pub branch: Option<String>,
    /// Commits of that branch.
    log: Log,
    /// Hash of the chosen commit and what it has changed.
    pub selected: Option<(String, Changes)>,
    pub change: Option<OpenChange>,
    /// A stash is being applied or removed.
    pub acting: bool,
}

#[derive(Default)]
pub struct Git {
    pub branch: Option<String>,
    pub branches: Vec<Branch>,
    pub status: StatusIndex,
    /// `status` has been read.
    pub status_known: bool,
    /// Commits of all branches.
    pub log: Log,
    pub history: History,
    /// Changes on reset, so that answers about the previous project are ignored.
    generation: u64,
}

impl Git {
    pub(super) fn reset(&mut self) {
        *self = Self {
            generation: self.generation + 1,
            ..Default::default()
        };
    }

    /// The tab lists what was put aside with `git stash`.
    pub fn shows_stashes(&self) -> bool {
        self.history.branch.as_deref() == Some(STASHES)
    }

    /// The commits in the tab.
    pub fn history_log(&self) -> &Log {
        match self.history.branch {
            Some(_) => &self.history.log,
            None => &self.log,
        }
    }

    fn log_of(&mut self, branch: &Option<String>) -> Option<&mut Log> {
        match branch {
            None => Some(&mut self.log),
            // Another branch may have been chosen since.
            Some(_) if self.history.branch == *branch => Some(&mut self.history.log),
            Some(_) => None,
        }
    }

    /// The chosen commit with its badges.
    pub fn selected_commit(&self) -> Option<(&Commit, &[RefBadge])> {
        let (hash, _) = self.history.selected.as_ref()?;
        let log = self.history_log();
        let index = log.commits.iter().position(|commit| commit.hash == *hash)?;
        Some((&log.commits[index], &log.refs[index]))
    }
}

impl Model {
    /// The open project if it is in a git repository.
    pub(super) fn repository(&self) -> Option<String> {
        self.project
            .info
            .as_ref()
            .filter(|info| info.is_git_repo)
            .map(|info| info.path.clone())
    }

    pub fn refresh_git_status(&mut self) {
        let Some(path) = self.repository() else {
            return;
        };
        let info = self.project.info.as_ref();
        let root = info
            .and_then(|info| info.git_root.clone())
            .unwrap_or_else(|| path.clone());
        let generation = self.git.generation;
        let each_new = self.shows_only_changed();
        let work = async move {
            let (branch, status) = tokio::join!(
                git::git_branch(path.clone()),
                git::git_status(path, each_new)
            );
            Ok::<_, crate::backend::error::AppError>((
                branch?,
                StatusIndex::new(status?, Path::new(&root)),
            ))
        };
        self.jobs.spawn(work, move |model, result| {
            if model.git.generation != generation {
                return;
            }
            match result {
                Ok((branch, status)) => {
                    model.git.branch = branch;
                    // The tree has been switched meanwhile, and files of new folders are missing.
                    if model.shows_only_changed() && !each_new {
                        return model.refresh_git_status();
                    }
                    model.git.status = status;
                    model.git.status_known = true;
                    model.rebuild_tree();
                }
                Err(e) => model.toasts.error(tr!("Git-статус", "Git status"), e),
            }
        });
    }

    /// Reloads as many commits as are currently shown (at least one page).
    pub fn refresh_git_log(&mut self) {
        self.load_branches();
        let count = |log: &Log| PAGE.max(log.commits.len() as u32);
        self.load_log(None, 0, count(&self.git.log));
        if let Some(branch) = self.git.history.branch.clone() {
            self.load_log(Some(branch), 0, count(&self.git.history.log));
        }
    }

    pub fn load_more_history(&mut self) {
        self.load_more(self.git.history.branch.clone());
    }

    fn load_more(&mut self, branch: Option<String>) {
        if let Some(log) = self.git.log_of(&branch).filter(|log| log.has_more) {
            let skip = log.commits.len() as u32;
            self.load_log(branch, skip, PAGE);
        }
    }

    fn load_log(&mut self, branch: Option<String>, skip: u32, limit: u32) {
        let Some(path) = self.repository() else {
            return;
        };
        let Some(log) = self.git.log_of(&branch).filter(|log| !log.loading) else {
            return;
        };
        log.loading = true;
        let generation = self.git.generation;
        let stashes = branch.as_deref() == Some(STASHES);
        let asked = branch.clone();
        let work = async move {
            match stashes {
                true => git::git_stashes(path).await,
                false => git::git_log(path, asked, skip, limit).await,
            }
        };
        self.jobs.spawn(work, move |model, result| {
            if model.git.generation != generation {
                return;
            }
            let Some(log) = model.git.log_of(&branch) else {
                return;
            };
            log.loading = false;
            log.error = None;
            match result {
                Ok(page) => {
                    log.has_more = !stashes && page.len() == limit as usize;
                    let mut commits = Vec::new();
                    if skip > 0 {
                        commits = std::mem::take(&mut log.commits);
                    }
                    // Refs may have moved between requests; never show the same commit twice.
                    let known: HashSet<String> = commits.iter().map(|c| c.hash.clone()).collect();
                    commits.extend(page.into_iter().filter(|c| !known.contains(&c.hash)));
                    log.show(commits, stashes);
                }
                // The branch may be gone, which the tab says itself.
                Err(e) if branch.is_some() => log.error = Some(e.to_string()),
                Err(e) => model.toasts.error(tr!("Git-граф", "Git graph"), e),
            }
        });
    }

    pub fn load_branches(&mut self) {
        let Some(path) = self.repository() else {
            return;
        };
        let generation = self.git.generation;
        self.jobs
            .spawn(git::git_branches(path), move |model, result| {
                if model.git.generation != generation {
                    return;
                }
                let Ok(branches) = result else {
                    return; // the graph reports the same trouble
                };
                let gone =
                    |shown: &String| shown != STASHES && !branches.iter().any(|b| b.full == *shown);
                let gone = model.git.history.branch.as_ref().is_some_and(gone);
                model.git.branches = branches;
                if gone {
                    model.show_branch(None);
                }
            });
    }

    // --- the tab with the graph ---------------------------------------------------------------

    pub fn open_history(&mut self) {
        if self.repository().is_some() {
            self.git.history.open = true;
            self.viewer.active = Tab::History;
        }
    }

    pub fn close_history(&mut self) {
        self.git.history = History::default();
    }

    /// Shows one branch in the tab, by its full name, or all of them.
    pub fn show_branch(&mut self, branch: Option<String>) {
        if self.git.history.branch == branch {
            return;
        }
        self.git.history = History {
            open: self.git.history.open,
            branch: branch.clone(),
            ..Default::default()
        };
        if branch.is_some() {
            self.load_log(branch, 0, PAGE);
        }
    }

    /// Chooses a commit in the tab and finds out what it has changed.
    pub fn select_commit(&mut self, hash: Option<&str>) {
        self.git.history.selected = None;
        self.git.history.change = None;
        let (Some(hash), Some(path)) = (hash, self.repository()) else {
            return;
        };
        let log = self.git.history_log();
        let Some(commit) = log.commits.iter().find(|commit| commit.hash == hash) else {
            return;
        };
        let parent = commit.parents.first().cloned();
        // A stash keeps the files git did not know in a commit of their own.
        let untracked = commit.parents.get(2).filter(|_| self.git.shows_stashes());
        let untracked = untracked.cloned();
        let hash = hash.to_string();
        self.git.history.selected = Some((hash.clone(), Changes::Loading));
        let work = git::git_changes(path, hash.clone(), parent, untracked);
        self.jobs.spawn(work, move |model, result| {
            // The hash says it all, even if the project is another one by now.
            if let Some((selected, changes)) = &mut model.git.history.selected
                && *selected == hash
            {
                *changes = match result {
                    Ok(files) => {
                        let rows = git_changes::tree(&files);
                        Changes::Ready(files, rows)
                    }
                    Err(e) => Changes::Failed(e.to_string()),
                };
            }
        });
    }

    /// Puts the changes of a stash back into the working files, or removes the stash for good.
    pub fn act_on_stash(&mut self, hash: &str, remove: bool) {
        let Some(path) = self.repository().filter(|_| !self.git.history.acting) else {
            return;
        };
        self.git.history.acting = true;
        let generation = self.git.generation;
        let hash = hash.to_string();
        let work = async move {
            match remove {
                true => git::git_stash_drop(path, hash).await,
                false => git::git_stash_apply(path, hash).await,
            }
        };
        self.jobs.spawn(work, move |model, result| {
            if model.git.generation != generation {
                return;
            }
            model.git.history.acting = false;
            match (result, remove) {
                (Ok(()), true) => {
                    model.select_commit(None);
                    model
                        .toasts
                        .success(tr!("Набор удалён", "Stash deleted").to_string());
                }
                (Ok(()), false) => {
                    let text = tr!(
                        "Изменения применены к рабочим файлам. Набор остался в списке",
                        "The changes were applied to the working files. The stash is still \
                         in the list"
                    );
                    model.toasts.success(text.to_string());
                }
                (Err(e), true) => model
                    .toasts
                    .error(tr!("Удаление набора", "Deleting the stash"), e),
                (Err(e), false) => model
                    .toasts
                    .error(tr!("Применение набора", "Applying the stash"), e),
            }
            // The files and the list are other than they were.
            model.refresh_project_data();
        });
    }

    /// Shows what the chosen commit has changed in one of its files, or the commits again.
    pub fn show_change(&mut self, path: Option<&str>) {
        self.git.history.change = None;
        let (Some(path), Some(project)) = (path, self.repository()) else {
            return;
        };
        let Some((hash, Changes::Ready(files, _))) = &self.git.history.selected else {
            return;
        };
        let Some(file) = files.iter().find(|file| file.path == path).cloned() else {
            return;
        };
        let hash = hash.clone();
        let commit = self.git.selected_commit();
        let parent = commit.and_then(|(commit, _)| commit.parents.first().cloned());
        self.git.history.change = Some(OpenChange {
            file: file.clone(),
            patch: None,
        });
        let path = file.path.clone();
        let commit = self.git.selected_commit();
        let aside = commit.and_then(|(commit, _)| commit.parents.get(2).cloned());
        let work = match (file.kind, aside) {
            // The whole file is new, and it is in the commit of such files.
            (GitStatusKind::Untracked, Some(aside)) if self.git.shows_stashes() => {
                git::git_patch(project, aside, None, file)
            }
            _ => git::git_patch(project, hash.clone(), parent, file),
        };
        self.jobs.spawn(work, move |model, result| {
            let history = &mut model.git.history;
            if let (Some((selected, _)), Some(change)) = (&history.selected, &mut history.change)
                && *selected == hash
                && change.file.path == path
            {
                change.patch = Some(result.map_err(|e| e.to_string()));
            }
        });
    }

    /// Opens a file of a commit as it is now, if it is still there.
    pub fn open_changed_file(&mut self, path: &str) {
        let info = self.project.info.as_ref();
        let Some(root) = info.and_then(|info| info.git_root.as_ref()) else {
            return;
        };
        let full = Path::new(root).join(path.replace('/', MAIN_SEPARATOR_STR));
        let inside = self.project.path().is_some_and(|dir| full.starts_with(dir));
        if !inside || !full.is_file() {
            let text = tr!(
                "Этого файла сейчас нет в проекте",
                "This file is not in the project now"
            );
            self.toasts.warning(text.to_string());
            return;
        }
        let entry = FileEntry {
            name: path.rsplit('/').next().unwrap_or(path).into(),
            path: full.to_string_lossy().into_owned(),
            is_dir: false,
        };
        self.open_file(&entry, false);
    }
}
