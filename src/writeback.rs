//! `[sources] tick_done`: the `- [ ]` a finished idea came from becomes `- [x]` in its note.
//!
//! The note may have changed since the night read it, so a box is ticked only on the line its own
//! task names, and only while that line still shares two words with the task's title or brief.

use std::collections::HashSet;
use std::io::{Error, ErrorKind, Write};
use std::path::Path;

use crate::events::Log;
use crate::ideas;
use crate::report::count;
use crate::sources::notes::is_markdown;
use crate::sources::{after_list_marker, blockquote};
use crate::tasks::{Status, Task};
use crate::util;

/// Ticks the boxes of the finished tasks and logs how many, in which notes, and what failed.
pub fn tick(tasks: &[Task], log: &Log) {
    let mut boxes = 0;
    let mut notes = Vec::new();
    for task in tasks.iter().filter(|t| t.status == Status::Done) {
        let words = &ideas::words(&task.title) | &ideas::words(&task.brief);
        for (note, line) in task.from.iter().filter_map(|from| note_line(from)) {
            match tick_line(&util::expand(note), line, &words) {
                Ok(false) => {}
                Ok(true) => {
                    boxes += 1;
                    if !notes.contains(&note) {
                        notes.push(note);
                    }
                }
                Err(err) => {
                    let msg = format!("could not tick {note}:{line}: {err}");
                    log.emit("fail", "", &task.slug, &msg);
                }
            }
        }
    }
    if boxes > 0 {
        let boxes = count(boxes, "box", "boxes");
        let msg = format!("ticked {boxes} in {}", notes.join(", "));
        log.emit("note", "", "", &msg);
    }
}

/// The Markdown note and the line in a location like `~/notes/ideas.md:3`.
fn note_line(location: &str) -> Option<(&str, usize)> {
    let (note, line) = location.rsplit_once(':')?;
    let line = line.parse().ok()?;
    is_markdown(Path::new(note)).then_some((note, line))
}

/// Ticks the box on `line` of `note`, and answers whether there was one to tick. The path is
/// resolved once, so the file that is replaced is the one that was read, and a link stays a link.
fn tick_line(note: &Path, line: usize, words: &HashSet<String>) -> std::io::Result<bool> {
    let note = match std::fs::canonicalize(note) {
        Err(gone) if gone.kind() == ErrorKind::NotFound => return Ok(false),
        note => note?,
    };
    let before = std::fs::read_to_string(&note)?;
    let Some(space) = open_box(&before, line, words) else {
        return Ok(false);
    };
    let mut after = before.clone();
    after.replace_range(space..=space, "x");
    replace(&note, &before, &after)?;
    Ok(true)
}

/// Where the space of the open `- [ ]` on `line` is, when its text shares two of `words`. The
/// marks in front of the box are read as the miner reads them.
fn open_box(text: &str, line: usize, words: &HashSet<String>) -> Option<usize> {
    let above = text.split_inclusive('\n').take(line.checked_sub(1)?);
    let start: usize = above.map(str::len).sum();
    let raw = text[start..].lines().next()?;
    let (_, quoted) = blockquote(raw.trim_start_matches('\u{feff}').trim_start());
    let item = after_list_marker(quoted)?;
    let idea = item
        .strip_prefix("[ ]")
        .filter(|idea| idea.starts_with([' ', '\t']))?;
    let shared = ideas::words(idea).intersection(words).count();
    (shared >= 2).then(|| start + raw.len() - item.len() + 1)
}

