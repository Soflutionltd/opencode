//! What a call reads aloud, and how it leaves out its own echo.
use voice_macos::{
    echo::Echo,
    words::{is_echo, opening, over, pause, sentences},
};

#[test]
fn only_whole_sentences_are_read_while_the_reply_is_written() {
    let (found, taken) = sentences("It opens in 0.4 s. The tests", false);
    assert_eq!(found, ["It opens in 0.4 s."]);
    let rest = "It opens in 0.4 s. The tests pass";
    assert_eq!(sentences(&rest[taken..], true).0, ["The tests pass"]);
    // The end of `main.rs` may still be coming.
    assert_eq!(sentences("See main.", false), (Vec::new(), 0));
}

#[test]
fn code_tables_and_marks_are_left_to_the_eyes() {
    let written = "## Done\n\n- **Two** files in `src`.\n```rust\nlet a = 1;\n```\n| a | b |\n|---|---|\n1. Read [the guide](https://example.com/a).\nhttps://example.com\n";
    let (found, taken) = sentences(written, true);
    assert_eq!(found, ["Done", "Two files in src.", "1. Read the guide."]);
    assert_eq!(taken, written.len());
}

#[test]
fn the_voice_begins_before_the_sentence_ends() {
    let written = "Les tests passent tous sans erreur, mais il";
    let part = "Les tests passent tous sans erreur,";
    assert_eq!(opening(written), Some((part.to_owned(), part.len())));
    assert_eq!(opening("Oui, je regarde"), None);
    assert_eq!(opening("Voici le fichier du serveur `a, b"), None);
    assert_eq!(opening("Voici **le fichier du serveur, puis"), None);
}

#[test]
fn an_unfinished_sentence_is_given_more_time() {
    let millis = |own| pause(own).as_millis();
    assert!(millis("Lance les tests") < 800);
    assert!(millis("Où en est la page ?") < 600);
    assert!(millis("Lance les tests et") > 1500);
    assert!(millis("Regarde le serveur,") > 1500);
}

#[test]
fn code_still_being_written_is_not_read_later() {
    let written = "Here:\n```\nlet a = 1.\n";
    let (found, taken) = sentences(written, false);
    assert_eq!(found, ["Here:"]);
    let rest = format!("{written}let b = 2.\n```\nThat is all.\n");
    assert_eq!(sentences(&rest[taken..], true).0, ["That is all."]);
}

#[test]
fn the_voice_does_not_interrupt_itself() {
    let spoken = "Les 42 tests passent. Il reste la page des icônes.";
    assert!(is_echo("les 42 tests passe", spoken));
    assert!(is_echo("Il reste la page", spoken));
    assert!(!is_echo("Non, attends, commence par le serveur", spoken));
    assert!(!is_echo("", spoken));
}

#[test]
fn the_user_is_told_from_scraps_of_the_voice() {
    let spoken = "Bonjour, où est la page de réglages, lance les tests.";
    assert_eq!(over("Ouvre la page de réglages", spoken), None);
    let mixed = "Ouvre la page de réglages. Nous commence plutôt par le serveur";
    assert_eq!(
        over(mixed, spoken),
        Some("Nous commence plutôt par le serveur")
    );
    assert_eq!(over("la page Stop", spoken), Some("Stop"));
    assert_eq!(over("Non, attends", spoken), Some("Non, attends"));
    assert_eq!(over("", spoken), None);
}

/// Sound that comes and goes like speech, the same each time.
fn murmur(seed: u32, count: usize) -> Vec<f32> {
    let mut state = seed;
    let mut last = 0.0;
    let noise = (0..count).map(|at| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let white = (state >> 16) as f32 / 32_768.0 - 1.0;
        last = last * 0.8 + white * 0.2;
        let slow = (at as f32 * 0.0006 * (1.0 + (seed % 7) as f32 * 0.1))
            .sin()
            .max(0.0);
        last * slow
    });
    noise.collect()
}

fn power(sound: &[f32]) -> f32 {
    sound.iter().map(|own| own * own).sum::<f32>() / sound.len() as f32
}

/// Gives six seconds to the canceller as the audio engine does, and returns the last two.
fn cleaned(user: f32) -> (f32, f32) {
    const RATE: usize = 48_000;
    let voice = murmur(3, RATE * 6);
    let own = murmur(11, RATE * 6);
    // The room gives the voice back 30 ms later.
    let heard: Vec<f32> = (0..RATE * 6)
        .map(|at| at.checked_sub(1440).map_or(0.0, |own| voice[own] * 0.4) + own[at] * user)
        .collect();
    let mut echo = Echo::new(RATE as f64, RATE as f64);
    let mut out = Vec::new();
    for (index, (played, heard)) in voice.chunks(4800).zip(heard.chunks(4800)).enumerate() {
        let at = 100.0 + index as f64 * 0.1;
        // The microphone is told first: it waits for what was played.
        out.extend(echo.heard(heard, at));
        echo.played(played, at);
    }
    (power(&heard[RATE * 4..]), power(&out[RATE * 3..]))
}

#[test]
fn the_voice_is_taken_out_and_the_user_stays() {
    let (before, after) = cleaned(0.0);
    // Not a scrap is left for the recogniser.
    assert!(after < before / 10_000.0, "{before} {after}");
    let (before, after) = cleaned(0.6);
    assert!(after > before / 6.0, "{before} {after}");
}
