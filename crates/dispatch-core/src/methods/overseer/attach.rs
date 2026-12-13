//! Files a person attaches to what they say to the Overseer: checking them
//! (how many, how large, what a phone may send), saving them under the
//! conversation's folder, and how the agent is told of them. Images it can
//! see go to it as images too (see `Spec::images`).

use std::path::{Path, PathBuf};

use base64::Engine;
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The most files one `overseer.say` attaches.
pub const MAX_FILES: usize = 10;
/// The largest one file may be, decoded: 10 MB.
pub const MAX_BYTES: usize = 10 * 1024 * 1024;
/// The longest a stored file name is, in characters.
const MAX_NAME: usize = 100;
/// The image types both agents take as images; any other is a file.
const IMAGES: &[&str] = &["image/png", "image/jpeg", "image/gif", "image/webp"];

/// One file as a client sends it.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct FileIn {
    /// Its name, such as `screenshot.png`. Only its last part is kept.
    pub name: String,
    /// Its media type, such as `image/png`.
    pub mime: String,
    /// Its bytes, in standard base64. At most 10 MB decoded.
    pub data_base64: String,
}

/// A file attached to a line, as the transcript shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    /// Its name as stored (made safe for a file name).
    pub name: String,
    pub mime: String,
    /// Its size in bytes.
    pub size: u64,
    /// Where the core saved it.
    pub path: String,
}

/// An image the agent is given as an image, not only by its path.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Image {
    pub mime: String,
    pub path: String,
}

/// A file that passed [`check`], ready to save.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    pub name: String,
    pub mime: String,
    pub bytes: Vec<u8>,
}

/// Whether the agent takes a file of this type as an image.
pub fn is_image(mime: &str) -> bool {
    IMAGES.contains(&mime)
}

/// A name safe to save under: its last path part, without control
/// characters, cut to [`MAX_NAME`]; `file` when nothing is left.
pub fn safe_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or("");
    let clean: String = last
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME)
        .collect();
    let clean = clean.trim().trim_start_matches('.').trim().to_owned();
    if clean.is_empty() {
        "file".into()
    } else {
        clean
    }
}

/// A media type written plainly: `type/subtype`, nothing else.
fn plain_mime(mime: &str) -> bool {
    let ok = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
    };
    mime.len() <= 100 && mime.split_once('/').is_some_and(|(t, s)| ok(t) && ok(s))
}

/// Refuse more than [`MAX_FILES`], one over [`MAX_BYTES`], data that is not
/// base64, or (from a phone, `images_only`) anything but an image.
pub fn check(files: &[FileIn], images_only: bool) -> Result<Vec<Checked>, RpcError> {
    if files.len() > MAX_FILES {
        return Err(RpcError::invalid_params(format!(
            "attach at most {MAX_FILES} files at once, not {}",
            files.len()
        )));
    }
    // Base64 is 4 characters for each 3 bytes; anything longer is too
    // large before it is decoded.
    let most_encoded = MAX_BYTES.div_ceil(3) * 4;
    let mut out = Vec::with_capacity(files.len());
    for f in files {
        let name = safe_name(&f.name);
        let mime = f.mime.trim().to_ascii_lowercase();
        if !plain_mime(&mime) {
            return Err(RpcError::invalid_params(format!(
                "{name}: `mime` is a media type such as `image/png`"
            )));
        }
        if images_only && !mime.starts_with("image/") {
            return Err(RpcError::invalid_params(format!(
                "{name}: a phone attaches images only, not {mime}"
            )));
        }
        let too_large = || {
            RpcError::invalid_params(format!(
                "{name} is larger than {} MB",
                MAX_BYTES / (1024 * 1024)
            ))
        };
        let data = f.data_base64.trim();
        if data.len() > most_encoded {
            return Err(too_large());
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|e| RpcError::invalid_params(format!("{name}: not base64 ({e})")))?;
        if bytes.len() > MAX_BYTES {
            return Err(too_large());
        }
        out.push(Checked { name, mime, bytes });
    }
    Ok(out)
}

