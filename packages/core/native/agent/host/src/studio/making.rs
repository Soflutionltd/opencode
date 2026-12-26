//! `generate_image` and `generate_video`, as `packages/core/src/tool/plugin/image-generate.ts` and
//! `video-generate.ts`. What needs the user happens during the call. The rest goes on beside the
//! conversation, which is told how it ended.
use super::{Given, Kind, Maker, Reach, Stop, Work, again, choose, told};
use crate::{
    Shared,
    access::{Wanted, access},
    automations::main,
    builtin::{Halt, approve, ask_for},
    codemode::fetch::site,
    connect,
    edits::Effect,
    interactive::{self, Call},
    jobs, peers,
    shell::{locked, now},
    unavailable,
};
use arccode_agent_engine::provider::Reconnect;
use arccode_server::conversation;
use arccode_tools::{Ask, media, path};
use opencode_ai::{
    AiErrorReason, ImageRequest, JobStatus, MediaAsset, VideoRequest, transport::middleware_fn,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::sync::watch;

const IMAGES: usize = 16;
/// The largest files taken in, in MiB.
const IMAGE: usize = 20;
const VIDEO: usize = 100;
const DOWNLOAD: Duration = Duration::from_secs(30);
const PATIENCE: Duration = Duration::from_secs(30 * 60);
/// How often a provider is asked whether a video is ready, and for how long.
const EVERY: Duration = Duration::from_secs(5);
const DEADLINE: u64 = 2 * 60 * 60 * 1000;
const FORMATS: [(&str, &str); 10] = [
    ("image/png", "png"),
    ("image/jpeg", "jpg"),
    ("image/webp", "webp"),
    ("image/gif", "gif"),
    ("image/svg+xml", "svg"),
    ("image/avif", "avif"),
    ("image/heic", "heic"),
    ("image/heif", "heif"),
    ("image/bmp", "bmp"),
    ("image/tiff", "tiff"),
];

pub fn about(kind: Kind) -> (String, Value, Value) {
    let full = |about: &str| json!({"type":"string","minLength":1,"description":about});
    let told = |about: &str| json!({"type":"string","description":about});
    let model = |name: &str| {
        told(&format!(
            "NEVER set this unless the user explicitly asks for a particular {name} model or variant. The value is written as \"providerID/modelID\", or \"providerID/modelID#variant\" to include a variant. Do not guess the ID: look it up with the models tool using type: \"{name}\", filtering to your own provider first."
        ))
    };
    let (about, fields) = if kind == Kind::Image {
        let about = [
            "Generates a new image, or edits existing ones.",
            "Only call this when the user asks you to create or edit an image. If you think an image would help but the user didn't ask for one, ask them first instead of generating it.",
            "Images you pass are used as the source to edit, or as references for style and subject.",
            "Each call makes one image. For several images, call it once per image.",
            "It runs in the background: the call starts a job and returns right away, and you are notified automatically when the image is saved, with its path. Never poll, sleep, or check for the file while you wait.",
            "Don't repeat a request unless the user asks.",
        ];
        let fields = json!({
            "prompt":full("What to create, or for edits, what to change. Be specific about subject, style, composition and any text that should appear in the image."),
            "images":{"type":"array","minItems":1,"maxItems":IMAGES,"items":{"type":"string","minLength":1},
                "description":"Images to edit, or to use as references for style and subject when creating a new image, in order (up to 16). Local file paths (relative to the session directory or absolute) or http(s) URLs."},
            "aspect":told("Aspect ratio as \"width:height\", such as \"16:9\" or \"1:1\"."),
            "resolution":told("Output size tier, such as \"1K\", \"2K\", or \"4K\"."),
            "model":model("image"),
            "path":told("Where to save the image, relative to the session directory or absolute. The extension is replaced with the image's real format, and existing files are overwritten. Further images from the same request go next to it with -1, -2, … before the extension. Defaults to a new file in the session's temp folder.")});
        (about.join("\n"), fields)
    } else {
        let about = [
            "Generates a video from a prompt, optionally starting or ending on given images and guided by reference images, videos or audio.",
            "Only call this when the user asks for a video: videos are slow and expensive.",
            "It runs in the background, and you are notified with every saved file when it finishes. Never poll, sleep, or check for the file while you wait.",
        ];
        let fields = json!({
            "prompt":full("What happens in the video. Describe the subject, action, camera movement, style and, when sound is on, any dialogue or sound."),
            "start":full("Image the video starts on exactly. A local file path (relative to the session directory or absolute) or an http(s) URL."),
            "end":full("Image the video ends on exactly. A local file path or an http(s) URL."),
            "references":{"type":"array","minItems":1,"items":{"type":"string","minLength":1},
                "description":"Images, videos or audio that guide the subject, style, motion or voice without being shown as-is. Local file paths or http(s) URLs."},
            "duration":{"type":"integer","exclusiveMinimum":0,"description":"Length in seconds."},
            "aspect":told("Aspect ratio as \"width:height\", such as \"16:9\" or \"9:16\", or \"auto\" to follow the start image."),
            "resolution":told("Output resolution, such as \"480p\", \"720p\", \"1080p\" or \"4k\"."),
            "sound":{"type":"boolean","description":"Whether the video has generated sound. Unset uses the model's default."},
            "model":model("video"),
            "path":told("Where to save the video, relative to the session directory or absolute, usually ending in .mp4. An existing file is overwritten. Further videos from the same job go next to it with -1, -2, … before the extension. Defaults to a new file in the session's temp folder.")});
        (about.join("\n"), fields)
    };
    let input = json!({"type":"object","required":["prompt"],"properties":fields,"additionalProperties":false});
    (about, input, json!({"type":"string"}))
}

#[derive(Deserialize)]
struct Input {
    prompt: String,
    #[serde(default)]
    images: Vec<String>,
    start: Option<String>,
    end: Option<String>,
    #[serde(default)]
    references: Vec<String>,
    duration: Option<u32>,
    aspect: Option<String>,
    resolution: Option<String>,
    sound: Option<bool>,
    model: Option<String>,
    path: Option<String>,
}

/// What is kept about a file being made, until the conversation knows how it ended.
#[derive(Clone, Serialize, Deserialize)]
struct Order {
    kind: Kind,
    #[serde(rename = "sessionID")]
    sid: String,
    /// The message that tells how it ended.
    notice: String,
    /// Where it goes. An image gets its extension once it is there.
    path: PathBuf,
    /// The file the user let it replace, when the call named one.
    asked: Option<PathBuf>,
    provider: String,
    id: String,
    title: String,
    started: u64,
    /// How the provider calls it.
    remote: Option<String>,
}

impl Order {
    fn model(&self) -> String {
        format!("{}/{}", self.provider, self.id)
    }

    fn job(&self, key: &str) -> Value {
        let mut job = json!({"kind":self.kind,"id":key,"sessionID":self.sid,"status":"running",
            "title":self.title,"time":{"started":self.started},"path":self.path});
        if self.kind == Kind::Image {
            job["model"] = json!(self.model());
        }
        job
    }

    fn label(&self) -> &'static str {
        if self.kind == Kind::Image {
            "Image"
        } else {
            "Video"
        }
    }
}