/// Puts `after` in the place of `note`, with its permissions, unless `note` no longer holds
/// `before`. The new text waits in a private file beside the note, which is gone on any failure.
fn replace(note: &Path, before: &str, after: &str) -> std::io::Result<()> {
    let permissions = std::fs::metadata(note)?.permissions();
    if permissions.readonly() {
        return Err(Error::other("the file is read-only"));
    }
    let mut next = tempfile::Builder::new()
        .prefix(".sleepytoken-")
        .tempfile_in(note.parent().unwrap_or(Path::new(".")))?;
    next.write_all(after.as_bytes())?;
    next.as_file().set_permissions(permissions)?;
    next.as_file().sync_all()?;
    if std::fs::read(note)? != before.as_bytes() {
        return Err(Error::other("the file changed in the meantime"));
    }
    next.persist(note)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn note(text: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ideas.md");
        std::fs::write(&path, text).unwrap();
        (dir, path)
    }

    fn done(title: &str, note: &Path, line: usize) -> Task {
        Task {
            brief: String::new(),
            from: vec![format!("{}:{line}", note.display())],
            status: Status::Done,
            ..crate::tasks::pinned(title, "", Path::new(""), &[])
        }
    }

    /// What the night logs when it ticks the boxes of `tasks`.
    fn logged(tasks: &[Task]) -> Vec<String> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.jsonl");
        tick(tasks, &Log::open(&path));
        crate::events::read(&path)
            .iter()
            .map(|e| format!("{}: {}", e.kind, e.msg))
            .collect()
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    #[test]
    fn only_the_box_on_the_named_line_is_ticked() {
        let (_dir, path) = note(
            "# Ideas\n- [ ] Write tests for the parser\n- [ ] Write more parser tests\n- [ ] Tidy the reset clock\n",
        );
        let mut by_brief = done("Night one", &path, 2);
        by_brief.brief = "The parser gets its tests.".into();
        let mut unfinished = done("Tidy the reset clock", &path, 4);
        unfinished.status = Status::Pending;
        assert_eq!(
            logged(&[by_brief, unfinished]),
            [format!("note: ticked 1 box in {}", path.display())]
        );
        assert_eq!(
            read(&path),
            "# Ideas\n- [x] Write tests for the parser\n- [ ] Write more parser tests\n- [ ] Tidy the reset clock\n"
        );
    }

    #[test]
    fn the_words_of_another_task_do_not_count() {
        let text = "- [ ] Fix the exporter crash\n";
        let (_dir, path) = note(text);
        let (_other_dir, other) = note("- [x] Fix the exporter crash\n");
        let parser = done("Write tests for the parser", &path, 1);
        let exporter = done("Fix the exporter crash", &other, 1);
        assert!(logged(&[parser, exporter]).is_empty());
        assert_eq!(read(&path), text);
    }

    #[test]
    fn a_line_that_moved_stays_open() {
        let text = "- [ ] Fix the parser crash\n- [ ] Write tests for the parser\n";
        let (_dir, path) = note(text);
        for line in [0, 1, 3, 9] {
            assert!(logged(&[done("Write tests for the parser", &path, line)]).is_empty());
        }
        assert_eq!(read(&path), text);
    }

    #[test]
    fn a_note_that_changed_in_between_stays_as_it_is() {
        let saved = "- [ ] Write tests\n- [ ] Added by an editor\n";
        let (dir, path) = note(saved);
        let err = replace(&path, "- [ ] Write tests\n", "- [x] Write tests\n").unwrap_err();
        assert_eq!(err.to_string(), "the file changed in the meantime");
        assert_eq!(read(&path), saved);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn line_endings_and_a_byte_order_mark_survive() {
        let (dir, path) =
            note("\u{feff}- [ ] Write tests for the parser\r\n\r\n- [ ] Fix the exporter crash");
        let tasks = [
            done("Write tests for the parser", &path, 1),
            done("Fix the exporter crash", &path, 3),
        ];
        assert_eq!(
            logged(&tasks),
            [format!("note: ticked 2 boxes in {}", path.display())]
        );
        assert_eq!(
            read(&path),
            "\u{feff}- [x] Write tests for the parser\r\n\r\n- [x] Fix the exporter crash"
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn permissions_and_a_link_survive() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, path) = note("- [ ] Write tests for the parser\n");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
        let link = dir.path().join("link.md");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        logged(&[done("Write tests for the parser", &link, 1)]);
        assert_eq!(read(&path), "- [x] Write tests for the parser\n");
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o640);
    }

    #[test]
    fn a_note_that_cannot_be_written_is_named_and_left_alone() {
        let text = "- [ ] Write tests for the parser\n";
        let (_dir, path) = note(text);
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&path, permissions).unwrap();
        let task = done("Write tests for the parser", &path, 1);
        let failed = format!("fail: could not tick {}:1: ", path.display());
        assert_eq!(logged(&[task]), [format!("{failed}the file is read-only")]);
        assert_eq!(read(&path), text);

        let (_dir, path) = note("");
        let latin = b"- [ ] Write tests for the caf\xe9 parser\n";
        std::fs::write(&path, latin).unwrap();
        let lines = logged(&[done("Write tests for the parser", &path, 1)]);
        assert!(lines[0].starts_with("fail: could not tick "), "{lines:?}");
        assert!(lines[0].contains("UTF-8"), "{lines:?}");
        assert_eq!(std::fs::read(&path).unwrap(), latin);
    }

    #[test]
    fn boxes_are_read_as_the_miner_reads_them() {
        let words = ideas::words("Tidy the reset clock");
        for line in [
            "- [ ] Tidy the reset clock",
            "  * [ ] TODO: tidy the reset clock",
            "1. [ ] Tidy the reset clock",
            "> - [ ] Tidy the reset clock",
            ">\t-   [ ]\tTidy the reset clock",
        ] {
            let space = open_box(line, 1, &words).unwrap_or_else(|| panic!("{line}"));
            assert_eq!(&line[space - 1..=space + 1], "[ ]", "{line}");
        }
        for line in [
            "- [x] Tidy the reset clock",
            "- [/] Tidy the reset clock",
            "- [ ](clock.md) Tidy the reset clock",
            "- Tidy the reset clock [ ]",
            "Tidy the reset clock",
        ] {
            assert_eq!(open_box(line, 1, &words), None, "{line}");
        }
    }

    #[test]
    fn only_a_line_in_a_markdown_file_is_ticked() {
        assert_eq!(
            note_line("~/notes/ideas.md:12"),
            Some(("~/notes/ideas.md", 12))
        );
        for other in [
            "~/org/ideas.org:12",
            "~/code/app/src/main.rs:12",
            "~/sleepytoken/2026-12-08/fix-it",
            "Apple Reminders: Shopping",
            "https://github.com/acme/web/issues/7",
        ] {
            assert_eq!(note_line(other), None, "{other}");
        }
    }
}
