//! Exports the provider marks and file badges that `opencode-web` leaves out
//! (`rune-theme-opencode/slim-web-icons`), as `register_provider_icons_json` and
//! `register_file_icons_json` read them, after the checks of its `pack.rs`.
use super::{svg, text, write};
use crate::repo::Failed;
use serde_json::{Map, Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};
use syn::{Expr, Item, Lit};

const MAX_JSON: usize = 2 * 1024 * 1024;
const MAX_LEAKED: usize = 2 * 1024 * 1024;
const MAX_NAME: usize = 128;
const MAX_ICONS: usize = 1024;
const MAX_MAPPINGS: usize = 2048;
const MAX_VIEW: f64 = 16_384.0;
const MAX_ALIASES: usize = 64;
/// What an `Icon` takes on 64 bits, more than on the web.
const ICON: usize = 40;
const CORE_FILES: [&str; 3] = ["document", "folder", "folder-open"];

struct Icon {
    name: String,
    view: f64,
    body: String,
}

/// A generated catalog: its icons, and its lists by whether they are in the full version.
struct Catalog {
    icons: HashMap<String, Icon>,
    lists: HashMap<(bool, String), Vec<Expr>>,
}

fn string(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Lit(own) => match &own.lit {
            Lit::Str(own) => Some(own.value()),
            Lit::ByteStr(own) => String::from_utf8(own.value()).ok(),
            _ => None,
        },
        _ => None,
    }
}

fn number(expr: &Expr) -> Option<f64> {
    match expr {
        Expr::Lit(own) => match &own.lit {
            Lit::Float(own) => own.base10_parse().ok(),
            Lit::Int(own) => own.base10_parse().ok(),
            _ => None,
        },
        _ => None,
    }
}

/// The last part of a path, or of a reference to one.
fn ident(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Path(own) => Some(own.path.segments.last()?.ident.to_string()),
        Expr::Reference(own) => ident(&own.expr),
        _ => None,
    }
}

fn collect<'a>(
    items: &'a [Item],
    full: bool,
    found: &mut Vec<(bool, String, &'a Expr)>,
    bodies: &mut HashMap<String, String>,
) {
    for item in items {
        match item {
            Item::Static(own) => found.push((full, own.ident.to_string(), &own.expr)),
            Item::Const(own) => found.push((full, own.ident.to_string(), &own.expr)),
            Item::Mod(own) => {
                let items = own.content.as_ref().map(|(_, items)| items.as_slice());
                collect(items.unwrap_or_default(), true, found, bodies);
            }
            Item::Macro(own) if own.mac.path.is_ident("static_body") => {
                let parts = syn::punctuated::Punctuated::<Expr, syn::Token![,]>::parse_terminated;
                if let Ok(parts) = own.mac.parse_body_with(parts)
                    && let Some((name, body)) = ident(&parts[0]).zip(parts.get(1).and_then(string))
                {
                    bodies.insert(name, body);
                }
            }
            _ => {}
        }
    }
}

impl Catalog {
    fn read(path: &Path) -> Result<Self, Failed> {
        let failed = |what: String| format!("{}: {what}", path.display());
        let file = syn::parse_file(&text(path)?).map_err(|error| failed(error.to_string()))?;
        let (mut found, mut bodies) = (Vec::new(), HashMap::new());
        collect(&file.items, false, &mut found, &mut bodies);
        for (_, name, expr) in &found {
            if let Some(text) = string(expr) {
                bodies.insert(name.clone(), text);
            }
        }
        let mut own = Self {
            icons: HashMap::new(),
            lists: HashMap::new(),
        };
        for (full, name, expr) in found {
            let inner = if let Expr::Reference(own) = expr {
                &*own.expr
            } else {
                expr
            };
            if let Expr::Array(list) = inner {
                own.lists
                    .insert((full, name), list.elems.iter().cloned().collect());
            } else if let Expr::Struct(icon) = expr
                && icon.path.is_ident("Icon")
            {
                let field = |wanted: &str| {
                    let is = |own: &&syn::FieldValue| matches!(&own.member, syn::Member::Named(name) if name == wanted);
                    icon.fields.iter().find(is).map(|own| &own.expr)
                };
                let body =
                    |expr: &Expr| string(expr).or_else(|| bodies.get(&ident(expr)?).cloned());
                let icon = field("name")
                    .and_then(string)
                    .zip(field("view").and_then(number));
                let icon = icon.zip(field("body").and_then(body));
                let ((title, view), body) =
                    icon.ok_or_else(|| failed(format!("{name} is not a whole icon")))?;
                own.icons.insert(
                    name,
                    Icon {
                        name: title,
                        view,
                        body,
                    },
                );
            }
        }
        Ok(own)
    }

