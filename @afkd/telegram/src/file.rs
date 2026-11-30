//! The files a message carries, downloaded for its run: each is written under a folder of
//! the plugin's own, which outlives the child, and afkd copies it into the run's `task/`
//! folder byte for byte on every attempt.
//!
//! A file that is not downloaded — one over Telegram's 20 MB, one Telegram will not hand
//! over — is said and left out, and the brief keeps its file id, which `fetch_file` takes.
//! None of it ever stops a message being handed over.

use std::io::{self, Write as _};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use crate::botapi::{BotApi, TgMessage, FETCH_CAP};
use crate::common::Diag;
use crate::message::{files_of, FileRef};

/// One file of a message, downloaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FetchedFile {
    /// The file id `fetch_file` takes.
    pub(crate) id: String,
    /// The name it has in the folder and in `task/`.
    pub(crate) name: String,
    /// Where it was written.
    pub(crate) path: PathBuf,
}

/// `text` as a part of a file name: every byte but `A-Z a-z 0-9 _ -` written `%XX`, so no
/// key can name another path or hide a file.
pub(crate) fn file_safe(text: &str) -> String {
    let mut safe = String::with_capacity(text.len());
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b == b'_' || b == b'-' {
            safe.push(char::from(b));
        } else {
            safe.push_str(&format!("%{b:02X}"));
        }
    }
    safe
}

/// Where the files the unit under `key` is handed over with are downloaded:
/// `<state_dir>/task-files/` and the key written as one file name ([`file_safe`]). Afkd
/// copies them in from there on each attempt, so they stay until the unit is finished or
/// released, and a child restarted in between finds the folder by the key alone.
pub(crate) fn task_files_dir(state_dir: &Path, key: &str) -> PathBuf {
    state_dir.join("task-files").join(file_safe(key))
}

/// Write `bytes` to `dest` whole: to a temp file beside it, `.<name>.afkd-telegram-<pid>`,
/// made with `mode` (less the umask), then renamed onto it. A reader sees the old file or
/// the new one and never half of either. The temp file goes when the write fails.
///
/// # Errors
///
/// Returns the I/O error of the first step that failed: a `dest` that names no file, a
/// directory that is not there or cannot be written, or a rename onto a directory.
pub(crate) fn write_whole(dest: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
    let Some(name) = dest.file_name() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the path names no file",
        ));
    };
    let temp = dest.with_file_name(format!(
        ".{}.afkd-telegram-{}",
        name.to_string_lossy(),
        std::process::id()
    ));
    // A temp file a crashed write of this pid left behind would keep its own mode.
    let _ = std::fs::remove_file(&temp);
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(&temp)
        .and_then(|mut file| file.write_all(bytes))
        .and_then(|()| std::fs::rename(&temp, dest));
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    written
}

/// The longest file name [`task_file_name`] gives, in bytes, before a duplicate's suffix:
/// well under the 255 a file system takes, with the temp name a write adds.
const MAX_NAME_BYTES: usize = 100;

/// The longest extension [`task_file_name`] keeps when it cuts a name, in bytes.
const MAX_EXTENSION_BYTES: usize = 16;

