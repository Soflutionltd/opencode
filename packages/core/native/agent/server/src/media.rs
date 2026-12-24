use super::Store;
use rusqlite::{Error, OptionalExtension, Result};
use std::io::Read;

pub struct Media {
    pub mime: String,
    pub bytes: Vec<u8>,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

impl Store {
    pub fn media(&self, hash: &str) -> Result<Option<Media>> {
        if hash.len() != 64
            || !hash
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Ok(None);
        }
        let current = self
            .0
            .prepare_cached(
                "SELECT mime,width,height FROM blob_v2 b WHERE hash=? AND EXISTS
            (SELECT 1 FROM blob_ref_v2 r WHERE r.blob_id=b.id) LIMIT 1",
            )?
            .query_row([hash], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?;
        if let Some((mime, width, height)) = current
            && let Some(mut file) = self.blob_file(hash)?
        {
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes)
                .map_err(|_| Error::InvalidQuery)?;
            return Ok(Some(Media {
                mime,
                width,
                height,
                bytes,
            }));
        }
        self.0
            .prepare_cached(
                "SELECT mime,width,height,data FROM blob b WHERE hash=? AND EXISTS
            (SELECT 1 FROM blob_ref r WHERE r.hash=b.hash) LIMIT 1",
            )?
            .query_row([hash], |r| {
                Ok(Media {
                    mime: r.get(0)?,
                    width: r.get(1)?,
                    height: r.get(2)?,
                    bytes: r.get(3)?,
                })
            })
            .optional()
    }
}