fn ratio(text: &str) -> bool {
    let number = |own: &str| {
        let mut parts = own.split('.');
        let digits = |own: Option<&str>| {
            own.is_some_and(|own| !own.is_empty() && own.bytes().all(|own| own.is_ascii_digit()))
        };
        digits(parts.next())
            && (!own.contains('.') || digits(parts.next()))
            && parts.next().is_none()
    };
    text.split_once(':')
        .is_some_and(|(width, height)| number(width) && number(height))
}

fn far(source: &str) -> bool {
    let start = source.get(..8).unwrap_or(source).to_ascii_lowercase();
    start.starts_with("https://") || start.starts_with("http://")
}

/// Who asks for something.
#[derive(Clone, Copy)]
struct Asking<'a> {
    host: &'a Shared,
    sid: &'a str,
    mid: &'a str,
    call: &'a Call,
}

impl Asking<'_> {
    async fn ask(&self, ask: &Ask) -> Result<(), Halt> {
        ask_for(self.host, self.sid, self.mid, self.call, ask).await
    }

    /// Rules about reading the web also cover the files a model names.
    async fn web(&self, url: &str) -> Result<(), Halt> {
        let wanted = Wanted {
            action: "webfetch",
            resources: &[url.to_owned()],
            save: &site(url),
            metadata: &json!({"url":url}),
        };
        approve(self.host, self.sid, self.mid, self.call, &wanted).await
    }

    async fn file(&self, source: &str, most: usize) -> Result<Vec<u8>, Halt> {
        let root = self.host.tools.as_ref().ok_or_else(unavailable)?;
        let target = root.resolve(source, path::Kind::File);
        if let Some(ask) = path::external(&[&target]) {
            self.ask(&ask).await?;
        }
        let ask = Ask {
            action: "read",
            resources: vec![target.resource],
            save: vec!["*".into()],
            metadata: json!({}),
        };
        self.ask(&ask).await?;
        let gone = |_| Halt::Refused(format!("File not found: {source}"));
        let info = tokio::fs::metadata(&target.absolute).await.map_err(gone)?;
        if info.len() > (most * 1024 * 1024) as u64 {
            return Err(heavy(source, most));
        }
        tokio::fs::read(&target.absolute).await.map_err(gone)
    }

    /// An image to draw from.
    async fn image(&self, source: &str) -> Result<MediaAsset, Halt> {
        let bytes = if far(source) {
            self.web(source).await?;
            download(source).await?
        } else {
            self.file(source, IMAGE).await?
        };
        match media::detect(&bytes) {
            Some(mime @ ("image/png" | "image/jpeg" | "image/webp" | "image/gif")) => {
                Ok(MediaAsset::from_bytes(bytes, mime))
            }
            _ => Err(Halt::Refused(format!(
                "{source} is not a PNG, JPEG, WebP or GIF image."
            ))),
        }
    }

    /// Something a video is made from. Providers read addresses themselves.
    async fn media(&self, source: &str, kinds: &[&str]) -> Result<MediaAsset, Halt> {
        let (asset, mime) = if far(source) {
            self.web(source).await?;
            let asset = MediaAsset::from_url(source);
            match sort(source) {
                Some(mime) => (asset.media_type(mime), Some(mime)),
                // The provider finds out.
                None => (asset, None),
            }
        } else {
            let bytes = self.file(source, VIDEO).await?;
            let mime = opencode_ai::detect_media_type(&bytes).ok_or_else(|| {
                Halt::Refused(format!(
                    "{source} is not a supported image, video or audio file."
                ))
            })?;
            (MediaAsset::from_bytes(bytes, mime), Some(mime))
        };
        let fits = |mime: &str| {
            kinds
                .iter()
                .any(|kind| mime.split('/').next() == Some(kind))
        };
        if mime.is_some_and(|mime| !fits(mime)) {
            let kinds = match kinds {
                [first @ .., last] if !first.is_empty() => {
                    format!("{} or {last}", first.join(", "))
                }
                _ => kinds.concat(),
            };
            return Err(Halt::Refused(format!("{source} must be {kinds}.")));
        }
        Ok(asset)
    }
}

