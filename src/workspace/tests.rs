use super::*;

#[test]
fn numbered_read_matches_opencode_offsets_and_trailing_newline() -> Result<()> {
    assert_eq!(
        numbered("a\nβ\n", 1, 1)?,
        "<file>\n00002| β\n\n(File has more lines. Use 'offset' parameter to read beyond line 2)\n</file>"
    );
    assert_eq!(
        numbered("a\nβ\n", 2, 1)?,
        "<file>\n00003| \n\n(End of file - total 3 lines)\n</file>"
    );
    assert!(numbered("abc", 0, 0).is_err());
    assert!(numbered("abc", usize::MAX, 1).is_err());
    assert!(numbered(&"猫".repeat(2200), 0, 2)?.contains("猫..."));
    Ok(())
}

#[test]
fn refuses_escapes_and_protected_files_on_all_paths() -> Result<()> {
    let project = tempfile::tempdir()?;
    let mut ws = Workspace::open(project.path())?;
    for name in [
        ".env",
        ".env.local",
        "test.env.development.local",
        ".ENV",
        "private.pem",
    ] {
        fs::write(project.path().join(name), "secret")?;
        assert!(ws.read(name, 0, 1).is_err());
        assert!(ws.change(name, None, "changed").is_err());
    }
    for name in [
        "../outside",
        "a/../../outside",
        "/etc/passwd",
        "C:/other",
        ".git/config",
        "file:stream",
    ] {
        assert!(ws.resolve(name).is_err(), "{name}");
    }
    for name in [".env.example", ".envrc", "environment.ts"] {
        fs::write(project.path().join(name), "public")?;
        assert!(ws.read(name, 0, 1)?.contains("public"));
    }
    assert_eq!(ws.search(".", "**/*", Some("secret"))?, "No files found");
    assert!(ws.search(".", "**/*", None)?.contains(".env.example"));
    Ok(())
}

#[test]
fn search_skips_ignored_files_and_handles_mixed_endings() -> Result<()> {
    let project = tempfile::tempdir()?;
    let ws = Workspace::open(project.path())?;
    fs::create_dir(ws.root.join("src"))?;
    fs::write(ws.root.join(".gitignore"), "ignore.rs\n")?;
    fs::write(ws.root.join("ignore.rs"), "target")?;
    fs::write(ws.root.join("src/test.rs"), "a\r\ntarget\nb\r\ntarget\r\n")?;
    assert_eq!(ws.search(".", "**/*.rs", None)?, "src/test.rs");
    assert_eq!(
        ws.search("src", "*.rs", Some("^target$"))?,
        "src/test.rs:2: target\nsrc/test.rs:4: target"
    );
    assert!(ws.search(".", "**", Some("[")).is_err());
    Ok(())
}

#[test]
fn edits_require_fresh_reads_and_unambiguous_targets() -> Result<()> {
    let project = tempfile::tempdir()?;
    let mut ws = Workspace::open(project.path())?;
    let file = ws.root.join("test");
    fs::write(&file, "one\r\ntwo\r\none\r\n")?;
    assert!(ws.change("test", None, "replacement").is_err());
    ws.read("test", 0, 10)?;
    assert!(ws.change("test", Some(("missing", true)), "new").is_err());
    assert!(ws.change("test", Some(("one", false)), "new").is_err());
    assert!(ws.change("test", Some(("one", true)), "one").is_err());
    let change = ws.change("test", Some(("one", true)), "hi")?;
    assert!(change.preview().contains("+hi"));
    ws.apply(change)?;
    assert_eq!(fs::read_to_string(&file)?, "hi\r\ntwo\r\nhi\r\n");
    let change = ws.change("test", Some(("hi\ntwo", false)), "three\nfour")?;
    fs::write(&file, "concurrent edit")?;
    assert!(ws.apply(change).is_err());
    assert_eq!(fs::read_to_string(&file)?, "concurrent edit");
    assert!(ws.change("test", None, "clobber").is_err());
    Ok(())
}

#[test]
fn overlapping_matches_are_ambiguous() -> Result<()> {
    let project = tempfile::tempdir()?;
    let mut ws = Workspace::open(project.path())?;
    fs::write(ws.root.join("x"), "aaa")?;
    ws.read("x", 0, 5)?;
    assert!(ws.change("x", Some(("aa", false)), "b").is_err());
    let change = ws.change("x", Some(("aa", true)), "b")?;
    ws.apply(change)?;
    assert_eq!(fs::read_to_string(ws.root.join("x"))?, "ba");
    Ok(())
}

