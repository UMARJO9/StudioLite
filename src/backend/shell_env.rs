//! Environment of the user's login shell.
//!
//! A desktop app started from the Dock or an application menu does not get what `.zshrc` and
//! friends export: PATH additions, JAVA_HOME, signing passwords read by build scripts. Gradle
//! needs them to behave as it does in a terminal.

use std::ffi::OsString;

#[derive(Debug, Default)]
pub struct ShellEnv {
    /// The shell the variables came from; None when our own environment is used as is.
    pub shell: Option<String>,
    pub vars: Vec<(String, String)>,
}

impl ShellEnv {
    /// A variable as the child process will see it.
    pub fn var(&self, name: &str) -> Option<OsString> {
        self.vars
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.into())
            .or_else(|| std::env::var_os(name))
    }
}

/// Read once per app run, on first use: starting an interactive shell may take a second.
pub async fn get() -> &'static ShellEnv {
    ENV.get_or_init(load).await
}

static ENV: tokio::sync::OnceCell<ShellEnv> = tokio::sync::OnceCell::const_new();

/// A variable of the shell if it has been read already, or else of our own environment.
pub fn var(name: &str) -> Option<OsString> {
    match ENV.get() {
        Some(env) => env.var(name),
        None => std::env::var_os(name),
    }
}

#[cfg(windows)]
async fn load() -> ShellEnv {
    // Explorer already passes the user's variables on.
    ShellEnv::default()
}

#[cfg(unix)]
async fn load() -> ShellEnv {
    // Started from a terminal: the environment is already the shell's.
    if std::env::var_os("TERM").is_some_and(|v| !v.is_empty()) {
        return ShellEnv::default();
    }
    let default = if cfg!(target_os = "macos") {
        "/bin/zsh"
    } else {
        "/bin/bash"
    };
    let shell = std::env::var("SHELL")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default.into());
    match unix::read(&shell).await {
        Some(vars) => ShellEnv {
            shell: Some(shell),
            vars,
        },
        None => ShellEnv::default(),
    }
}

#[cfg(unix)]
mod unix {
    use std::path::Path;
    use std::time::Duration;

    use crate::backend::process::{command, run_capture};

    const TIMEOUT: Duration = Duration::from_secs(10);
    /// Separates the variables from whatever the startup files print.
    const MARK: &str = "__STUDIOLITE_ENV__";
    /// Belong to that shell session, not to the user's setup.
    const SKIP: &[&str] = &["_", "PWD", "OLDPWD", "SHLVL", "TERM"];

    pub async fn read(shell: &str) -> Option<Vec<(String, String)>> {
        let name = Path::new(shell).file_name()?.to_str()?;
        if !["sh", "bash", "zsh", "ksh", "fish"].contains(&name) {
            return None;
        }
        // Older macOS has no `env -0`; it then prints nothing to stdout and plain `env` follows.
        let script =
            format!("echo {MARK}; /usr/bin/env -0 2>/dev/null || /usr/bin/env; echo {MARK}");
        let mut cmd = command(shell);
        cmd.args(["-i", "-l", "-c", &script]);
        // Its own session: an interactive shell must not touch a terminal we may have.
        // SAFETY: setsid is async-signal-safe and touches nothing but the child itself.
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
        let output = run_capture(cmd, shell, TIMEOUT).await.ok()?;
        parse(&String::from_utf8_lossy(&output.stdout))
    }

    pub fn parse(output: &str) -> Option<Vec<(String, String)>> {
        let start = output.find(MARK)? + MARK.len();
        let end = output.rfind(MARK).filter(|end| *end > start)?;
        let body = output[start..end].trim_start_matches(['\r', '\n']);

        let entries: Vec<String> = if body.contains('\0') {
            body.split('\0').map(str::to_string).collect()
        } else {
            // One variable per line; other lines continue the previous value.
            let mut entries: Vec<String> = Vec::new();
            for line in body.lines() {
                match entries.last_mut() {
                    Some(last) if !starts_variable(line) => {
                        last.push('\n');
                        last.push_str(line);
                    }
                    _ => entries.push(line.to_string()),
                }
            }
            entries
        };
        let vars: Vec<(String, String)> = entries
            .iter()
            .filter_map(|entry| entry.split_once('='))
            .filter(|(key, _)| is_name(key) && !SKIP.contains(key))
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        (!vars.is_empty()).then_some(vars)
    }

    fn is_name(key: &str) -> bool {
        !key.is_empty()
            && !key.starts_with(|c: char| c.is_ascii_digit())
            && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    }

    fn starts_variable(line: &str) -> bool {
        line.split_once('=')
            .is_some_and(|(key, _)| is_name(key) || key.starts_with("BASH_FUNC_"))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn get<'a>(vars: &'a [(String, String)], name: &str) -> Option<&'a str> {
            vars.iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.as_str())
        }

        #[test]
        fn parses_both_output_formats() {
            let zero =
                format!("welcome!\n{MARK}\nA=1\0KEY=line1\nX=not a variable\0PWD=/tmp\0{MARK}\n");
            let vars = parse(&zero).unwrap();
            assert_eq!(get(&vars, "KEY"), Some("line1\nX=not a variable"));
            assert_eq!(get(&vars, "PWD"), None);

            let plain = format!(
                "{MARK}\nA=1\nKEY=line1\nline two\nBASH_FUNC_f%%=() {{ echo\n}}\nB=2\n{MARK}\n"
            );
            let vars = parse(&plain).unwrap();
            assert_eq!(get(&vars, "A"), Some("1"));
            assert_eq!(get(&vars, "KEY"), Some("line1\nline two"));
            assert_eq!(get(&vars, "B"), Some("2"));
            assert_eq!(vars.len(), 3);

            assert!(parse("no marks").is_none());
            assert!(parse(MARK).is_none());
        }

        #[tokio::test]
        async fn reads_what_the_shell_exports() {
            let vars = read("/bin/sh").await.unwrap();
            assert!(get(&vars, "PATH").is_some());
            assert!(
                read("/bin/echo").await.is_none(),
                "only known shells are run"
            );
        }
    }
}