/// What an address ends with says what is there.
fn sort(url: &str) -> Option<&'static str> {
    let path = url.split(['?', '#']).next()?;
    let (_, end) = path.rsplit_once('.')?;
    Some(match end.to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "m4a" => "audio/mp4",
        "ogg" => "audio/ogg",
        "flac" => "audio/flac",
        _ => return None,
    })
}

fn heavy(source: &str, most: usize) -> Halt {
    Halt::Refused(format!("{source} is larger than {most} MiB."))
}

async fn download(url: &str) -> Result<Vec<u8>, Halt> {
    let failed = |reason: &str| Halt::Refused(format!("Unable to download {url}: {reason}"));
    let work = async {
        let mut reply = reqwest::get(url)
            .await
            .map_err(|_| failed("the address does not answer"))?;
        if !reply.status().is_success() {
            return Err(failed(&format!("status {}", reply.status().as_u16())));
        }
        let mut body = Vec::new();
        while let Some(chunk) = reply
            .chunk()
            .await
            .map_err(|_| failed("it was cut short"))?
        {
            body.extend_from_slice(&chunk);
            if body.len() > IMAGE * 1024 * 1024 {
                return Err(heavy(url, IMAGE));
            }
        }
        Ok(body)
    };
    let done = tokio::time::timeout(DOWNLOAD, work).await;
    done.map_err(|_| Halt::Refused(format!("Timed out downloading {url}.")))?
}

fn beside(file: &Path, index: usize) -> PathBuf {
    if index == 0 {
        return file.to_owned();
    }
    let name = file.file_stem().unwrap_or_default().to_string_lossy();
    let name = match file.extension() {
        Some(end) => format!("{name}-{index}.{}", end.to_string_lossy()),
        None => format!("{name}-{index}"),
    };
    file.with_file_name(name)
}

enum Making {
    Image(Drawing),
    /// Asked for already. The provider is making it.
    Video,
}

