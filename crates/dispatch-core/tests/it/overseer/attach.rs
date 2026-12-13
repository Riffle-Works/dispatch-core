//! Attaching images and files to what a person says to the Overseer.

use base64::Engine;
use serde_json::{Value, json};

use super::talk::{open, text, wait_quiet};
use crate::runs::Repo;

fn file(name: &str, mime: &str, bytes: &[u8]) -> Value {
    json!({ "name": name, "mime": mime,
            "dataBase64": base64::engine::general_purpose::STANDARD.encode(bytes) })
}

fn say_with(repo: &Repo, id: &str, words: &str, files: &[Value]) -> Value {
    repo.call(
        "overseer.say",
        &json!({ "conversation": id, "text": words, "files": files }),
    );
    wait_quiet(repo, id)
}

#[test]
fn attached_files_are_saved_listed_and_given_to_the_agent() {
    let repo = Repo::new("");
    let id = open(
        &repo,
        &json!({ "echoPrompt": true, "work": [{ "say": "seen" }] }),
    );
    let png = b"\x89PNG fake image";
    let t = say_with(
        &repo,
        &id,
        "what is wrong here?",
        &[
            file("shot.png", "image/png", png),
            file("../notes.txt", "text/plain", b"hello"),
        ],
    );
    let said = t["lines"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["role"] == "user")
        .unwrap();
    let files = said["attachments"].as_array().unwrap();
    assert_eq!(files.len(), 2, "{said}");
    assert_eq!(files[0]["name"], "shot.png");
    assert_eq!(files[0]["mime"], "image/png");
    assert_eq!(files[0]["size"], png.len());
    assert_eq!(files[1]["name"], "notes.txt", "only the name's last part");
    let shot = files[0]["path"].as_str().unwrap();
    let notes = files[1]["path"].as_str().unwrap();
    assert!(
        shot.contains(&format!("/conversations/{id}/files/")),
        "{shot}"
    );
    assert_eq!(std::fs::read(shot).unwrap(), png);
    assert_eq!(std::fs::read(notes).unwrap(), b"hello");

    let log = text(&t);
    let encoded = base64::engine::general_purpose::STANDARD.encode(png).len();
    assert!(
        log.contains(&format!("[image image/png, {encoded} base64 chars]")),
        "the image is shown as an image block: {log}"
    );
    assert!(
        log.contains(&format!(
            "shot.png (image/png, 15 B, shown to you): {shot}]"
        )),
        "{log}"
    );
    assert!(
        log.contains(&format!(
            "[Your person attached notes.txt (text/plain, 5 B): {notes}]"
        )),
        "a file is named by its path: {log}"
    );
    assert_eq!(log.matches("[image ").count(), 1, "a text file is no image");

    // The next turn goes to the agent still running: images reach it too,
    // and only the new ones.
    let again = say_with(&repo, &id, "", &[file("two.jpg", "image/jpeg", b"JPEG")]);
    let log = text(&again);
    assert!(log.contains("[image image/jpeg, 8 base64 chars]"), "{log}");
    assert_eq!(log.matches("[image ").count(), 2, "{log}");
}

#[test]
fn too_many_files_or_a_bad_one_is_refused_and_nothing_is_said() {
    let repo = Repo::new("");
    let id = open(&repo, &json!({ "work": [{ "say": "ok" }] }));
    let eleven: Vec<Value> = (0..11)
        .map(|i| file(&format!("{i}.txt"), "text/plain", b"x"))
        .collect();
    let err = repo.refused(
        "overseer.say",
        &json!({ "conversation": id, "text": "look", "files": eleven }),
    );
    assert!(err.contains("at most 10"), "{err}");
    let err = repo.refused(
        "overseer.say",
        &json!({ "conversation": id, "text": "look",
                 "files": [{ "name": "a.png", "mime": "image/png", "dataBase64": "!!" }] }),
    );
    assert!(err.contains("not base64"), "{err}");
    let err = repo.refused("overseer.say", &json!({ "conversation": id, "text": "  " }));
    assert!(err.contains("say something"), "{err}");
    let t = repo.call("overseer.conversation", &json!({ "conversation": id }));
    assert!(t["lines"].as_array().unwrap().is_empty(), "{t}");
}