#[test]
fn creates_nested_file_only_after_approval_and_does_not_clobber() -> Result<()> {
    let project = tempfile::tempdir()?;
    let mut ws = Workspace::open(project.path())?;
    let new = ws.change("src/main.rs", None, "fn main() {}")?;
    assert!(!ws.root.join("src").exists());
    ws.apply(new)?;
    assert_eq!(
        fs::read_to_string(ws.root.join("src/main.rs"))?,
        "fn main() {}"
    );
    let raced = ws.change("new", None, "after")?;
    fs::write(ws.root.join("new"), "before")?;
    assert!(ws.apply(raced).is_err());
    assert_eq!(fs::read_to_string(ws.root.join("new"))?, "before");
    Ok(())
}

#[cfg(unix)]
#[test]
fn links_do_not_escape_project_or_redirect_pending_write() -> Result<()> {
    use std::os::unix::fs::symlink;
    let project = tempfile::tempdir()?;
    let outside = tempfile::tempdir()?;
    let mut ws = Workspace::open(project.path())?;
    let new = ws.change("link/new", None, "hello")?;
    symlink(outside.path(), ws.root.join("link"))?;
    fs::write(outside.path().join("secret"), "secret")?;
    assert!(ws.apply(new).is_err());
    assert!(ws.read("link/secret", 0, 1).is_err());
    assert_eq!(ws.search(".", "**", Some("secret"))?, "No files found");
    Ok(())
}

#[test]
fn exact_edits_preserve_local_newlines_in_mixed_files() -> Result<()> {
    let project = tempfile::tempdir()?;
    let mut ws = Workspace::open(project.path())?;
    let path = ws.root.join("sample");
    fs::write(&path, "first\r\nsecond\nthird\n")?;
    ws.read("sample", 0, 10)?;
    let change = ws.change("sample", Some(("second\nthird", false)), "2\n3")?;
    ws.apply(change)?;
    assert_eq!(fs::read_to_string(&path)?, "first\r\n2\n3\n");
    let change = ws.change("sample", Some(("first\r\n2\n3", false)), "a\nb")?;
    ws.apply(change)?;
    assert_eq!(fs::read_to_string(&path)?, "a\r\nb\n");
    Ok(())
}

#[test]
fn scoped_search_inherits_ignores_and_negations() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let ws = Workspace::open(dir.path())?;
    fs::create_dir_all(ws.root.join("src/sub"))?;
    fs::write(ws.root.join(".gitignore"), "/src/sub/*.rs\n")?;
    fs::write(ws.root.join("src/.gitignore"), "!sub/keep.rs\n")?;
    for path in [
        "src/sub/keep.rs",
        "src/sub/generated.rs",
        "src/other.rs",
        "root.rs",
    ] {
        fs::write(ws.root.join(path), "marker")?;
    }
    assert_eq!(ws.search("src/sub", "*.rs", None)?, "src/sub/keep.rs");
    assert_eq!(
        ws.search("src/sub", "*.rs", Some("marker"))?,
        "src/sub/keep.rs:1: marker"
    );
    Ok(())
}

#[cfg(windows)]
#[test]
fn read_and_edit_use_the_same_windows_path_identity() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut ws = Workspace::open(tmp.path())?;
    fs::write(ws.root.join("FILE.txt"), "original")?;
    if !ws.root.join("file.txt").exists() {
        return Ok(()); // Case-sensitive volume.
    }
    ws.read("FILE.txt", 0, 1)?;
    let change = ws.change("file.txt", Some(("original", false)), "edited")?;
    ws.apply(change)?;
    assert_eq!(fs::read_to_string(ws.root.join("FILE.txt"))?, "edited");
    fs::write(ws.root.join("FILE.txt"), "external")?;
    assert!(ws.change("file.txt", None, "overwrite").is_err());
    Ok(())
}

#[test]
fn grep_shows_the_match_even_at_the_end_of_a_long_unicode_line() -> Result<()> {
    let project = tempfile::tempdir()?;
    let ws = Workspace::open(project.path())?;
    fs::write(
        ws.root.join("dist.js"),
        format!("{}needle", "猫".repeat(2400)),
    )?;
    let result = ws.search(".", "*.js", Some("needle"))?;
    assert!(result.starts_with("dist.js:1: …"));
    assert!(result.ends_with("needle"));
    assert!(result.len() < 2050);
    Ok(())
}

#[test]
fn path_globs_distinguish_direct_children_from_recursive_matches() -> Result<()> {
    let project = tempfile::tempdir()?;
    let ws = Workspace::open(project.path())?;
    fs::create_dir_all(ws.root.join("src/nested"))?;
    for file in ["src/parent.rs", "src/nested/child.rs"] {
        fs::write(ws.root.join(file), "marker")?;
    }
    assert_eq!(ws.search(".", "src/*.rs", None)?, "src/parent.rs");
    assert_eq!(
        ws.search(".", "src/*.rs", Some("marker"))?,
        "src/parent.rs:1: marker"
    );
    let recursive = ws.search(".", "src/**/*.rs", None)?;
    assert!(recursive.contains("src/nested/child.rs") && recursive.contains("src/parent.rs"));
    assert_eq!(ws.search(".", "*.rs", None)?, recursive);
    Ok(())
}