struct Drawing {
    images: Vec<MediaAsset>,
    aspect: Option<String>,
    resolution: Option<String>,
}

pub async fn start(
    host: &Shared,
    sid: &str,
    mid: &str,
    call: &Call,
    kind: Kind,
) -> Result<Given, Halt> {
    let mut given = call.input.clone();
    if let Some(fields) = given.as_object_mut() {
        // Models fill in fields they do not use.
        fields.retain(|name, value| {
            name == "prompt" || (!value.is_null() && value != "" && *value != json!([]))
        });
    }
    let input = Input::deserialize(&given)
        .map_err(|error| Halt::Refused(format!("Invalid tool input: {error}")))?;
    if input.prompt.is_empty() {
        return Err(Halt::Refused(
            "Invalid tool input: the prompt is empty".into(),
        ));
    }
    if input.images.len() > IMAGES {
        let reason = format!("Invalid tool input: at most {IMAGES} images");
        return Err(Halt::Refused(reason));
    }
    let name = kind.name();
    let failed = |reason: String| Halt::Refused(reason);
    let chosen = choose(
        host,
        sid,
        kind,
        input.model.as_deref(),
        !input.images.is_empty(),
    )
    .await;
    let (maker, note) = chosen.map_err(failed)?;
    if let Some(aspect) = &input.aspect
        && !ratio(aspect)
        && (kind == Kind::Image || aspect != "auto")
    {
        let example = if kind == Kind::Image {
            "\"16:9\" or \"1:1\""
        } else {
            "\"16:9\", or \"auto\""
        };
        return Err(Halt::Refused(format!(
            "Invalid aspect \"{aspect}\". Use \"width:height\", such as {example}."
        )));
    }
    let root = host.tools.as_ref().ok_or_else(unavailable)?;
    let key = conversation::id(name).map_err(|_| unavailable())?;
    let target = input.path.as_deref();
    let target = target.map(|typed| root.resolve(typed, path::Kind::File));
    let own = match (&target, &root.temporary) {
        (Some(target), _) => target.absolute.clone(),
        (None, Some(folder)) => {
            let file = if kind == Kind::Image {
                key.clone()
            } else {
                format!("{key}.mp4")
            };
            folder.join(format!("{name}s")).join(sid).join(file)
        }
        _ => {
            return Err(Halt::Refused(
                "There is no folder for temporary files.".into(),
            ));
        }
    };
    let asking = Asking {
        host,
        sid,
        mid,
        call,
    };
    let mut metadata = given.clone();
    metadata["model"] = json!(maker.reference());
    let wanted = Wanted {
        action: &call.name,
        resources: &[maker.reference()],
        save: &["*".to_owned()],
        metadata: &metadata,
    };
    approve(host, sid, mid, call, &wanted).await?;
    if let Some(target) = &target {
        if let Some(ask) = path::external(&[target]) {
            asking.ask(&ask).await?;
        }
        let ask = Ask {
            action: "edit",
            resources: vec![target.resource.clone()],
            save: vec!["*".into()],
            metadata: json!({}),
        };
        asking.ask(&ask).await?;
    }
    let path = match kind {
        Kind::Image => own.with_extension(""),
        _ => own.clone(),
    };
    let mut order = Order {
        kind,
        sid: sid.to_owned(),
        notice: conversation::id("msg").map_err(|_| unavailable())?,
        path,
        asked: target.is_some().then_some(own),
        provider: maker.provider.clone(),
        id: maker.id.clone(),
        title: input.prompt.clone(),
        started: now(),
        remote: None,
    };
    let work = if kind == Kind::Image {
        let mut images = Vec::new();
        for source in &input.images {
            images.push(asking.image(source).await?);
        }
        Making::Image(Drawing {
            images,
            aspect: input.aspect,
            resolution: input.resolution,
        })
    } else {
        order.remote = Some(submit(&asking, &maker, &input).await?);
        Making::Video
    };
    let shown = order.path.display().to_string();
    let reference = maker.reference();
    let text = if kind == Kind::Image {
        format!(
            "Image job {key} started in the background with {reference}. It will be saved as {shown} with the extension of its real format ({}); the notice gives the exact path.{note}\nYou will be notified automatically when it finishes or fails.\nDO NOT sleep, poll, check whether the file exists, or request the same image again while it runs.\nWork on other tasks, or briefly tell the user what you started and end your response.",
            formats()
        )
    } else {
        // The model is named only when it was picked here.
        let with = match input.model {
            Some(_) => String::new(),
            None => format!(" with {reference}"),
        };
        format!(
            "Video job {key} started in the background{with}. It will be saved to {shown}; if the model returns more than one video, the others are saved next to it with -1, -2, … added to the name.\nYou will be notified automatically when it finishes or fails. Videos usually take a few minutes.\nDO NOT sleep, poll, check whether the file exists, or request the same video again while it runs.\nWork on other tasks, or briefly tell the user what you started and end your response."
        )
    };
    let metadata = json!({"path":shown,"model":reference,"jobID":key});
    let (about, id) = (json!(order).to_string(), key.clone());
    let kept = host.persist(move |db| db.keep_work(&id, &about).map_err(|_| unavailable()));
    kept.await?;
    follow(host, key, order, work);
    Ok(Given {
        value: json!(text),
        text,
        metadata,
    })
}

