//! `look <folder>`: shows what the panel would, for a few seconds.
use phone_simulator::{Command, Input, State};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

fn main() -> std::io::Result<()> {
    let folder = std::env::args().nth(1).unwrap_or_else(|| ".".into());
    let pick = std::env::args().nth(2);
    println!(
        "installed: {:?}; running: {:?}",
        phone_simulator::found(),
        phone_simulator::showing(folder.as_ref())
    );
    let count = Arc::new(AtomicU32::new(0));
    let own = Arc::clone(&count);
    let link = phone_simulator::open(
        folder.into(),
        || {},
        move |frame| {
            if own.fetch_add(1, Ordering::SeqCst) == 0 {
                println!("first image {}x{}", frame.width, frame.height);
            }
        },
    )?;
    let start = Instant::now();
    let mut said = None;
    while start.elapsed() < Duration::from_secs(40) {
        let state = link.state();
        if said.as_ref() != Some(&state) {
            println!("{:>6} ms {state:?}", start.elapsed().as_millis());
            if let (State::Choosing(_), Some(id)) = (&state, &pick) {
                link.ask(Command::Choose(id.clone()));
            }
            said = Some(state);
        }
        if count.load(Ordering::SeqCst) > 0 {
            std::thread::sleep(Duration::from_secs(1));
            link.send(&Input::Down(0.5, 0.6));
            for step in 1..20 {
                link.send(&Input::Move(0.5, 0.6 - 0.02 * step as f32));
                std::thread::sleep(Duration::from_millis(16));
            }
            link.send(&Input::Up(0.5, 0.2));
            std::thread::sleep(Duration::from_millis(700));
            println!("{} images during it", count.load(Ordering::SeqCst));
            std::thread::sleep(Duration::from_secs(3));
            println!("{} images, 3 s after a swipe", count.load(Ordering::SeqCst));
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}
