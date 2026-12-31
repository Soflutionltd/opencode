//! Safe, thread-local access to sentence models already installed on macOS.
#![cfg(target_os = "macos")]
use objc2::rc::{Retained, autoreleasepool};
use objc2_foundation::NSString;
use objc2_natural_language::{NLDistanceType, NLEmbedding, NLLanguageRecognizer};

pub struct Similarity {
    model: Retained<NLEmbedding>,
    query: Retained<NSString>,
}

impl Similarity {
    pub fn local(query: &str) -> Option<Self> {
        autoreleasepool(|_| {
            let query = NSString::from_str(query);
            // SAFETY: immutable retained framework strings remain live through both calls.
            let model = unsafe {
                let language = NLLanguageRecognizer::dominantLanguageForString(&query)?;
                NLEmbedding::sentenceEmbeddingForLanguage(&language)?
            };
            Some(Self { model, query })
        })
    }
    pub fn score(&self, text: &str) -> f64 {
        autoreleasepool(|_| {
            let sample = NSString::from_str(text);
            // SAFETY: both immutable inputs and the embedding are retained on this worker;
            // cosine is the distance type supported by sentence embeddings.
            let distance = unsafe {
                self.model.distanceBetweenString_andString_distanceType(
                    &self.query,
                    &sample,
                    NLDistanceType::Cosine,
                )
            };
            if distance.is_finite() {
                (1. - distance).clamp(0., 1.)
            } else {
                0.
            }
        })
    }
}