fn formats() -> String {
    let all = FORMATS.iter().map(|(_, end)| format!(".{end}"));
    let mut all = all.collect::<Vec<_>>();
    let last = all.pop().unwrap_or_default();
    format!("{} or {last}", all.join(", "))
}

/// Asks for a video. What the provider refuses fails the call. It is paid for, so never asked twice.
async fn submit(asking: &Asking<'_>, maker: &Maker, input: &Input) -> Result<String, Halt> {
    let host = asking.host;
    let failed = |reason: String| Halt::Refused(format!("Unable to generate video: {reason}"));
    let (mut start, mut end, mut references) = (None, None, Vec::new());
    if let Some(source) = &input.start {
        start = Some(asking.media(source, &["image"]).await?);
    }
    if let Some(source) = &input.end {
        end = Some(asking.media(source, &["image"]).await?);
    }
    for source in &input.references {
        let kinds = ["image", "video", "audio"];
        references.push(asking.media(source, &kinds).await?);
    }
    let reach = maker.reach(host, asking.sid, Duration::from_secs(120));
    let reach = reach.await.map_err(failed)?;
    let mut request = VideoRequest::new(reach.model, input.prompt.clone())
        .references(references)
        .http(reach.http);
    request = start.into_iter().fold(request, VideoRequest::start);
    request = end.into_iter().fold(request, VideoRequest::end);
    // The usual length only goes with the usual model: another one may refuse it.
    let settings = &host.setup.videos;
    let usual = settings.model.as_ref();
    let usual = usual.is_some_and(|(provider, id)| *provider == maker.provider && *id == maker.id);
    let duration = input.duration.or(settings.duration.filter(|_| usual));
    if let Some(duration) = duration {
        request = request.duration(Duration::from_secs(duration.into()));
    }
    if let Some(aspect) = &input.aspect {
        request = request.aspect(aspect.as_str());
    }
    if let Some(resolution) = &input.resolution {
        request = request.resolution(resolution.as_str());
    }
    if let Some(sound) = input.sound {
        request = request.sound(sound);
    }
    let job = reach.client.video().start(request).await;
    Ok(job.map_err(|error| failed(told(&error, &reach.key)))?.id)
}

/// Goes on with something until it is there, and tells the conversation.
fn follow(host: &Shared, key: String, order: Order, work: Making) {
    let (stop, mut stopped) = watch::channel(Stop::No);
    let job = order.job(&key);
    jobs::tell(host, job.clone(), "running");
    locked(&host.works.under).insert(key.clone(), Work { job, stop });
    let shared = host.clone();
    let mut tasks = locked(&host.works.tasks);
    while tasks.try_join_next().is_some() {}
    tasks.spawn(async move {
        let host = &shared;
        let made = async {
            match &work {
                Making::Image(drawing) => {
                    let made = tokio::time::timeout(PATIENCE, draw(host, &order, drawing)).await;
                    let late = |_| Err("Image generation timed out after 30 minutes.".into());
                    made.unwrap_or_else(late)
                }
                Making::Video => film(host, &key, &order).await,
            }
        };
        let made = tokio::select! {
            biased;
            _ = stopped.wait_for(|how| *how != Stop::No) => None,
            made = made => Some(made),
        };
        let quiet = *stopped.borrow() == Stop::Quiet;
        if made.is_none() && order.kind == Kind::Video {
            abandon(host, &order).await;
        }
        let (label, shown) = (order.label(), order.path.display());
        let (state, body) = match made {
            Some(Ok(text)) => ("completed", text),
            Some(Err(reason)) => (
                "error",
                format!("{label} request failed for {shown}: {reason}"),
            ),
            None => (
                "cancelled",
                format!("{label} request for {shown} was cancelled."),
            ),
        };
        // Before the message: what it wakes must not wait for this any more.
        locked(&host.works.under).remove(&key);
        jobs::tell(host, order.job(&key), state);
        finish(host, &key, &order, (!quiet).then_some((state, &body)), true).await;
    });
}

