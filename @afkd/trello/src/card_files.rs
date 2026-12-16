//! A card's description and comments as files of their own: the two files a read of one card
//! and a claim write, so neither has to ride a reply line, whatever its length.
//!
//! They live at `<state_dir>/cards/<card id>/`, outside any run's scratch directory, and each
//! read rewrites them. They stay after the run, so a slot that runs later can still read them.

use std::path::Path;

use crate::attachment::write_atomic;
use crate::board::Comment;
use crate::card::sanitize;
use crate::handles::CardFields;
use crate::wire::WireComment;

/// The file holding the card's description, byte for byte.
pub(crate) const DESCRIPTION_FILE: &str = "description.md";

/// The file holding the card's comments, oldest first, as a JSON array.
pub(crate) const COMMENTS_FILE: &str = "comments.json";

/// The closing section of a brief that sits beside the two card files in the task folder.
pub(crate) const BRIEF_NOTE: &str = "\n\n## The card's description and comments\n\nThe card's whole description is in [description.md](<description.md>), and every comment on it, as JSON, in [comments.json](<comments.json>), beside this brief.\n";

/// Write the card `card_id`'s description (`fields.description`) and `comments` to the two
/// files under `<state_dir>/cards/<card id>/`, each through a temp file, and set
/// `fields.description_file` and `fields.comments_file` to their paths. The comments are
/// sorted oldest first, by when they were posted and then by id, whatever order they came in.
///
/// # Errors
///
/// The sentence `cannot write <path>: <reason>` naming the folder or file that failed.
pub(crate) fn write(
    state_dir: &Path,
    card_id: &str,
    fields: &mut CardFields,
    comments: &[Comment],
) -> Result<(), String> {
    let dir = state_dir.join("cards").join(sanitize(card_id));
    std::fs::create_dir_all(&dir).map_err(|e| failure(&dir, &e))?;
    let description = dir.join(DESCRIPTION_FILE);
    write_atomic(&description, fields.description.as_bytes())
        .map_err(|e| failure(&description, &e))?;
    let comments_path = dir.join(COMMENTS_FILE);
    write_atomic(&comments_path, &comments_json(comments)?)
        .map_err(|e| failure(&comments_path, &e))?;
    fields.description_file = Some(description.to_string_lossy().into_owned());
    fields.comments_file = Some(comments_path.to_string_lossy().into_owned());
    Ok(())
}

/// `comments`, oldest first, as the JSON array of [`WireComment`]s `comments.json` holds.
fn comments_json(comments: &[Comment]) -> Result<Vec<u8>, String> {
    let mut sorted: Vec<&Comment> = comments.iter().collect();
    sorted.sort_by(|a, b| (a.posted_at, &a.id).cmp(&(b.posted_at, &b.id)));
    let wire: Vec<WireComment> = sorted.into_iter().map(WireComment::from).collect();
    serde_json::to_vec_pretty(&wire).map_err(|e| format!("cannot encode the comments: {e}"))
}

/// The sentence for the write of `path` failing with `error`.
fn failure(path: &Path, error: &std::io::Error) -> String {
    format!("cannot write {}: {error}", path.display())
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use serde_json::Value;

    use super::*;
    use crate::common::TempDir;

    fn comment(id: &str, text: &str, secs: u64) -> Comment {
        let at = UNIX_EPOCH + Duration::from_secs(secs);
        Comment {
            id: id.into(),
            text: text.into(),
            author: "5f4d1c2b9a0000000000aa01".into(),
            author_name: "Álvaro Pérez".into(),
            posted_at: at,
            renewed_at: at,
        }
    }

    fn fields(description: &str) -> CardFields {
        CardFields {
            number: 1,
            name: "Fix".into(),
            url: String::new(),
            description_file: None,
            comments_file: None,
            description: description.into(),
            board: "BID".into(),
            list: "Doing".into(),
            labels: Vec::new(),
            members: Vec::new(),
            due: None,
            due_complete: false,
            archived: false,
            created_at: 0,
            last_activity_at: 0,
        }
    }

    /// A write puts the description byte for byte and the comments oldest first, in
    /// `<state_dir>/cards/<card id>/`, and tells the fields where.
    #[test]
    fn a_write_puts_the_description_whole_and_the_comments_oldest_first() {
        let dir = TempDir::new("card-files");
        let description = "## 背景\r\n\r\n  trailing  \n\n\n";
        let mut card = fields(description);
        let comments = [
            comment("c3", "newest 🚨", 30),
            comment("c2", "same moment, later id", 10),
            comment("c1", "same moment", 10),
        ];
        write(dir.path(), "card1", &mut card, &comments).expect("written");
        let folder = dir.path().join("cards/card1");
        assert_eq!(
            card.description_file.as_deref(),
            folder.join("description.md").to_str()
        );
        assert_eq!(
            card.comments_file.as_deref(),
            folder.join("comments.json").to_str()
        );
        assert_eq!(
            std::fs::read_to_string(folder.join("description.md")).unwrap(),
            description
        );
        let written: Value =
            serde_json::from_slice(&std::fs::read(folder.join("comments.json")).unwrap()).unwrap();
        let ids: Vec<&str> = written
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["c1", "c2", "c3"]);
        assert_eq!(
            written[2],
            serde_json::json!({
                "id": "c3",
                "author": "5f4d1c2b9a0000000000aa01",
                "author_name": "Álvaro Pérez",
                "body": "newest 🚨",
                "at": "1970-01-01T00:00:30Z",
            })
        );
    }

    /// A second write of the same card gives the same bytes, and leaves no temp file.
    #[test]
    fn a_second_write_gives_identical_bytes() {
        let dir = TempDir::new("card-files-again");
        let comments = [comment("c2", "b", 20), comment("c1", "a", 10)];
        let folder = dir.path().join("cards/card1");
        let mut card = fields("body");
        write(dir.path(), "card1", &mut card, &comments).expect("written");
        let first = (
            std::fs::read(folder.join("description.md")).unwrap(),
            std::fs::read(folder.join("comments.json")).unwrap(),
        );
        write(dir.path(), "card1", &mut card, &comments).expect("written again");
        let second = (
            std::fs::read(folder.join("description.md")).unwrap(),
            std::fs::read(folder.join("comments.json")).unwrap(),
        );
        assert_eq!(first, second);
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 2);
    }

    /// A card id that is no safe folder name is folded the way a scratch name is.
    #[test]
    fn an_unsafe_card_id_is_folded_into_its_folder_name() {
        let dir = TempDir::new("card-files-unsafe");
        let mut card = fields("");
        write(dir.path(), "a/../b", &mut card, &[]).expect("written");
        assert!(dir.path().join("cards/a----b/description.md").is_file());
    }

    /// A `state_dir` that is a plain file cannot hold the folder: the error names the path.
    #[test]
    fn a_state_dir_that_is_a_file_is_an_error_naming_the_path() {
        let dir = TempDir::new("card-files-plain");
        let plain = dir.path().join("state");
        std::fs::write(&plain, "x").unwrap();
        let mut card = fields("body");
        let error = write(&plain, "card1", &mut card, &[]).expect_err("cannot write");
        assert!(
            error.starts_with(&format!(
                "cannot write {}",
                plain.join("cards/card1").display()
            )),
            "{error}"
        );
        assert_eq!((card.description_file, card.comments_file), (None, None));
    }
}
