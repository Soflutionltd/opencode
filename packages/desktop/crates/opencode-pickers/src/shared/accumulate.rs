//! Speed-variant lookup index construction for [`ParsedModels`].

use std::collections::HashMap;

use super::{ParsedModels, cmp_key_parts};

impl ParsedModels {
    pub(super) fn rebuild_speed_index(&mut self) {
        self.speeds_by_base.clear();
        for m in self.models.iter_mut() {
            m.set_is_speed(false);
        }
        if self.speeds.is_empty() {
            return;
        }
        let mut hits: Vec<(usize, usize)> = Vec::new();
        for (idx, m) in self.models.iter().enumerate() {
            let Some(sp) = self.speeds.get(m.key.as_ref()) else { continue };
            let provider = m.provider();
            if let Ok(pos) = self
                .by_key
                .binary_search_by(|&i| cmp_key_parts(&self.models[i as usize].key, provider, &sp.base))
            {
                let base = self.by_key[pos] as usize;
                if base != idx {
                    hits.push((idx, base));
                }
            }
        }
        let mut grouped: HashMap<Box<str>, Vec<u32>> = HashMap::new();
        for (idx, base) in hits {
            // A visible tier can belong to a base superseded by a newer release in its family.
            if !self.models[idx].hidden() {
                self.models[base].set_hidden(false);
            }
            self.models[idx].set_is_speed(true);
            if let Ok(u) = u32::try_from(idx) {
                grouped.entry(self.models[base].key.clone()).or_default().push(u);
            }
        }
        self.speeds_by_base = grouped.into_iter().map(|(k, v)| (k, v.into_boxed_slice())).collect();
        self.speeds_by_base.shrink_to_fit();
    }
}
