//! The catalog of skills, MCP servers and plugins the app shows. It is made once a day by the program
//! of this crate, and the service reads it.
#![forbid(unsafe_code)]
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Raised when an older app could not read what is written.
pub const VERSION: u32 = 1;

#[derive(Serialize, Deserialize, Default)]
pub struct Catalog {
    pub version: u32,
    /// When it was made, in seconds.
    pub made: u64,
    pub repositories: Vec<Repository>,
    pub items: Vec<Item>,
}

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Repository {
    pub name: String,
    pub stars: u32,
    /// The day of the last change, as `2026-12-27`.
    pub pushed: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    /// The picture of its owner.
    pub icon: String,
    /// What the files are read at.
    pub commit: String,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Skill,
    Mcp,
    Plugin,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Category {
    Design,
    Testing,
    Security,
    Data,
    Cloud,
    Writing,
    Development,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Item {
    pub kind: Kind,
    /// Unique among those of its kind.
    pub id: String,
    pub name: String,
    pub about: String,
    pub category: Category,
    /// Its place in `repositories`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<usize>,
    /// Who publishes it, when the repository does not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publisher: Option<String>,
    /// Its picture, when it is not the one of the repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Published by who makes the product.
    #[serde(default, skip_serializing_if = "is_false")]
    pub official: bool,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub installs: u32,
    /// Installs of each of the last weeks, the oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub weeks: Vec<u32>,
    /// Changes when one of its files does.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub revision: String,
    /// How many of its files are programs.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub scripts: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<Server>,
}

/// How a server is reached.
#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Server {
    /// Its name in the settings, unless the user has one of that name.
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// The program and its arguments, run on this computer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub command: Vec<String>,
    /// What it needs from the user first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<Need>,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Need {
    /// The variable, or the header of a remote one.
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub about: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub secret: bool,
    /// Written before what the user gives.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub prefix: String,
}

/// The files of the skills and of the plugins, by the identifier of their item. Read once one is opened.
#[derive(Serialize, Deserialize, Default)]
pub struct Files {
    pub version: u32,
    pub made: u64,
    pub items: BTreeMap<String, Folder>,
}

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Folder {
    /// Where it is in its repository. Empty for the whole of it.
    pub path: String,
    /// Under that folder, with their sizes.
    pub files: Vec<(String, u32)>,
}

fn is_false(value: &bool) -> bool {
    !value
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}
