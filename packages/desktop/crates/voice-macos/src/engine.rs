//! The microphone, the speakers and the voice of the system.
use super::echo::Echo;
use super::{Ears, Meter, Msg, Trouble, listen};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::Bool;
use objc2::{AnyThread, exception};
use objc2_avf_audio::*;
use objc2_foundation::NSString;
use std::cell::{Cell, RefCell};
use std::panic::AssertUnwindSafe;
use std::ptr::NonNull;
use std::sync::{Arc, Mutex, PoisonError};
use std::sync::mpsc::{Receiver, Sender};
use std::time::Instant;

/// The voice is played by parts of this many samples, a fifth of a second.
const PART: usize = 4096;

fn trouble(why: impl ToString) -> Trouble {
    Trouble::Other(why.to_string())
}

/// The audio engine raises Objective-C exceptions for what it cannot do.
fn guarded<T>(work: impl FnOnce() -> Result<T, Trouble>) -> Result<T, Trouble> {
    match exception::catch(AssertUnwindSafe(work)) {
        Ok(done) => done,
        Err(Some(why)) => Err(Trouble::Other(format!("{why}"))),
        Err(None) => Err(trouble("The audio engine failed.")),
    }
}

/// Asks for the microphone if needed. `false` when it is over in the meantime.
pub(super) fn allowed(tell: &Sender<Msg>, inbox: &Receiver<Msg>) -> Result<bool, Trouble> {
    // SAFETY: the shared application lives as long as the process.
    let known = unsafe { AVAudioApplication::sharedInstance().recordPermission() };
    if known == AVAudioApplicationRecordPermission::Granted {
        return Ok(true);
    }
    if known == AVAudioApplicationRecordPermission::Denied {
        return Err(Trouble::Refused);
    }
    let tell = tell.clone();
    let answer = RcBlock::new(move |yes: Bool| {
        tell.send(Msg::Allowed(yes.as_bool())).ok();
    });
    // SAFETY: the system copies the block.
    unsafe { AVAudioApplication::requestRecordPermissionWithCompletionHandler(&answer) };
    loop {
        match inbox.recv() {
            Ok(Msg::Allowed(true)) => return Ok(true),
            Ok(Msg::Allowed(false)) => return Err(Trouble::Refused),
            Ok(Msg::End | Msg::Finish) | Err(_) => return Ok(false),
            Ok(_) => {}
        }
    }
}

pub(super) struct Engine {
    own: Retained<AVAudioEngine>,
    input: Retained<AVAudioInputNode>,
    player: Retained<AVAudioPlayerNode>,
    /// The rate the player is connected at.
    rate: f64,
}

/// The first channel, which is the voice whatever others the device has, and when it sounds.
///
/// # Safety
/// `sound` must be whole.
unsafe fn first<'a>(sound: &'a AVAudioPCMBuffer, at: &AVAudioTime) -> Option<(&'a [f32], f64)> {
    // SAFETY: the pointer covers `frameLength` frames, apart from the other channels.
    unsafe {
        let channels = sound.floatChannelData();
        if channels.is_null() || !at.isHostTimeValid() {
            return None;
        }
        let samples = std::slice::from_raw_parts((*channels).as_ptr(), sound.frameLength() as usize);
        Some((samples, AVAudioTime::secondsForHostTime(at.hostTime())))
    }
}

/// The microphone alone, which leaves the speakers to the music.
pub(super) struct Microphone {
    own: Retained<AVAudioEngine>,
    input: Retained<AVAudioInputNode>,
}

impl Microphone {
    pub(super) fn start(ears: &Arc<Ears>) -> Result<Self, Trouble> {
        // SAFETY: the engine stays on this thread, and the block copies what it needs.
        guarded(|| unsafe {
            let own = AVAudioEngine::new();
            let input = own.inputNode();
            let format = input.outputFormatForBus(0);
            let rate = format.sampleRate();
            if rate <= 0.0 || format.channelCount() == 0 {
                return Err(trouble("No microphone."));
            }
            let ears = Arc::downgrade(ears);
            let heard = RcBlock::new(move |sound: NonNull<AVAudioPCMBuffer>, at: NonNull<AVAudioTime>| {
                if let (Some(ears), Some((sound, _))) = (ears.upgrade(), first(sound.as_ref(), at.as_ref())) {
                    ears.hear(sound, rate);
                }
            });
            input.installTapOnBus_bufferSize_format_block(0, 1024, None, RcBlock::as_ptr(&heard));
            own.prepare();
            own.startAndReturnError().map_err(|why| trouble(why.localizedDescription()))?;
            Ok(Self { own, input })
        })
    }

