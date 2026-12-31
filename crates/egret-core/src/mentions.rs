//! The `@[<user id>]` mark a mention is stored as, shared by Sheets comments and planning texts.
//! Each caller decides which part of a text counts and who may be named.

use uuid::Uuid;

/// The ids of the `@[<uuid>]` marks of `body`, each once, in order of appearance.
pub fn marked(body: &str) -> Vec<Uuid> {
    let mut out: Vec<Uuid> = Vec::new();
    let mut rest = body;
    while let Some(at) = rest.find("@[") {
        rest = &rest[at + 2..];
        // A mark is exactly `@[` + 36 characters + `]`; anything else is plain text, and the
        // scan goes on right after the `@[` so a broken mark never hides the next one.
        let Some(id) = rest.get(..36).filter(|_| rest[36..].starts_with(']')) else {
            continue;
        };
        if let Ok(id) = Uuid::parse_str(id) {
            if !out.contains(&id) {
                out.push(id);
            }
        }
    }
    out
}
