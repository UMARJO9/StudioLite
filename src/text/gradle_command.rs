//! What the user types to run any Gradle task.

/// The arguments of a typed command, or None if a quote is not closed. Copied from a
/// terminal, it may begin with `./gradlew`.
pub fn arguments(command: &str) -> Option<Vec<String>> {
    let mut arguments = Vec::new();
    let mut current: Option<String> = None;
    let mut quote = None;
    for c in command.chars() {
        match quote {
            Some(open) if c == open => quote = None,
            Some(_) => current.get_or_insert_default().push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                // An empty pair of quotes is an argument too.
                current.get_or_insert_default();
            }
            None if c.is_whitespace() => arguments.extend(current.take()),
            None => current.get_or_insert_default().push(c),
        }
    }
    if quote.is_some() {
        return None;
    }
    arguments.extend(current);
    let program = |first: &String| {
        let name = first.rsplit(['/', '\\']).next();
        matches!(name, Some("gradlew" | "gradlew.bat" | "gradle"))
    };
    if arguments.first().is_some_and(program) {
        arguments.remove(0);
    }
    Some(arguments)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_a_command() {
        let split = |command| arguments(command).map(|found| found.join("|"));
        assert_eq!(split("  lint   --info "), Some("lint|--info".into()));
        assert_eq!(split("./gradlew :app:lint"), Some(":app:lint".into()));
        assert_eq!(split(r".\gradlew.bat lint"), Some("lint".into()));
        assert_eq!(
            split(r#"test --tests "shop.Cart adds" -Pa='b c' """#),
            Some("test|--tests|shop.Cart adds|-Pa=b c|".into())
        );
        assert_eq!(split("gradlew"), Some("".into()));
        assert_eq!(arguments(" "), Some(vec![]));
        assert_eq!(arguments("lint \"x"), None);
    }
}
