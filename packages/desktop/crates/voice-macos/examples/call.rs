//! `call fr-FR [sound.f32]`: a call that repeats what it hears, from the microphone or a recording.
use std::time::{Duration, Instant};
use voice_macos::{Call, Heard, Input};

fn main() -> std::io::Result<()> {
    let known = Instant::now();
    println!("available: {} in {:?}", voice_macos::available(), known.elapsed());
    let mut args = std::env::args().skip(1);
    let language = args.next().unwrap_or_else(|| "en-US".into());
    let input = args.next().map_or(Input::Microphone, |own| Input::Sound(own.into()));
    let (tell, heard) = std::sync::mpsc::channel();
    let start = Instant::now();
    let call = Call::start(&language, input, move |own| {
        tell.send(own).ok();
    })?;
    // The voice of the system tells its sound to the main run loop.
    let turn = || objc2_foundation::NSRunLoop::mainRunLoop().runUntilDate(&objc2_foundation::NSDate::dateWithTimeIntervalSinceNow(0.05));
    while start.elapsed() < Duration::from_secs(60) {
        turn();
        let Ok(own) = heard.try_recv() else { continue };
        if own == Heard::Beat {
            continue;
        }
        println!("{:6.2} {own:?}", start.elapsed().as_secs_f32());
        if let Heard::Said(words) = own {
            call.say(words);
        }
    }
    Ok(())
}
