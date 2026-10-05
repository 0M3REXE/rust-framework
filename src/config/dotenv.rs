//! `.env` files, read with dotenvy's grammar wherever Laravel Omega reads
//! one: when the application starts, and when `key:generate` rewrites it.

use std::io;
use std::path::Path;

/// The variables a `.env` file's contents set, in order, as dotenvy reads
/// them: quotes, `export` prefixes and a leading byte order mark included.
pub(crate) fn parse(contents: &str) -> Result<Vec<(String, String)>, dotenvy::Error> {
    // dotenvy only skips the byte order mark when loading, not when iterating.
    let contents = contents.strip_prefix('\u{feff}').unwrap_or(contents);

    dotenvy::from_read_iter(contents.as_bytes()).collect()
}

/// The value the contents give a variable: its first assignment, which is
/// the one dotenvy loads.
pub(crate) fn value<'a>(vars: &'a [(String, String)], key: &str) -> Option<&'a str> {
    vars.iter()
        .find_map(|(name, value)| (name == key).then_some(value.as_str()))
}

/// Whether a line, on its own, assigns the variable.
pub(crate) fn assigns(line: &str, key: &str) -> bool {
    matches!(parse(line).as_deref(), Ok([(name, _)]) if name == key)
}

/// Load a `.env` file into the process's environment, without replacing
/// variables that are already set. A missing file is fine.
///
/// The whole file is parsed before anything is loaded, so a file with a
/// mistake loads nothing, rather than the variables before the mistake.
pub(crate) fn load(path: &Path) -> Result<(), String> {
    let contents = match std::fs::read_to_string(path) {
        Ok(contents) => contents,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("`{}` can't be read: {error}", path.display())),
    };

    parse(&contents).map_err(|error| format!("`{}` is invalid: {error}", path.display()))?;

    let contents = contents.strip_prefix('\u{feff}').unwrap_or(&contents);
    dotenvy::from_read(contents.as_bytes()).map_err(|error| format!("`{}` is invalid: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_dotenvy_accepts() {
        let vars = parse("\u{feff}APP_NAME=Laravel\nexport APP_KEY=one\n  APP_KEY = two\n# APP_KEY=three\n").unwrap();

        assert_eq!(value(&vars, "APP_NAME"), Some("Laravel"));
        assert_eq!(value(&vars, "APP_KEY"), Some("one"));
    }

    #[test]
    fn lines_assign_variables_however_theyre_written() {
        for line in [
            "APP_KEY=",
            "export APP_KEY=base64:x",
            "APP_KEY = \"x\"",
            "\u{feff}APP_KEY=x",
        ] {
            assert!(assigns(line, "APP_KEY"), "{line}");
        }
        for line in ["# APP_KEY=x", "APP_KEYS=x", "APP_NAME=APP_KEY", ""] {
            assert!(!assigns(line, "APP_KEY"), "{line}");
        }
    }

    #[test]
    fn files_with_mistakes_load_nothing() {
        let path = std::env::temp_dir().join(format!("laravel-dotenv-{}", std::process::id()));
        std::fs::write(&path, "LARAVEL_DOTENV_TEST_NAME=Laravel\nAPP URL=http://example.com\n").unwrap();

        let loaded = load(&path);
        let _ = std::fs::remove_file(&path);

        assert!(loaded.unwrap_err().contains("is invalid"));
        assert!(std::env::var_os("LARAVEL_DOTENV_TEST_NAME").is_none());
    }

    #[test]
    fn missing_files_are_fine() {
        assert_eq!(load(Path::new("/nonexistent/.env")), Ok(()));
    }

    #[test]
    fn mistakes_are_errors() {
        assert!(parse("APP_NAME=Laravel\nAPP URL=http://example.com\nAPP_ENV=local\n").is_err());
    }
}