/// The folder a conversation's attachments are saved under.
pub fn folder(dir: &Path, conversation: &str) -> PathBuf {
    dir.join("conversations").join(conversation).join("files")
}

/// The name for the `i`th of `taken`: as it is, or with ` (2)`, ` (3)`...
/// before its extension when an earlier one has it.
fn unique(name: &str, taken: &[String]) -> String {
    if !taken.iter().any(|t| t == name) {
        return name.to_owned();
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem, format!(".{ext}")),
        _ => (name, String::new()),
    };
    // One of these is free: `taken` holds fewer names than it tries.
    (2..=taken.len() + 2)
        .map(|k| format!("{stem} ({k}){ext}"))
        .find(|n| !taken.iter().any(|t| t == n))
        .unwrap_or_default()
}

/// Save one message's files in a new folder of their own under the
/// conversation's, each under its own name.
pub fn save(
    dir: &Path,
    conversation: &str,
    files: Vec<Checked>,
) -> Result<Vec<Attachment>, RpcError> {
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let into =
        folder(dir, conversation).join(format!("{}-{}", kernel::now_ms(), kernel::random_hex(3)));
    let failed = |e: std::io::Error| RpcError::internal(format!("save an attachment: {e}"));
    std::fs::create_dir_all(&into).map_err(failed)?;
    let mut taken = Vec::new();
    let mut out = Vec::new();
    for f in files {
        let name = unique(&f.name, &taken);
        let path = into.join(&name);
        if let Err(e) = std::fs::write(&path, &f.bytes) {
            let _ = std::fs::remove_dir_all(&into);
            return Err(failed(e));
        }
        taken.push(name.clone());
        out.push(Attachment {
            name,
            mime: f.mime,
            size: f.bytes.len() as u64,
            path: path.to_string_lossy().into_owned(),
        });
    }
    Ok(out)
}

/// Remove the files [`save`] saved for a line that was then not added.
pub fn forget(files: &[Attachment]) {
    if let Some(into) = files.first().and_then(|a| Path::new(&a.path).parent()) {
        let _ = std::fs::remove_dir_all(into);
    }
}

/// A size as a person reads it.
fn size(bytes: u64) -> String {
    #[allow(clippy::cast_precision_loss)]
    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < 1024.0 * 1024.0 {
        format!("{:.1} KB", b / 1024.0)
    } else {
        format!("{:.1} MB", b / (1024.0 * 1024.0))
    }
}