    pub(super) fn running(&self) -> bool {
        // SAFETY: reads a property.
        unsafe { self.own.isRunning() }
    }
}

impl Drop for Microphone {
    fn drop(&mut self) {
        guarded(|| {
            // SAFETY: the tap was set on this bus.
            unsafe {
                self.input.removeTapOnBus(0);
                self.own.stop();
            }
            Ok(())
        })
        .ok();
    }
}

impl Engine {
    pub(super) fn start(ears: &Arc<Ears>, meter: &Arc<Meter>, start: Instant) -> Result<Self, Trouble> {
        // SAFETY: the engine and its nodes stay on this thread, and the blocks copy what they need.
        guarded(|| unsafe {
            let own = AVAudioEngine::new();
            let (input, mixer) = (own.inputNode(), own.mainMixerNode());
            let (heard, played) = (input.outputFormatForBus(0), mixer.outputFormatForBus(0));
            if heard.sampleRate() <= 0.0 || heard.channelCount() == 0 {
                return Err(trouble("No microphone."));
            }
            let player = AVAudioPlayerNode::new();
            own.attachNode(&player);
            let rate = 22_050.0;
            own.connect_to_format(&player, &mixer, Some(&*mono(rate)?));
            let echo = Arc::new(Mutex::new(Echo::new(heard.sampleRate(), played.sampleRate())));
            let known = echo.clone();
            let speakers = RcBlock::new(move |sound: NonNull<AVAudioPCMBuffer>, at: NonNull<AVAudioTime>| {
                if let Some((sound, at)) = first(sound.as_ref(), at.as_ref()) {
                    known.lock().unwrap_or_else(PoisonError::into_inner).played(sound, at);
                }
            });
            mixer.installTapOnBus_bufferSize_format_block(0, 1024, None, RcBlock::as_ptr(&speakers));
            let (ears, meter) = (Arc::downgrade(ears), meter.clone());
            let floor = Cell::new(0.01);
            let rate_heard = heard.sampleRate();
            let microphone = RcBlock::new(move |sound: NonNull<AVAudioPCMBuffer>, at: NonNull<AVAudioTime>| {
                let Some(ears) = ears.upgrade() else { return };
                let Some((sound, at)) = first(sound.as_ref(), at.as_ref()) else { return };
                let clean = echo.lock().unwrap_or_else(PoisonError::into_inner).heard(sound, at);
                if clean.is_empty() {
                    return;
                }
                let mut noise = floor.get();
                listen(&ears, &meter, start, &mut noise, &clean, rate_heard);
                floor.set(noise);
            });
            input.installTapOnBus_bufferSize_format_block(0, 1024, None, RcBlock::as_ptr(&microphone));
            own.prepare();
            own.startAndReturnError().map_err(|why| trouble(why.localizedDescription()))?;
            Ok(Self { own, input, player, rate })
        })
    }

    pub(super) fn running(&self) -> bool {
        // SAFETY: reads a property.
        unsafe { self.own.isRunning() }
    }

    pub(super) fn play(&mut self, samples: &[f32], rate: f64) -> Result<(), Trouble> {
        guarded(|| {
            // SAFETY: the buffer has room for every sample, and the player keeps it.
            unsafe {
                let format = mono(rate)?;
                if rate != self.rate {
                    self.own.connect_to_format(&self.player, &self.own.mainMixerNode(), Some(&*format));
                    self.rate = rate;
                }
                let count = u32::try_from(samples.len()).map_err(trouble)?;
                let sound = AVAudioPCMBuffer::initWithPCMFormat_frameCapacity(AVAudioPCMBuffer::alloc(), &format, count)
                    .ok_or_else(|| trouble("No room for the voice."))?;
                sound.setFrameLength(count);
                let room = sound.floatChannelData();
                if room.is_null() {
                    return Err(trouble("No room for the voice."));
                }
                std::ptr::copy_nonoverlapping(samples.as_ptr(), (*room).as_ptr(), samples.len());
                self.player.scheduleBuffer_completionHandler(&sound, std::ptr::null_mut());
                if !self.player.isPlaying() && self.own.isRunning() {
                    self.player.play();
                }
                Ok(())
            }
        })
    }

    pub(super) fn hush(&self) {
        // SAFETY: takes nothing.
        unsafe { self.player.stop() }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        // An engine that already failed may raise once more.
        guarded(|| {
            // SAFETY: the taps were set on these buses.
            unsafe {
                self.input.removeTapOnBus(0);
                self.own.mainMixerNode().removeTapOnBus(0);
                self.player.stop();
                self.own.stop();
            }
            Ok(())
        })
        .ok();
    }
}

