//! Checks on the source itself, for mistakes the compiler and Windows let by.
use regex::Regex;

/// `TempDir::new().unwrap().path()` deletes the folder as soon as the
/// statement ends, so whatever kept the path works in a folder that is gone.
/// Windows forgives it while a file inside is open; Linux does not.
fn dropped_temp_dirs(source: &str) -> Vec<usize> {
    let pattern = Regex::new(
        r"(?x)
        (?: \bTempDir\s*::\s*new(?:_in)? | \btempdir(?:_in)? ) \s* \( [^;{}]*? \) \s*
        (?: \.\s*(?:unwrap|expect)\s*\( [^;{}]*? \) | \? ) \s*
        \.\s*path\s*\(",
    )
    .unwrap();
    pattern
        .find_iter(source)
        .map(|found| source[..found.start()].matches('\n').count() + 1)
        .collect()
}

#[test]
fn no_test_uses_a_temp_folder_that_is_already_deleted() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut scanned = 0;
    let mut found = Vec::new();
    for folder in ["src", "tests"] {
        for entry in walkdir::WalkDir::new(root.join(folder)) {
            let entry = entry.unwrap();
            let path = entry.path();
            if path.extension().is_none_or(|ext| ext != "rs") || path.ends_with("hygiene.rs") {
                continue;
            }
            scanned += 1;
            let source = std::fs::read_to_string(path).unwrap();
            found.extend(dropped_temp_dirs(&source).into_iter().map(|line| format!("{}:{line}", path.display())));
        }
    }
    assert!(scanned > 20, "only {scanned} files scanned: did the folders move?");
    assert!(
        found.is_empty(),
        "keep the TempDir in a variable that outlives its path (let dir = TempDir::new().unwrap();):\n{}",
        found.join("\n")
    );
}

#[test]
fn the_temp_folder_check_knows_bad_from_good() {
    for bad in [
        "let s = make_state(TempDir::new().unwrap().path());",
        "let p = TempDir::new()\n    .unwrap()\n    .path()\n    .to_path_buf();",
        "let p = tempfile::tempdir()?.path().join(\"x\");",
        "let p = tempfile::TempDir::new_in(root).expect(\"dir\").path().to_owned();",
    ] {
        assert_eq!(dropped_temp_dirs(bad).len(), 1, "{bad}");
    }
    for good in [
        "let dir = TempDir::new().unwrap();\nlet s = make_state(dir.path());",
        "let a = (TempDir::new().unwrap(), 1); a.0.path();",
    ] {
        assert!(dropped_temp_dirs(good).is_empty(), "{good}");
    }
}

/// By default a gateway uses the platform's key store, so on Windows a test
/// that saves a pasted key would leave it in the user's Credential Manager.
/// Every function that starts one must therefore choose its `secret_store`.
fn gateways_on_the_real_key_store(source: &str) -> Vec<usize> {
    source
        .match_indices("AppState::new(")
        .filter(|(at, _)| {
            let function = &source[source[..*at].rfind("fn ").unwrap_or(0)..*at];
            !function.contains(".secret_store = ") || function.contains("platform_default")
        })
        .map(|(at, _)| source[..at].matches('\n').count() + 1)
        .collect()
}

#[test]
fn the_key_store_check_knows_bad_from_good() {
    for bad in [
        "fn a() { let s = AppState::new(Settings::from_env()); }",
        "fn a() { AppState::new(Settings { ..Settings::from_env() }); }",
        "fn a() { s.secret_store = SecretBackend::platform_default(); AppState::new(s); }",
        "fn a() { s.secret_store = SecretBackend::Memory; AppState::new(s); } fn b() { AppState::new(t); }",
    ] {
        assert_eq!(gateways_on_the_real_key_store(bad).len(), 1, "{bad}");
    }
    let good = "fn a() { s.secret_store = SecretBackend::Memory; AppState::new(s); }";
    assert!(gateways_on_the_real_key_store(good).is_empty());
}

#[test]
fn no_test_gateway_uses_the_real_key_store_by_accident() {
    let tests = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut found = Vec::new();
    let mut gateways = 0;
    for entry in std::fs::read_dir(tests).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|ext| ext != "rs") || path.ends_with("hygiene.rs") {
            continue;
        }
        let source = std::fs::read_to_string(&path).unwrap();
        gateways += source.matches("AppState::new(").count();
        found.extend(gateways_on_the_real_key_store(&source).into_iter().map(|line| format!("{}:{line}", path.display())));
    }
    assert!(gateways > 5, "only {gateways} test gateways found: did AppState::new get renamed?");
    assert!(
        found.is_empty(),
        "set `settings.secret_store = SecretBackend::Memory;` before AppState::new:\n{}",
        found.join("\n")
    );
}
