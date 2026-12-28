//! `dictate fr-FR sound.f32 [seconds]`: a recording dictated, then finished.
use std::time::{Duration, Instant};
use voice_macos::{
    Input,
    dictation::Dictation,
};

fn main() -> std::io::Result<()> {
    let mut args = std::env::args().skip(1);
    let language = args.next().unwrap_or_else(|| "en-US".into());
    let input = args.next().map_or(Input::Microphone, |own| Input::Sound(own.into()));
    let length = Duration::from_secs_f64(args.next().and_then(|own| own.parse().ok()).unwrap_or(5.0));
    let (tell, heard) = std::sync::mpsc::channel();
    let start = Instant::now();
    let own = Dictation::start(&language, input, move |own| {
        tell.send(own).ok();
    })?;
    let mut finished = false;
    loop {
        if !finished && start.elapsed() > length {
            finished = true;
            println!("{:6.2} finish", start.elapsed().as_secs_f32());
            own.finish();
        }
        match heard.recv_timeout(Duration::from_millis(20)) {
            Ok(own) => println!("{:6.2} {own:?}", start.elapsed().as_secs_f32()),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
            Err(_) => {}
        }
    }
}