/// Tells how it ended, then forgets it.
async fn finish(host: &Shared, key: &str, order: &Order, end: Option<(&str, &str)>, resume: bool) {
    if let Some((state, body)) = end {
        let kind = order.kind.name();
        let text = format!(
            "<background-result kind=\"{kind}\" id=\"{key}\" state=\"{state}\">\n{body}\n</background-result>"
        );
        let payload = json!({"text":text,"description":format!("{} generation", order.label()),
            "metadata":{"source":order.kind.tool(),"jobID":key,"state":state,"path":order.path}});
        // The conversation may have moved to another folder meanwhile.
        let place = match main(host).await {
            Ok(main) => main
                .owner(&order.sid)
                .await
                .unwrap_or_else(|_| host.clone()),
            Err(_) => host.clone(),
        };
        let sent = interactive::deliver(
            &place,
            order.sid.clone(),
            order.notice.clone(),
            payload,
            resume,
        );
        if sent.await.is_err() {
            eprintln!("ArcCode could not tell a conversation how its {kind} ended.");
        }
    }
    let id = key.to_owned();
    let dropped = host.persist(move |db| db.drop_work(&id).map_err(|_| unavailable()));
    if dropped.await.is_err() {
        eprintln!("ArcCode could not forget something it finished.");
    }
}

/// The file to write to, once more against the rules: they may have changed since the call. Only the
/// file the user agreed to is replaced.
async fn place(host: &Shared, order: &Order, file: PathBuf) -> Result<PathBuf, String> {
    let wrong = |_| "The rules could not be read".to_owned();
    if let Some(asked) = &order.asked {
        let root = host.tools.as_ref().ok_or("The tools are off")?;
        let target = root.resolve(&path::show(&file), path::Kind::File);
        let rules = access(host, &order.sid).await.map_err(wrong)?;
        let outside = target.external.map(|own| ("external_directory", own.glob));
        for (action, resource) in outside.into_iter().chain([("edit", target.resource)]) {
            let effect = rules.effect(action, std::slice::from_ref(&resource));
            if effect.map_err(wrong)? == Effect::Deny {
                return Err(format!("Permission denied: {action} ({resource})"));
            }
        }
        if file != *asked {
            let mut names = (0..1000).map(|index| beside(&file, index));
            let free = names.find(|own| !own.exists());
            return free.ok_or_else(|| format!("{} already exists", file.display()));
        }
    }
    Ok(file)
}

async fn folder(file: &Path) -> Result<(), String> {
    let above = file.parent().unwrap_or(Path::new("/"));
    let made = tokio::fs::create_dir_all(above).await;
    made.map_err(|error| format!("{}: {error}", above.display()))
}

async fn maker(host: &Shared, order: &Order) -> Result<Arc<Maker>, String> {
    let all = connect::makers(host).await;
    let all = all.map_err(|own| crate::codemode::reason(&own))?;
    let mut all = all.into_iter();
    let own = all.find(|own| own.provider == order.provider && own.id == order.id);
    own.ok_or_else(|| format!("{} is not available any more", order.model()))
}

