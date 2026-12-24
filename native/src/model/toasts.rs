//! Short messages in the corner of the window.

use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Success,
    Warning,
    Error,
}

pub struct Toast {
    pub kind: ToastKind,
    pub text: String,
    pub expires: Instant,
}

const MAX_VISIBLE: usize = 5;

#[derive(Default)]
pub struct Toasts {
    pub items: Vec<Toast>,
}

impl Toasts {
    fn push(&mut self, kind: ToastKind, text: String) {
        // The same failure repeated on every window focus should not stack up.
        if self.items.iter().any(|t| t.kind == kind && t.text == text) {
            return;
        }
        let seconds = match kind {
            ToastKind::Info | ToastKind::Success => 4,
            ToastKind::Warning => 7,
            ToastKind::Error => 9,
        };
        let expires = Instant::now() + Duration::from_secs(seconds);
        self.items.push(Toast {
            kind,
            text,
            expires,
        });
        if self.items.len() > MAX_VISIBLE {
            self.items.remove(0);
        }
    }

    pub fn info(&mut self, text: impl Into<String>) {
        self.push(ToastKind::Info, text.into());
    }

    pub fn success(&mut self, text: impl Into<String>) {
        self.push(ToastKind::Success, text.into());
    }

    pub fn warning(&mut self, text: impl Into<String>) {
        self.push(ToastKind::Warning, text.into());
    }

    pub fn error(&mut self, what: &str, error: impl std::fmt::Display) {
        eprintln!("{what}: {error}");
        self.push(ToastKind::Error, format!("{what}: {error}"));
    }

    pub fn expire(&mut self, now: Instant) {
        self.items.retain(|toast| toast.expires > now);
    }

    pub fn next_expiry(&self) -> Option<Instant> {
        self.items.iter().map(|toast| toast.expires).min()
    }
}