/// The name `file` is downloaded under: the `file_name` Telegram gave it, or one by its
/// kind — `photo.jpg`, `video.mp4`, `audio.mp3`, `voice.ogg`, `document` — with `/`, `\`,
/// `<`, `>`, every control character and a leading `.` written `_`, so it is one plain file
/// that links safely as `<name>`. It is cut at a char boundary, keeping an extension, and is
/// never `README.md` in any case, the one file afkd frames. A name in `taken` (compared
/// without case) gets `-2`, `-3` before its extension, the first free.
pub(crate) fn task_file_name(file: &FileRef, taken: &[String]) -> String {
    let given = file.name.as_deref().map(str::trim).unwrap_or_default();
    let named = if given.is_empty() {
        match file.kind {
            "photo" => "photo.jpg",
            "video" => "video.mp4",
            "audio" => "audio.mp3",
            "voice" => "voice.ogg",
            _ => "document",
        }
    } else {
        given
    };
    let mut name: String = named
        .chars()
        .map(|c| match c {
            '/' | '\\' | '<' | '>' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    if name.starts_with('.') {
        name.replace_range(..1, "_");
    }
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if extension.len() <= MAX_EXTENSION_BYTES => {
            (stem.to_string(), format!(".{extension}"))
        }
        _ => (name, String::new()),
    };
    let mut cap = MAX_NAME_BYTES
        .saturating_sub(extension.len())
        .min(stem.len());
    while !stem.is_char_boundary(cap) {
        cap -= 1;
    }
    let stem = &stem[..cap];
    let is_taken = |candidate: &str| {
        candidate.eq_ignore_ascii_case("README.md")
            || taken.iter().any(|t| t.eq_ignore_ascii_case(candidate))
    };
    let mut candidate = format!("{stem}{extension}");
    let mut n = 1;
    while is_taken(&candidate) {
        n += 1;
        candidate = format!("{stem}-{n}{extension}");
    }
    candidate
}

/// Download every file `message` carries into a fresh `dir`, under the deadline the api is
/// set to, and return what landed. Whatever a crashed child left in `dir` is not this
/// message's, so it is cleared first. A file over [`FETCH_CAP`], one Telegram will not hand
/// over and one that cannot be written is said — with the message, the file id and why —
/// and left out: the brief keeps its file id, which `fetch_file` takes. A failure never
/// stops the message being handed over.
pub(crate) fn fetch_files(
    api: &dyn BotApi,
    message: &TgMessage,
    dir: &Path,
    diag: &dyn Diag,
) -> Vec<FetchedFile> {
    let _ = std::fs::remove_dir_all(dir);
    let files = files_of(message);
    if files.is_empty() {
        return Vec::new();
    }
    let said = |file: &FileRef, why: &dyn std::fmt::Display| {
        diag.err(&format_args!(
            "message {} in chat {}: the {} {} is not downloaded, and stays a file id in the \
             brief for fetch_file — {why}",
            message.message_id, message.chat.id, file.kind, file.id
        ));
    };
    if let Err(e) = std::fs::create_dir_all(dir) {
        diag.err(&format_args!(
            "message {} in chat {}: no file it carries is downloaded, {} cannot be made — {e}",
            message.message_id,
            message.chat.id,
            dir.display()
        ));
        return Vec::new();
    }
    let mut fetched: Vec<FetchedFile> = Vec::new();
    for file in files {
        if let Some(size) = file.size.filter(|size| *size > FETCH_CAP) {
            said(
                &file,
                &format_args!("it is {size} bytes, over the {FETCH_CAP} Telegram hands a bot"),
            );
            continue;
        }
        let names: Vec<String> = fetched.iter().map(|f| f.name.clone()).collect();
        let name = task_file_name(&file, &names);
        let path = dir.join(&name);
        let written = api
            .get_file(&file.id)
            .map_err(|e| e.to_string())
            .and_then(|info| {
                info.file_path
                    .ok_or_else(|| "Telegram gave no path to fetch the file from".to_string())
            })
            .and_then(|remote| api.download(&remote, FETCH_CAP).map_err(|e| e.to_string()))
            .and_then(|bytes| {
                write_whole(&path, &bytes, 0o600)
                    .map_err(|e| format!("{} cannot be written: {e}", path.display()))
            });
        match written {
            Ok(()) => fetched.push(FetchedFile {
                id: file.id,
                name,
                path,
            }),
            Err(e) => said(&file, &e),
        }
    }
    fetched
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(kind: &'static str, name: Option<&str>) -> FileRef {
        FileRef {
            kind,
            id: "id".into(),
            name: name.map(str::to_string),
            size: None,
            dims: None,
        }
    }

    #[test]
    fn a_key_is_one_safe_file_name() {
        assert_eq!(file_safe("telegram:-100/4711"), "telegram%3A-100%2F4711");
        assert_eq!(file_safe("a_b-C9"), "a_b-C9");
        assert_eq!(file_safe("../x"), "%2E%2E%2Fx");
        assert_eq!(file_safe("é"), "%C3%A9");
    }

    #[test]
    fn the_folder_sits_under_the_state_dir_by_key() {
        assert_eq!(
            task_files_dir(Path::new("/s"), "telegram:-1/2"),
            Path::new("/s/task-files/telegram%3A-1%2F2")
        );
    }

    #[test]
    fn a_name_is_the_one_telegram_gave_else_one_by_kind() {
        assert_eq!(
            task_file_name(&file("document", Some("report.pdf")), &[]),
            "report.pdf"
        );
        for (kind, name) in [
            ("photo", "photo.jpg"),
            ("video", "video.mp4"),
            ("audio", "audio.mp3"),
            ("voice", "voice.ogg"),
            ("document", "document"),
        ] {
            assert_eq!(task_file_name(&file(kind, None), &[]), name, "{kind}");
        }
        assert_eq!(
            task_file_name(&file("document", Some("  ")), &[]),
            "document"
        );
    }

    #[test]
    fn a_name_is_one_plain_file_that_links_safely() {
        assert_eq!(
            task_file_name(&file("document", Some("a/b\\c<d>e\nf.txt")), &[]),
            "a_b_c_d_e_f.txt"
        );
        assert_eq!(task_file_name(&file("document", Some(".env")), &[]), "_env");
        assert_eq!(
            task_file_name(&file("document", Some("../../x")), &[]),
            "_._.._x"
        );
    }

    #[test]
    fn a_name_is_never_readme_and_a_repeat_is_numbered() {
        assert_eq!(
            task_file_name(&file("document", Some("README.md")), &[]),
            "README-2.md"
        );
        assert_eq!(
            task_file_name(&file("document", Some("readme.MD")), &[]),
            "readme-2.MD"
        );
        let taken = vec!["photo.jpg".to_string(), "PHOTO-2.jpg".to_string()];
        assert_eq!(task_file_name(&file("photo", None), &taken), "photo-3.jpg");
        assert_eq!(
            task_file_name(&file("document", Some("a.pdf")), &["b".into()]),
            "a.pdf"
        );
    }

    #[test]
    fn a_long_name_is_cut_at_a_char_boundary_keeping_its_extension() {
        let name = format!("{}.pdf", "監".repeat(100));
        let cut = task_file_name(&file("document", Some(&name)), &[]);
        assert!(cut.ends_with(".pdf"), "{cut}");
        assert!(cut.len() <= MAX_NAME_BYTES, "{}", cut.len());
        assert!(cut.starts_with('監'));
    }
}