async fn draw(host: &Shared, order: &Order, drawing: &Drawing) -> Result<String, String> {
    let maker = maker(host, order).await?;
    let reach = maker.reach(host, &order.sid, PATIENCE).await?;
    let _slot = host.models.slots.acquire().await;
    let _slot = _slot.map_err(|_| "The service is stopping")?;
    let mut before = Reconnect::default();
    let response = loop {
        let mut request = ImageRequest::new(reach.model.clone(), order.title.clone())
            .images(drawing.images.iter().cloned())
            .n(std::num::NonZeroU32::MIN)
            .http(reach.http.clone());
        if let Some(aspect) = &drawing.aspect {
            request = request.aspect(aspect.as_str());
        }
        if let Some(resolution) = &drawing.resolution {
            request = request.resolution(resolution.as_str());
        }
        let sent = Arc::new(AtomicUsize::new(0));
        let count = sent.clone();
        let counted = middleware_fn(move |request, next| {
            count.fetch_add(1, Ordering::Relaxed);
            next.run(request)
        });
        match reach
            .client
            .image()
            .generate(request)
            .middleware(counted)
            .await
        {
            Ok(response) => break response,
            // Once the provider works on it, asking again would be paid for twice.
            Err(error) if sent.load(Ordering::Relaxed) > 1 => return Err(told(&error, &reach.key)),
            Err(error) => again(error, &reach.key, &mut before).await?,
        }
    };
    let model = order.model();
    if response.images.is_empty() {
        return Err(format!("{model} returned no image."));
    }
    let mut saved = Vec::<String>::new();
    let mut stopped = None;
    for (index, asset) in response.images.iter().enumerate() {
        let save = async {
            let bytes = reach.client.media().bytes(asset).await;
            let bytes = bytes.map_err(|error| told(&error, &reach.key))?;
            let known = |mime: &str| {
                let own = FORMATS.iter().find(|(own, _)| *own == mime);
                own.map(|(_, end)| *end)
            };
            let end = media::detect(&bytes).and_then(known);
            let end = end.or_else(|| known(&asset.media_type)).unwrap_or("png");
            let mut file = order.path.clone().into_os_string();
            file.push(format!(".{end}"));
            let file = place(host, order, beside(Path::new(&file), index)).await?;
            folder(&file).await?;
            let written = tokio::fs::write(&file, &bytes).await;
            written.map_err(|error| format!("{}: {error}", file.display()))?;
            Ok::<_, String>(file.display().to_string())
        };
        match save.await {
            Ok(file) => saved.push(file),
            Err(reason) if saved.is_empty() => return Err(reason),
            // What is there is kept.
            Err(reason) => {
                stopped = Some(reason);
                break;
            }
        }
    }
    let (many, files) = (response.images.len(), saved.join(", "));
    let (first, them) = match (&stopped, saved.len()) {
        (Some(reason), count) => (
            format!("Saved {count} of {many} images: {files} ({model}); stopped: {reason}."),
            "the saved paths",
        ),
        (None, 1) => (
            format!("Image request finished. Saved image: {files} ({model})."),
            "this path",
        ),
        (None, count) => (
            format!("Image request finished. Saved {count} images: {files} ({model})."),
            "these paths",
        ),
    };
    let notes = response.warnings.iter().flatten();
    let notes = notes
        .map(|note| format!("\nNote: {note}."))
        .collect::<String>();
    let what = if saved.len() == 1 { "image" } else { "images" };
    Ok(format!(
        "{first}{notes}\nUse the read tool on {them} to view the {what}."
    ))
}

/// Waits for a video, then saves it.
async fn film(host: &Shared, key: &str, order: &Order) -> Result<String, String> {
    let remote = order
        .remote
        .as_deref()
        .ok_or("The provider has no such job")?;
    let maker = maker(host, order).await?;
    let mut before = Reconnect::default();
    loop {
        if now() > order.started + DEADLINE {
            return Err("The provider had no result 2 hours after it was asked".into());
        }
        // Accounts are renewed while it takes its time.
        let reach = maker
            .reach(host, &order.sid, Duration::from_secs(120))
            .await?;
        let video = reach.client.video();
        match video.status(&reach.model, remote).await {
            Ok(JobStatus::Running { progress }) => {
                let shown = progress.map(|own| json!({"progress":own}));
                report(host, key, shown);
            }
            Ok(JobStatus::Completed) => match save(host, order, &reach, remote).await {
                Ok(files) if files.len() == 1 => {
                    return Ok(format!(
                        "Video request finished. Saved video: {}.",
                        files[0]
                    ));
                }
                Ok(files) => {
                    return Ok(format!(
                        "Video request finished. Saved {} videos: {}.",
                        files.len(),
                        files.join(", ")
                    ));
                }
                Err(Lost::Away(error)) => {
                    again(*error, &reach.key, &mut before).await?;
                    continue;
                }
                Err(Lost::Here(reason)) => return Err(reason),
            },
            Ok(JobStatus::Failed { error }) => return Err(told(&error, &reach.key)),
            Ok(own) => {
                let state = own.status_str();
                return Err(format!("The provider reported the job as {state}"));
            }
            // It may pass, and the video is paid for.
            Err(error)
                if error.is_retryable()
                    || matches!(error.reason(), AiErrorReason::Timeout { .. }) => {}
            Err(error) => return Err(told(&error, &reach.key)),
        }
        tokio::time::sleep(EVERY).await;
    }
}

