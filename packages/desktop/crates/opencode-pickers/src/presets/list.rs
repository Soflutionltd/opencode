//! Favorites, Recent, then every model by account. Keep them together so the full catalog
//! is reachable without switching views (`packages/app/src/providers/models/preset-menu.tsx`).

use std::collections::HashSet;

use super::actions::ops;
use super::state::{
    Entry, Heading, Row, RowKind, ValidPreset, by_provider, group_rows, listed_models, model_row,
    model_row_with_prefix, remembered_speed,
};
use super::Preset;
use crate::{PickerHost, Pickers};

/// Prefix for models in the provider groups.
pub const CATALOG: &str = "all:";

/// Recent rows: few enough that the first account's models show under them without scrolling.
const RECENT_ROWS: usize = 3;

#[inline(never)]
fn recent_at_open_ops(s: &dyn ops::PresetOps) -> Vec<String> {
    let pk = s.pickers();
    let favorites = ops::valid_presets(s);
    let now = ops::current_preset(s);
    let starred: HashSet<&str> = favorites.iter().map(|f| f.model.key.as_ref()).collect();
    let mut out: Vec<String> = Vec::with_capacity(RECENT_ROWS);
    if let Some(key) = now.map(|preset| preset.key())
        && !starred.contains(key.as_str())
    {
        out.push(key);
    }
    for key in &pk.prefs.recent {
        if out.len() >= RECENT_ROWS {
            break;
        }
        let key = pk.standard_key(key);
        let listed = pk.catalog.models.find_key(&key).is_some_and(|m| !m.is_speed() && pk.visible(m));
        if listed && !starred.contains(key.as_str()) && !out.contains(&key) {
            out.push(key);
        }
    }
    out
}

/// The models Recent lists, as the menu opens: the model in use when no favorite is it, then the
/// models used last that are not starred.
#[inline]
pub fn recent_at_open<S: PickerHost>(s: &S) -> Vec<String> {
    recent_at_open_ops(s)
}

/// The list with nothing typed: Favorites, Recent, then every model by account.
pub(super) fn entries<'a>(
    pk: &'a Pickers,
    agent: &str,
    now: Option<Preset>,
    valid: &[ValidPreset<'a>],
) -> Vec<Entry<'a>> {
    let mut listed_keys = HashSet::new();
    let favorites: Vec<Row<'a>> = valid
        .iter()
        .filter(|entry| listed_keys.insert(entry.model.key.as_ref()))
        .map(|entry| Row {
            kind: RowKind::Preset(entry.index),
            id: format!("preset:{}", entry.index),
            preset: now.as_ref().filter(|cur| cur.same_model(&entry.preset)).unwrap_or(&entry.preset).clone(),
            model: entry.model,
        })
        .collect();
    let mut recent: Vec<Row<'a>> = Vec::new();
    for key in &pk.preset_menu.recent {
        let Some(model) = pk.catalog.models.find_key(key).filter(|m| !m.is_speed()) else { continue };
        let in_use = now.as_ref().is_some_and(|now| now.key() == *key);
        if !listed_keys.insert(model.key.as_ref()) {
            continue;
        }
        let mut row = model_row(pk, agent, model, remembered_speed(pk, key));
        if in_use
            && !pk.preset_menu.tweak.contains_key(&row.id)
            && let Some(now) = &now
        {
            row.preset = now.clone();
        }
        recent.push(row);
    }

    let mut out = Vec::new();
    if !favorites.is_empty() {
        out.push(Entry::Section {
            heading: Heading::Favorites,
            label: opencode_i18n::t!("model.presets.view.presets").to_owned(),
            rows: favorites,
        });
    }
    if !recent.is_empty() {
        out.push(Entry::Section {
            heading: Heading::Recent,
            label: opencode_i18n::t!("dialog.model.recent").to_owned(),
            rows: recent,
        });
    }

    let mut listed = by_provider(pk, &[], listed_models(pk));
    // OpenCode's free models last, as the model dialog lists them (`opencode#66847`): their
    // provider is the Console's own, whose first model by name would else decide which leads.
    listed.sort_by_key(|model| model.free());
    let models: Vec<Row<'a>> = listed
        .into_iter()
        .filter(|model| listed_keys.insert(model.key.as_ref()))
        .map(|model| model_row_with_prefix(pk, agent, model, remembered_speed(pk, &model.key), CATALOG))
        .collect();
    out.extend(group_rows(pk, models));

    out
}
