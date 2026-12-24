//! Branch, file statuses and the commit graph.

use std::collections::HashSet;
use std::path::Path;

use super::Model;
use crate::backend::git::{self, Commit};
use crate::text::git_graph::{self, Layout};
use crate::text::git_refs::{self, RefBadge};
use crate::text::git_status::StatusIndex;

const PAGE: u32 = 300;

#[derive(Default)]
pub struct Git {
    pub branch: Option<String>,
    pub status: StatusIndex,
    pub commits: Vec<Commit>,
    /// Badges and graph rows, one per commit.
    pub refs: Vec<Vec<RefBadge>>,
    pub graph: Layout,
    pub has_more: bool,
    pub loading: bool,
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

    fn show(&mut self, commits: Vec<Commit>) {
        self.refs = commits.iter().map(|c| git_refs::parse(&c.refs)).collect();
        let links = commits
            .iter()
            .map(|c| (c.hash.as_str(), c.parents.as_slice()));
        self.graph = git_graph::layout(links);
        self.commits = commits;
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
        let work = async move {
            let (branch, status) =
                tokio::join!(git::git_branch(path.clone()), git::git_status(path));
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
                    model.git.status = status;
                }
                Err(e) => model.toasts.error("Git-статус", e),
            }
        });
    }

    /// Reloads as many commits as are currently shown (at least one page).
    pub fn refresh_git_log(&mut self) {
        self.load_log(0, PAGE.max(self.git.commits.len() as u32));
    }

    pub fn load_more_commits(&mut self) {
        if self.git.has_more {
            self.load_log(self.git.commits.len() as u32, PAGE);
        }
    }

    fn load_log(&mut self, skip: u32, limit: u32) {
        let Some(path) = self.repository().filter(|_| !self.git.loading) else {
            return;
        };
        let generation = self.git.generation;
        self.git.loading = true;
        self.jobs
            .spawn(git::git_log(path, skip, limit), move |model, result| {
                if model.git.generation != generation {
                    return;
                }
                model.git.loading = false;
                match result {
                    Ok(page) => {
                        model.git.has_more = page.len() == limit as usize;
                        let mut commits = Vec::new();
                        if skip > 0 {
                            commits = std::mem::take(&mut model.git.commits);
                        }
                        // Refs may have moved between requests; never show the same commit twice.
                        let known: HashSet<String> =
                            commits.iter().map(|c| c.hash.clone()).collect();
                        commits.extend(page.into_iter().filter(|c| !known.contains(&c.hash)));
                        model.git.show(commits);
                    }
                    Err(e) => model.toasts.error("Git-граф", e),
                }
            });
    }
}
