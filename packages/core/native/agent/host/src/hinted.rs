//! The message a reply expects, which the model writes as its last line. Clients never get that line:
//! it is taken out of the reply while it comes.

/// What asks for that line, in the instructions of a conversation.
pub const KEY: &str = "core/next-message";
pub const ASK: &str = "When your final reply waits for the user, or proposes a clear next step, end it with one extra line:
<next_message>what they would most likely send back</next_message>
Write it as the user, in their language, in under 120 characters, and name the exact thing or the option you recommend. Make it ready to send: no blanks, and no facts only they know. The app hides this line and offers it in the message box, so never mention it. Leave it out when nothing is expected, when you are unsure, and for anything that publishes, deletes or pays.";

const OPEN: &str = "<next_message>";
const CLOSE: &str = "</next_message>";

/// A reply without that line, and what the line says. Only the very end of a reply can be one.
pub fn split(text: &str) -> (&str, Option<&str>) {
    let Some(at) = text.rfind(OPEN) else {
        return (text, None);
    };
    let (said, line) = (text[..at].trim_end(), &text[at + OPEN.len()..]);
    match line.split_once(CLOSE) {
        Some((line, after)) if after.trim().is_empty() => (said, Some(line.trim())),
        // It was cut off while it wrote it.
        None if !line.trim().contains('\n') => (said, None),
        _ => (text, None),
    }
}

/// How much of a text that still comes can be shown: what follows may turn out to be that line.
pub fn safe(text: &str) -> usize {
    let held = match text.rfind(OPEN) {
        Some(at) if split(text).0.len() < text.len() => at,
        _ => {
            let begun = (1..OPEN.len())
                .rev()
                .find(|size| text.ends_with(&OPEN[..*size]));
            text.len() - begun.unwrap_or_default()
        }
    };
    text[..held].trim_end().len()
}

#[cfg(test)]
mod tests {
    use super::{safe, split};

    #[test]
    fn only_the_last_line_is_taken_out() {
        let cases = [
            ("Fini.", ("Fini.", None)),
            (
                "Je continue ?\n\n<next_message>Oui, continue.</next_message>\n",
                ("Je continue ?", Some("Oui, continue.")),
            ),
            ("Prêt.\n<next_message>Oui, v", ("Prêt.", None)),
            ("Prêt.\n<next_message></next_message>", ("Prêt.", Some(""))),
        ];
        for (text, expected) in cases {
            assert_eq!(split(text), expected, "{text}");
        }
        for text in [
            "The tag `<next_message>x</next_message>` is hidden.",
            "```\n<next_message>\nx\n```\nDone.",
        ] {
            assert_eq!(split(text), (text, None));
        }
    }

    #[test]
    fn no_piece_of_the_line_is_shown_while_it_comes() {
        let text = "a < b, <b>é</b>.\n\n<next_message>Oui, pour l'été.</next_message>\n";
        let said = "a < b, <b>é</b>.";
        for (at, _) in text.char_indices() {
            let shown = &text[..safe(&text[..at])];
            assert!(said.starts_with(shown), "{shown}");
        }
        // Words after it show that it was not that line.
        let text = "<next_message>x</next_message> is a tag";
        assert_eq!(safe(text), text.len());
    }
}
