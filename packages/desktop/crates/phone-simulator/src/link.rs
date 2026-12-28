//! The screen itself: images one way, touches the other. One thread talks to PhoneSimulator and
//! another opens the images, so that a slow one is skipped instead of making the next ones wait.

use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde_json::{Value, json};
use tungstenite::client::IntoClientRequest;
use tungstenite::protocol::{Role, WebSocketConfig};
use tungstenite::{Error, Message, WebSocket};

use crate::daemon::{self, Daemon, Phone};

const JPEG: u8 = 1;
/// The device restarts: it comes back by itself.
const RESTARTING: u16 = 4412;
const STOPPED: u16 = 4410;
/// How long a silent screen goes without looking at what the user asked.
const TURN: Duration = Duration::from_millis(250);
/// A screen that keeps closing is not opened for ever.
const TRIES: u32 = 5;

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Opening,
    /// The project has no simulator yet.
    Choosing(Vec<Phone>),
    /// Being started, or on screen.
    On {
        phone: Phone,
        ready: bool,
    },
    Off(Phone),
    Failed(String),
}

pub enum Command {
    Choose(String),
    /// Starts it again, after it was turned off or failed.
    Again,
    /// Shows the simulators to choose from.
    Others,
    TurnOff,
}

/// Places are shares of the screen, from its top left.
pub enum Input<'a> {
    Down(f32, f32),
    Move(f32, f32),
    Up(f32, f32),
    Cancel(f32, f32),
    Scroll(f32, f32, f32),
    Text(&'a str),
    Key(&'static str),
    Button(&'static str),
    Dark(bool),
}

impl Input<'_> {
    fn say(&self) -> Value {
        let touch = |phase: &str, x: &f32, y: &f32| json!({ "type": "touch", "phase": phase, "nx": x.clamp(0.0, 1.0), "ny": y.clamp(0.0, 1.0) });
        match self {
            Self::Down(x, y) => touch("down", x, y),
            Self::Move(x, y) => touch("move", x, y),
            Self::Up(x, y) => touch("up", x, y),
            Self::Cancel(x, y) => touch("cancel", x, y),
            Self::Scroll(x, y, by) => {
                json!({ "type": "scroll", "nx": x.clamp(0.0, 1.0), "ny": y.clamp(0.0, 1.0), "dy": by })
            }
            Self::Text(text) => json!({ "type": "text", "text": text }),
            Self::Key(name) => json!({ "type": "key", "name": name }),
            Self::Button(name) => json!({ "type": "button", "name": name }),
            Self::Dark(on) => {
                json!({ "type": "appearance", "mode": if *on { "dark" } else { "light" } })
            }
        }
    }
}

/// An image of the screen, one byte each for red, green, blue and opacity.
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

#[derive(Default)]
struct Shared {
    state: Mutex<Option<State>>,
    /// Where an agent touches the screen now, in order.
    finger: Mutex<Option<(String, Vec<[f32; 2]>)>>,
    writer: Mutex<Option<WebSocket<Line>>>,
    seen: AtomicBool,
    ended: AtomicBool,
    next: Mutex<Option<Vec<u8>>>,
    ready: Condvar,
}

fn hold<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Dropped, it lets go of the screen. The simulator keeps running.
pub struct Link {
    shared: Arc<Shared>,
    commands: Sender<Command>,
}

impl Drop for Link {
    fn drop(&mut self) {
        self.shared.ended.store(true, Ordering::SeqCst);
        drop(hold(&self.shared.next).take());
        self.shared.ready.notify_all();
    }
}

impl Link {
    pub fn state(&self) -> State {
        hold(&self.shared.state).clone().unwrap_or(State::Opening)
    }

    /// Where an agent touches the screen now: several places for a swipe, in order.
    pub fn finger(&self) -> Vec<[f32; 2]> {
        hold(&self.shared.finger)
            .as_ref()
            .map(|(_, points)| points.clone())
            .unwrap_or_default()
    }

    pub fn ask(&self, command: Command) {
        // It only fails once the thread ended: the state already says why.
        self.commands.send(command).ok();
    }

    /// Out of sight, no image is asked for.
    pub fn watch(&self, seen: bool) {
        self.shared.seen.store(seen, Ordering::SeqCst);
    }

    pub fn send(&self, input: &Input<'_>) {
        let mut writer = hold(&self.shared.writer);
        let Some(socket) = writer.as_mut() else {
            return;
        };
        if socket.send(Message::text(input.say().to_string())).is_err() {
            // The reading side finds out and opens another.
            *writer = None;
        } else if let (Input::Dark(on), Some(State::On { phone, .. })) =
            (input, hold(&self.shared.state).as_mut())
        {
            // It is only told of changes made elsewhere.
            phone.dark = *on;
        }
    }
}

/// Shows the simulator of the project in `folder`. `changed` runs when [`Link::state`] or
/// [`Link::finger`] do, and `frame` with each image.
pub fn open(
    folder: PathBuf,
    changed: impl Fn() + Send + 'static,
    frame: impl Fn(Frame) + Send + 'static,
) -> io::Result<Link> {
    let shared = Arc::new(Shared {
        seen: AtomicBool::new(true),
        ..Shared::default()
    });
    let (commands, asked) = channel();
    let own = Arc::clone(&shared);
    std::thread::Builder::new()
        .name("simulator-frames".into())
        .spawn(move || draw(&own, frame))?;
    let own = Arc::clone(&shared);
    std::thread::Builder::new()
        .name("simulator".into())
        .spawn(move || {
            Worker {
                shared: own,
                asked,
                changed: Box::new(changed),
            }
            .run(folder)
        })?;
    Ok(Link { shared, commands })
}

fn draw(shared: &Shared, frame: impl Fn(Frame)) {
    let limits = rune_jpeg::DecodeLimits::new(4096, 4096, 4096 * 4096, 96 * 1024 * 1024);
    loop {
        let bytes = {
            let mut next = hold(&shared.next);
            loop {
                if shared.ended.load(Ordering::SeqCst) {
                    return;
                }
                if let Some(bytes) = next.take() {
                    break bytes;
                }
                next = shared
                    .ready
                    .wait(next)
                    .unwrap_or_else(PoisonError::into_inner);
            }
        };
        if let Ok(image) = rune_jpeg::decode_rgba8(&bytes[1..], limits) {
            frame(Frame {
                width: image.info.width,
                height: image.info.height,
                pixels: image.pixels,
            });
        }
    }
}

/// Reading and writing happen on two threads: a message leaves whole.
struct Line(TcpStream, Arc<Mutex<()>>);

impl Read for Line {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl Write for Line {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let _whole = hold(&self.1);
        self.0.write_all(buf).map(|()| buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

struct Worker {
    shared: Arc<Shared>,
    asked: Receiver<Command>,
    changed: Box<dyn Fn() + Send>,
}

/// Why a screen is no longer shown.
enum End {
    /// To be opened again.
    Lost,
    Off,
    Hidden,
    Asked(Command),
    Over,
}

impl Worker {
    fn tell(&self, state: State) {
        let mut own = hold(&self.shared.state);
        if own.as_ref() != Some(&state) {
            *own = Some(state);
            drop(own);
            (self.changed)();
        }
    }

    fn point(&self, at: Option<(String, Vec<[f32; 2]>)>) {
        *hold(&self.shared.finger) = at;
        (self.changed)();
    }

    fn over(&self) -> bool {
        self.shared.ended.load(Ordering::SeqCst)
    }

    /// `None` once the link is dropped.
    fn wait(&self) -> Option<Command> {
        loop {
            match self.asked.recv_timeout(TURN) {
                Ok(command) => return Some(command),
                Err(RecvTimeoutError::Timeout) if !self.over() => {}
                Err(_) => return None,
            }
        }
    }

    fn run(self, folder: PathBuf) {
        let mut wanted: Option<String> = None;
        let mut others = false;
        // A simulator that is off only starts when the user asks.
        let mut start = false;
        while !self.over() {
            let asked = match self.show(&folder, &mut wanted, others, start) {
                Ok(asked) => asked,
                Err(why) => {
                    self.tell(State::Failed(why));
                    self.wait()
                }
            };
            others = matches!(asked, Some(Command::Others));
            start = matches!(asked, Some(Command::Choose(_) | Command::Again));
            match asked {
                None => return,
                Some(Command::Choose(id)) => wanted = Some(id),
                Some(Command::Others | Command::Again | Command::TurnOff) => {}
            }
        }
    }

    /// Until the user asks for something else.
    fn show(
        &self,
        folder: &std::path::Path,
        wanted: &mut Option<String>,
        others: bool,
        mut start: bool,
    ) -> Result<Option<Command>, String> {
        let program = daemon::found().ok_or("PhoneSimulator is not installed")?;
        if hold(&self.shared.state).is_none() {
            self.tell(State::Opening);
        }
        let daemon = Daemon::enter(program, folder)?;
        let status = daemon.status(None)?;
        let of_project = status.chosen.filter(|id| daemon::simulator(id));
        if let Some(id) = wanted.as_ref().filter(|id| of_project.as_ref() != Some(id)) {
            daemon.choose(id)?;
        }
        let Some(id) = wanted.take().or(of_project).filter(|_| !others) else {
            self.tell(State::Choosing(daemon.phones()?));
            return Ok(self.wait());
        };
        let mut tries = 0;
        loop {
            let status = daemon.status(None)?;
            let phone = status
                .device
                .as_ref()
                .map(|own| own.phone.clone())
                .filter(|own| own.id == id);
            let phone = match phone {
                Some(phone) => phone,
                None => daemon
                    .phones()?
                    .into_iter()
                    .find(|own| own.id == id)
                    .ok_or("This simulator is gone")?,
            };
            if !start && !phone.on && !daemon.phones()?.iter().any(|own| own.id == id && own.on) {
                self.tell(State::Off(phone));
                return Ok(self.wait());
            }
            start = true;
            self.tell(State::On {
                phone: phone.clone(),
                ready: false,
            });
            let (ticket, device) = daemon.start(&id)?;
            let phone = device.map_or(phone, |own| own.phone);
            let (end, shown) = self.stream(&daemon, &ticket, &phone)?;
            *hold(&self.shared.writer) = None;
            self.point(None);
            if shown {
                tries = 0;
            }
            match end {
                End::Over => return Ok(None),
                End::Hidden => {
                    while !self.shared.seen.load(Ordering::SeqCst) {
                        if self.over() {
                            return Ok(None);
                        }
                        std::thread::sleep(TURN);
                    }
                    start = false;
                }
                End::Lost if tries < TRIES => {
                    tries += 1;
                    std::thread::sleep(Duration::from_millis(500 * u64::from(tries)));
                }
                End::Lost => return Err("The simulator stopped answering".into()),
                End::Asked(Command::TurnOff) => {
                    daemon.turn_off(&id)?;
                    self.tell(State::Off(phone));
                    return Ok(self.wait());
                }
                End::Asked(command) => return Ok(Some(command)),
                End::Off => {
                    self.tell(State::Off(phone));
                    return Ok(self.wait());
                }
            }
        }
    }

    /// Why it ended, and whether images came.
    fn stream(&self, daemon: &Daemon, ticket: &str, phone: &Phone) -> Result<(End, bool), String> {
        let said = |why: &dyn std::fmt::Display| why.to_string();
        let line = TcpStream::connect(&daemon.host).map_err(|why| said(&why))?;
        line.set_nodelay(true).map_err(|why| said(&why))?;
        line.set_read_timeout(Some(Duration::from_secs(15)))
            .map_err(|why| said(&why))?;
        line.set_write_timeout(Some(Duration::from_secs(2)))
            .map_err(|why| said(&why))?;
        let whole = Arc::new(Mutex::new(()));
        let other = line.try_clone().map_err(|why| said(&why))?;
        let link = format!(
            "ws://{}/api/v1/scopes/{}/screen?ticket={ticket}",
            daemon.host, daemon.scope
        );
        let mut request = link.into_client_request().map_err(|why| said(&why))?;
        let origin = format!("http://{}", daemon.host)
            .parse()
            .map_err(|why| said(&why))?;
        request.headers_mut().insert("origin", origin);
        let (mut socket, _) = tungstenite::client(request, Line(line, Arc::clone(&whole)))
            .map_err(|why| said(&why))?;
        let config = WebSocketConfig::default();
        let mut shown = false;
        loop {
            if self.over() {
                return Ok((End::Over, shown));
            }
            if let Ok(command) = self.asked.try_recv() {
                return Ok((End::Asked(command), shown));
            }
            if !self.shared.seen.load(Ordering::SeqCst) {
                return Ok((End::Hidden, shown));
            }
            match socket.read() {
                Ok(Message::Binary(bytes)) if bytes.first() == Some(&JPEG) => {
                    if !shown {
                        self.tell(State::On {
                            phone: phone.clone(),
                            ready: true,
                        });
                    }
                    shown = true;
                    *hold(&self.shared.next) = Some(bytes.to_vec());
                    self.shared.ready.notify_one();
                }
                Ok(Message::Text(words)) => {
                    let event: Value = serde_json::from_str(&words).unwrap_or_default();
                    if event["type"] == "hello" {
                        let hello = json!({ "type": "hello", "v": 1, "encodings": ["jpeg"] });
                        socket
                            .send(Message::text(hello.to_string()))
                            .map_err(|why| said(&why))?;
                        let line = Line(
                            other.try_clone().map_err(|why| said(&why))?,
                            Arc::clone(&whole),
                        );
                        *hold(&self.shared.writer) =
                            Some(WebSocket::from_raw_socket(line, Role::Client, Some(config)));
                        other
                            .set_read_timeout(Some(TURN))
                            .map_err(|why| said(&why))?;
                    } else if let Some(why) = self.heard(&event) {
                        return Err(why);
                    }
                }
                Ok(Message::Close(reason)) => {
                    let code = reason.as_ref().map_or(0, |own| u16::from(own.code));
                    return match (code, reason) {
                        (STOPPED, _) => Ok((End::Off, shown)),
                        (RESTARTING | 0..=1999, _) => Ok((End::Lost, shown)),
                        (_, reason) => Err(reason
                            .map(|own| own.reason.to_string())
                            .filter(|why| !why.is_empty())
                            .unwrap_or_else(|| "The screen closed".into())),
                    };
                }
                Ok(_) => {}
                Err(Error::Io(why))
                    if matches!(
                        why.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) => {}
                Err(_) => return Ok((End::Lost, shown)),
            }
        }
    }

    /// Where the agent touches, or why the simulator cannot start.
    fn heard(&self, event: &Value) -> Option<String> {
        match (event["type"].as_str()?, event["phase"].as_str()) {
            ("agent", Some("intent")) if event["pointer"] != false => {
                let points = event["gesture"]["points"].as_array()?.iter();
                let share = |at: &Value| at.as_f64().map(|own| own as f32);
                let points = points
                    .filter_map(|at| Some([share(&at[0])?, share(&at[1])?]))
                    .collect::<Vec<_>>();
                if !points.is_empty() {
                    self.point(Some((
                        event["id"].as_str().unwrap_or_default().to_owned(),
                        points,
                    )));
                }
            }
            ("agent", Some("done")) => {
                let done = hold(&self.shared.finger)
                    .as_ref()
                    .is_some_and(|(id, _)| event["id"] == id.as_str());
                if done {
                    self.point(None);
                }
            }
            ("status", _) => {
                let device = daemon::device(event)?;
                if event["state"] == "failed" {
                    return Some(
                        device
                            .why
                            .unwrap_or_else(|| "The simulator could not start".into()),
                    );
                }
                let shown = matches!(
                    *hold(&self.shared.state),
                    Some(State::On { ready: true, .. })
                );
                if shown && device.phone.on && event["appearance"].is_string() {
                    self.tell(State::On {
                        phone: device.phone,
                        ready: true,
                    });
                }
            }
            _ => {}
        }
        None
    }
}
