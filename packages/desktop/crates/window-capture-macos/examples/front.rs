//! Prints what a capture of the frontmost window holds, without ever asking for a permission.
#[cfg(target_os = "macos")]
fn main() {
    println!("screen {} text {}", window_capture_macos::screen_allowed(), window_capture_macos::text_allowed());
    let start = std::time::Instant::now();
    match window_capture_macos::front_window() {
        Ok(found) => println!(
            "{} | {} | {} bytes | {:?} | {} ms",
            found.app,
            found.title,
            found.png.len(),
            found.text.map(|text| (text.chars().count(), text.chars().take(200).collect::<String>())),
            start.elapsed().as_millis()
        ),
        Err(err) => println!("{err:?}"),
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {}