/// What the agent reads of a line's attachments: each by name, type, size
/// and path, which `Read` opens. Images it is also shown.
pub fn mention(files: &[Attachment]) -> String {
    files
        .iter()
        .map(|a| {
            let shown = if is_image(&a.mime) {
                ", shown to you"
            } else {
                ""
            };
            format!(
                "[Your person attached {} ({}, {}{shown}): {}]",
                a.name,
                a.mime,
                size(a.size),
                a.path
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The attachments the agent is shown as images.
pub fn images<'a>(files: impl IntoIterator<Item = &'a Attachment>) -> Vec<Image> {
    files
        .into_iter()
        .filter(|a| is_image(&a.mime))
        .map(|a| Image {
            mime: a.mime.clone(),
            path: a.path.clone(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, mime: &str, bytes: &[u8]) -> FileIn {
        FileIn {
            name: name.into(),
            mime: mime.into(),
            data_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
        }
    }

    #[test]
    fn at_most_ten_files_of_at_most_ten_megabytes_each() {
        let ten: Vec<FileIn> = (0..MAX_FILES)
            .map(|i| file(&format!("{i}.txt"), "text/plain", b"x"))
            .collect();
        assert_eq!(check(&ten, false).unwrap().len(), MAX_FILES);
        let mut eleven = ten.clone();
        eleven.push(file("10.txt", "text/plain", b"x"));
        let err = check(&eleven, false).unwrap_err();
        assert!(err.message.contains("at most 10"), "{}", err.message);

        let full = vec![0_u8; MAX_BYTES];
        assert_eq!(
            check(&[file("big.bin", "application/octet-stream", &full)], false).unwrap()[0]
                .bytes
                .len(),
            MAX_BYTES
        );
        let over = vec![0_u8; MAX_BYTES + 1];
        let err = check(&[file("big.bin", "application/octet-stream", &over)], false).unwrap_err();
        assert!(err.message.contains("larger than 10 MB"), "{}", err.message);
    }

    #[test]
    fn data_must_be_base64_and_the_type_a_plain_media_type() {
        let mut bad = file("a.png", "image/png", b"x");
        bad.data_base64 = "not base64!".into();
        assert!(check(&[bad], false).is_err());
        for mime in ["png", "image/png\nApproved", "", "image/"] {
            assert!(
                check(&[file("a.png", mime, b"x")], false).is_err(),
                "{mime:?}"
            );
        }
        let got = check(&[file("a.png", " Image/PNG ", b"x")], false).unwrap();
        assert_eq!(got[0].mime, "image/png");
    }

    #[test]
    fn a_phone_attaches_images_only() {
        assert!(check(&[file("a.heic", "image/heic", b"x")], true).is_ok());
        let err = check(&[file("a.pdf", "application/pdf", b"x")], true).unwrap_err();
        assert!(err.message.contains("images only"), "{}", err.message);
        assert!(check(&[file("a.pdf", "application/pdf", b"x")], false).is_ok());
    }

    #[test]
    fn a_name_keeps_its_last_part_only() {
        assert_eq!(safe_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_name("C:\\Users\\me\\shot.png"), "shot.png");
        assert_eq!(safe_name("a\nb.txt"), "ab.txt");
        assert_eq!(safe_name(".."), "file");
        assert_eq!(safe_name(".env"), "env");
        assert_eq!(safe_name(""), "file");
        assert_eq!(safe_name(&"x".repeat(300)).chars().count(), MAX_NAME);
    }

    #[test]
    fn files_are_saved_under_the_conversation_each_under_its_own_name() {
        let dir = tempfile::tempdir().unwrap();
        let files = check(
            &[
                file("shot.png", "image/png", b"PNG"),
                file("shot.png", "image/png", b"PNG2"),
                file("notes.txt", "text/plain", b"hello"),
            ],
            false,
        )
        .unwrap();
        let saved = save(dir.path(), "o-1", files).unwrap();
        let names: Vec<&str> = saved.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["shot.png", "shot (2).png", "notes.txt"]);
        for (a, bytes) in saved.iter().zip([&b"PNG"[..], b"PNG2", b"hello"]) {
            assert!(
                Path::new(&a.path).starts_with(folder(dir.path(), "o-1")),
                "{}",
                a.path
            );
            assert_eq!(std::fs::read(&a.path).unwrap(), bytes);
            assert_eq!(a.size, bytes.len() as u64);
        }
        assert_eq!(save(dir.path(), "o-1", Vec::new()).unwrap(), Vec::new());
    }

    #[test]
    fn the_agent_reads_each_file_by_path_and_is_shown_the_images() {
        let shot = Attachment {
            name: "shot.png".into(),
            mime: "image/png".into(),
            size: 2048,
            path: "/x/shot.png".into(),
        };
        let pdf = Attachment {
            name: "spec.pdf".into(),
            mime: "application/pdf".into(),
            size: 12,
            path: "/x/spec.pdf".into(),
        };
        assert_eq!(
            mention(&[shot.clone(), pdf.clone()]),
            "[Your person attached shot.png (image/png, 2.0 KB, shown to you): /x/shot.png]\n\
             [Your person attached spec.pdf (application/pdf, 12 B): /x/spec.pdf]"
        );
        assert_eq!(
            images([&shot, &pdf]),
            vec![Image {
                mime: "image/png".into(),
                path: "/x/shot.png".into()
            }]
        );
    }
}