    fn list(&self, full: bool, name: &str) -> Result<&[Expr], Failed> {
        let list = self
            .lists
            .get(&(full, name.to_owned()))
            .filter(|own| !own.is_empty());
        list.map(Vec::as_slice)
            .ok_or_else(|| format!("the catalog has no {name}"))
    }

    fn icon(&self, expr: &Expr) -> Result<&Icon, Failed> {
        let name = ident(expr).ok_or("an entry is not an icon")?;
        self.icons
            .get(&name)
            .ok_or_else(|| format!("unknown icon {name}"))
    }

    /// The parts of each entry of a list of tuples.
    fn rows(&self, name: &str) -> Result<Vec<Vec<&Expr>>, Failed> {
        let rows = self.list(true, name)?.iter().map(|expr| match expr {
            Expr::Tuple(own) => Ok(own.elems.iter().collect()),
            _ => Err(format!("{name}: an entry is not a tuple")),
        });
        rows.collect()
    }
}

fn named(name: &str) -> Result<&str, Failed> {
    let fits = !name.is_empty() && name.len() <= MAX_NAME && name.to_lowercase().len() <= MAX_NAME;
    fits.then_some(name)
        .ok_or_else(|| format!("{name:?} has an invalid length"))
}

/// What the pack holds of an icon.
fn drawn(icon: &Icon) -> Result<Value, Failed> {
    if !(icon.view > 0.0 && icon.view <= MAX_VIEW) {
        return Err(format!(
            "icon {:?} has an invalid view {}",
            icon.name, icon.view
        ));
    }
    let body = svg::compact(&icon.body, icon.view);
    svg::check(&body).map_err(|error| format!("icon {:?} {error}", icon.name))?;
    let view = if icon.view.fract() == 0.0 {
        json!(icon.view as u32)
    } else {
        json!(icon.view)
    };
    Ok(json!({ "view": view, "body": body }))
}

/// The JSON of a pack that stays within what the page keeps.
fn pack(what: &str, icons: &Map<String, Value>, whole: &Value) -> Result<String, Failed> {
    let body = |own: &Value| own["body"].as_str().map_or(0, str::len);
    let leaked = icons
        .iter()
        .map(|(name, own)| name.len() + body(own) + ICON)
        .sum::<usize>();
    let json = whole.to_string();
    for (kind, count, most) in [
        ("icons", icons.len(), MAX_ICONS),
        ("kept bytes", leaked, MAX_LEAKED),
        ("bytes", json.len(), MAX_JSON),
    ] {
        if count == 0 || count > most {
            return Err(format!(
                "the pack of {what} has {count} {kind}, out of 1 to {most}"
            ));
        }
    }
    Ok(json)
}