fn mono(rate: f64) -> Result<Retained<AVAudioFormat>, Trouble> {
    // SAFETY: a plain description.
    unsafe { AVAudioFormat::initStandardFormatWithSampleRate_channels(AVAudioFormat::alloc(), rate, 1) }.ok_or_else(|| trouble("Unknown sound."))
}

/// The best voice of the system for a language, which turns sentences into sound.
pub(super) struct Voice {
    synth: Retained<AVSpeechSynthesizer>,
    voice: Option<Retained<AVSpeechSynthesisVoice>>,
    tell: Sender<Msg>,
}

impl Voice {
    pub(super) fn new(language: &str, tell: Sender<Msg>) -> Self {
        // SAFETY: reads the voices of the system.
        unsafe {
            let named = NSString::from_str(language);
            // The one chosen in the settings of macOS, unless a better one was downloaded.
            let usual = AVSpeechSynthesisVoice::voiceWithLanguage(Some(&named));
            let quality = usual.as_ref().map_or(0, |own| own.quality().0);
            let all = AVSpeechSynthesisVoice::speechVoices();
            let better = all.iter().filter(|own| own.quality().0 > quality && own.language().to_string() == language);
            let better = better.max_by_key(|own| own.quality().0);
            let own = Self { synth: AVSpeechSynthesizer::new(), voice: better.or(usual), tell };
            own.warm();
            own
        }
    }

    pub(super) fn basic(&self) -> bool {
        // SAFETY: reads a property.
        self.voice.as_ref().is_some_and(|own| unsafe { own.quality() }.0 < 2)
    }

    /// The first words take over half a second to become sound. These are for nobody.
    fn warm(&self) {
        let nobody = RcBlock::new(|_: NonNull<AVAudioBuffer>| {});
        // SAFETY: the system copies the block and keeps the words.
        unsafe {
            let words = AVSpeechUtterance::speechUtteranceWithString(&NSString::from_str("ok"));
            words.setVoice(self.voice.as_deref());
            self.synth.writeUtterance_toBufferCallback(&words, RcBlock::as_ptr(&nobody));
        }
    }

    pub(super) fn say(&self, words: &str, reading: u64) {
        let tell = self.tell.clone();
        // The voice comes by hundredths of a second. The end is told more than once.
        let (kept, done) = (RefCell::new(Vec::new()), Cell::new(false));
        let sound = RcBlock::new(move |sound: NonNull<AVAudioBuffer>| {
            // SAFETY: the buffer lives as long as this call.
            let (samples, rate) = unsafe { samples(sound.as_ref()) };
            let ended = samples.is_empty();
            let mut kept = kept.borrow_mut();
            kept.extend(samples);
            if done.get() || !ended && kept.len() < PART {
                return;
            }
            done.set(ended);
            tell.send(Msg::Voice { reading, samples: std::mem::take(&mut *kept), rate, ended }).ok();
        });
        // SAFETY: the system copies the block and keeps the words.
        unsafe {
            let words = AVSpeechUtterance::speechUtteranceWithString(&NSString::from_str(words));
            words.setVoice(self.voice.as_deref());
            self.synth.writeUtterance_toBufferCallback(&words, RcBlock::as_ptr(&sound));
        }
    }

    pub(super) fn stop(&mut self) {
        // SAFETY: a new one has nothing left to say.
        unsafe {
            self.synth.stopSpeakingAtBoundary(AVSpeechBoundary::Immediate);
            self.synth = AVSpeechSynthesizer::new();
        }
        self.warm();
    }
}

/// The first channel of what the voice says.
///
/// # Safety
/// `sound` must be whole.
unsafe fn samples(sound: &AVAudioBuffer) -> (Vec<f32>, f64) {
    let Some(sound) = sound.downcast_ref::<AVAudioPCMBuffer>() else { return (Vec::new(), 0.0) };
    // SAFETY: the pointers cover `frameLength` frames, `stride` apart.
    unsafe {
        let (count, step) = (sound.frameLength() as usize, sound.stride());
        let rate = sound.format().sampleRate();
        let (float, short, long) = (sound.floatChannelData(), sound.int16ChannelData(), sound.int32ChannelData());
        let samples = if !float.is_null() {
            (0..count).map(|at| *(*float).as_ptr().add(at * step)).collect()
        } else if !short.is_null() {
            (0..count).map(|at| f32::from(*(*short).as_ptr().add(at * step)) / 32_768.0).collect()
        } else if !long.is_null() {
            (0..count).map(|at| *(*long).as_ptr().add(at * step) as f32 / 2_147_483_648.0).collect()
        } else {
            Vec::new()
        };
        (samples, rate)
    }
}