/// Shows how far it is, when that changed.
fn report(host: &Shared, key: &str, progress: Option<Value>) {
    let Some(progress) = progress else {
        return;
    };
    let job = {
        let mut under = locked(&host.works.under);
        let Some(work) = under
            .get_mut(key)
            .filter(|own| own.job["progress"] != progress)
        else {
            return;
        };
        work.job["progress"] = progress;
        work.job.clone()
    };
    jobs::tell(host, job, "running");
}

/// Why a finished video is not here.
enum Lost {
    /// The provider could not give it.
    Away(Box<opencode_ai::AiError>),
    Here(String),
}

async fn save(
    host: &Shared,
    order: &Order,
    reach: &Reach,
    remote: &str,
) -> Result<Vec<String>, Lost> {
    let away = |error| Lost::Away(Box::new(error));
    let result = reach.client.video().result(&reach.model, remote).await;
    let videos = result.map_err(away)?.videos;
    if videos.is_empty() {
        let reason = format!("{} returned no video", order.model());
        return Err(Lost::Here(reason));
    }
    let mut saved = Vec::new();
    for (index, video) in videos.iter().enumerate() {
        let file = place(host, order, beside(&order.path, index)).await;
        let file = file.map_err(Lost::Here)?;
        folder(&file).await.map_err(Lost::Here)?;
        // Straight to the disk, and only there once it is whole.
        let part = file.with_added_extension("part");
        let written = reach.client.media().write(video, &part).await;
        written.map_err(away)?;
        let failed = |error: std::io::Error| Lost::Here(format!("{}: {error}", file.display()));
        if tokio::fs::metadata(&part).await.map_err(failed)?.len() == 0 {
            tokio::fs::remove_file(&part).await.map_err(failed)?;
            return Err(Lost::Here("The provider returned an empty video".into()));
        }
        tokio::fs::rename(&part, &file).await.map_err(failed)?;
        saved.push(file.display().to_string());
    }
    Ok(saved)
}

/// Asks the provider to stop. Some cannot, and the video is then made for nothing.
async fn abandon(host: &Shared, order: &Order) {
    let (Some(remote), Ok(maker)) = (&order.remote, maker(host, order).await) else {
        return;
    };
    let stop = async {
        if let Ok(reach) = maker.reach(host, &order.sid, DOWNLOAD).await {
            let _ = reach.client.video().cancel(&reach.model, remote).await;
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(10), stop).await;
}

/// What was being made when the service stopped. A video goes on where it is made. An image was lost
/// with its request.
pub async fn recover(host: Shared) {
    let left = host.persist(|db| db.works().map_err(|_| unavailable()));
    let Ok(left) = left.await else {
        eprintln!("ArcCode could not read what it was making.");
        return;
    };
    for (key, about) in left {
        let Ok(order) = serde_json::from_str::<Order>(&about) else {
            continue;
        };
        let place = host.owner(&order.sid).await;
        if order.kind == Kind::Video
            && let Ok(place) = &place
        {
            follow(place, key, order, Making::Video);
            continue;
        }
        let gone = peers::row(&host, &order.sid).await.is_err();
        let body = format!(
            "{} request for {} was cancelled because the server restarted.",
            order.label(),
            order.path.display()
        );
        let end = (!gone).then_some(("cancelled", body.as_str()));
        finish(&host, &key, &order, end, false).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_ratios() {
        assert!(ratio("16:9") && ratio("2.35:1"));
        for wrong in ["16", "a:b", "-1:2", "1:", "1e3:1", "1.:2", "1:2:3"] {
            assert!(!ratio(wrong), "{wrong}");
        }
        let beside = |file: &str, at| beside(Path::new(file), at).display().to_string();
        assert_eq!(beside("/a/b.c.png", 0), "/a/b.c.png");
        assert_eq!(beside("/a/b.c.png", 2), "/a/b.c-2.png");
        assert_eq!(beside("/a/b", 1), "/a/b-1");
        assert_eq!(sort("https://a.example/x.MP4?key=a.png"), Some("video/mp4"));
        assert_eq!(sort("https://a.example/x"), None);
        assert!(far("HTTPS://a.example") && !far("http.png") && !far("é"));
        assert!(formats().starts_with(".png, .jpg") && formats().ends_with(".bmp or .tiff"));
    }
}