fn providers(catalog: &Catalog) -> Result<(String, usize, usize), Failed> {
    let core = catalog
        .list(false, "NAMES")?
        .iter()
        .filter_map(string)
        .collect::<HashSet<_>>();
    let mut icons = Map::new();
    for row in catalog.rows("EXTRA_ICONS")? {
        let [icon, alias] = row[..] else {
            return Err("EXTRA_ICONS: an entry is not a pair".into());
        };
        let icon = catalog.icon(icon)?;
        let own = match alias {
            Expr::Call(own) => {
                let target = own.args.first().and_then(string);
                let target = target.ok_or("EXTRA_ICONS: an alias is not a text")?;
                Value::String(named(&target)?.to_owned())
            }
            _ if ident(alias).is_some_and(|own| own == "None") => drawn(icon)?,
            _ => {
                return Err(format!(
                    "EXTRA_ICONS: {} is neither drawn nor an alias",
                    icon.name
                ));
            }
        };
        if icons.insert(named(&icon.name)?.to_owned(), own).is_some() {
            return Err(format!("EXTRA_ICONS: {} is there twice", icon.name));
        }
    }
    // Each alias ends at a drawing.
    for name in icons.keys() {
        let (mut at, mut steps) = (name.as_str(), 0);
        while let Some(Value::String(next)) =
            icons.get(at).filter(|_| !core.contains(at) || steps == 0)
        {
            (at, steps) = (next, steps + 1);
            if steps > MAX_ALIASES {
                return Err(format!("the aliases of {name} do not end"));
            }
        }
        if !icons.contains_key(at) && !core.contains(at) {
            return Err(format!("{name} is an alias of {at}, which is unknown"));
        }
    }
    let drawn = icons.values().filter(|own| own.is_object()).count();
    let json = pack("providers", &icons, &json!(icons))?;
    Ok((json, drawn, icons.len() - drawn))
}

/// The JSON, then how many icons, names, extensions and folders it has.
fn files(catalog: &Catalog) -> Result<(String, [usize; 4]), Failed> {
    let mut icons = Map::new();
    for own in catalog.list(true, "ALL")? {
        let icon = catalog.icon(own)?;
        if CORE_FILES.contains(&icon.name.as_str()) {
            continue;
        }
        if icons
            .insert(named(&icon.name)?.to_owned(), drawn(icon)?)
            .is_some()
        {
            return Err(format!("ALL: {} is there twice", icon.name));
        }
    }
    let table = |list: &str, width: usize| {
        let mut table = Map::new();
        let rows = catalog.rows(list)?;
        for row in &rows {
            let key = string(row[0]).ok_or_else(|| format!("{list}: a key is not a text"))?;
            let targets = row[1..].iter().map(|own| {
                let name = catalog.icon(own)?.name.as_str();
                let known = icons.contains_key(name) || CORE_FILES.contains(&name);
                known
                    .then(|| json!(name))
                    .ok_or_else(|| format!("{list}: {name} is unknown"))
            });
            let mut targets = targets.collect::<Result<Vec<_>, Failed>>()?;
            if targets.len() != width {
                return Err(format!("{list}: {key} has {} icons", targets.len()));
            }
            let own = if width == 1 {
                targets.remove(0)
            } else {
                targets.into()
            };
            table.insert(named(&key)?.to_owned(), own);
        }
        Ok::<_, Failed>((table, rows.len()))
    };
    let (names, extensions, folders) = (
        table("FILE_NAMES", 1)?,
        table("EXTENSIONS", 1)?,
        table("FOLDER_NAMES", 2)?,
    );
    let counts = [icons.len(), names.1, extensions.1, folders.1];
    if counts[1..].iter().sum::<usize>() > MAX_MAPPINGS {
        return Err(format!(
            "the pack of files has more than {MAX_MAPPINGS} mappings"
        ));
    }
    let whole = json!({
        "icons": icons,
        "fileNames": names.0,
        "fileExtensions": extensions.0,
        "folderNames": folders.0,
    });
    Ok((pack("files", &icons, &whole)?, counts))
}

pub fn run(theme: &Path, out: &Path) -> Result<(), Failed> {
    let read = |name: &str| Catalog::read(&theme.join("src").join(name).join("catalog.rs"));
    let (provider, drawn, aliases) = providers(&read("provider_icons")?)?;
    let (file, [icons, names, extensions, folders]) = files(&read("file_icons")?)?;
    std::fs::create_dir_all(out).map_err(|error| format!("{}: {error}", out.display()))?;
    write(&out.join("provider-icons.json"), &provider)?;
    write(&out.join("file-icons.json"), &file)?;
    println!(
        "web icons: provider {} ({drawn} defs + {aliases} aliases, {} bytes), file {icons} icons + {} mappings ({names} names, {extensions} exts, {folders} folders, {} bytes)",
        drawn + aliases,
        provider.len(),
        names + extensions + folders,
        file.len()
    );
    Ok(())
}
