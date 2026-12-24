//! Branch, tag and HEAD badges of a commit.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefKind {
    Head,
    Branch,
    Remote,
    Tag,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefBadge {
    pub kind: RefKind,
    pub name: String,
    /// True for the branch HEAD points at.
    pub current: bool,
}

fn classify(full: &str, current: bool) -> Option<RefBadge> {
    let badge = |kind, name: &str, current| {
        Some(RefBadge {
            kind,
            name: name.to_string(),
            current,
        })
    };
    if let Some(name) = full.strip_prefix("refs/heads/") {
        badge(RefKind::Branch, name, current)
    } else if let Some(name) = full.strip_prefix("refs/remotes/") {
        // origin/HEAD only says which remote branch is the default; it's noise in the graph.
        if name.ends_with("/HEAD") {
            None
        } else {
            badge(RefKind::Remote, name, false)
        }
    } else if let Some(name) = full.strip_prefix("refs/tags/") {
        badge(RefKind::Tag, name, false)
    } else if full == "HEAD" {
        badge(RefKind::Head, "HEAD", true)
    } else {
        badge(
            RefKind::Other,
            full.strip_prefix("refs/").unwrap_or(full),
            false,
        )
    }
}

/// Parses `%D` produced with `--decorate=full`.
pub fn parse(decoration: &str) -> Vec<RefBadge> {
    decoration
        .split(", ")
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .filter_map(|part| match part.strip_prefix("HEAD -> ") {
            Some(name) => classify(name, true),
            None => classify(part.strip_prefix("tag: ").unwrap_or(part), false),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_decorations() {
        let show = |decoration: &str| -> Vec<(RefKind, String, bool)> {
            parse(decoration)
                .into_iter()
                .map(|b| (b.kind, b.name, b.current))
                .collect()
        };
        assert!(show("").is_empty());
        assert_eq!(
            show(
                "HEAD -> refs/heads/main, tag: refs/tags/v1.0, refs/remotes/origin/main, \
                 refs/remotes/origin/HEAD, refs/heads/feature/login"
            ),
            [
                (RefKind::Branch, "main".into(), true),
                (RefKind::Tag, "v1.0".into(), false),
                (RefKind::Remote, "origin/main".into(), false),
                (RefKind::Branch, "feature/login".into(), false),
            ]
        );
        assert_eq!(
            show("HEAD, refs/stash"),
            [
                (RefKind::Head, "HEAD".into(), true),
                (RefKind::Other, "stash".into(), false)
            ]
        );
    }
}
