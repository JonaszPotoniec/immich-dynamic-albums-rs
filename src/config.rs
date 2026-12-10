use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use chrono::NaiveDate;
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer};

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub sync: SyncConfig,
    #[serde(default, rename = "album")]
    pub albums: Vec<Album>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct SyncConfig {
    #[serde(with = "humantime_serde")]
    #[schemars(with = "String")]
    pub interval: Duration,
    #[serde(with = "humantime_serde")]
    #[schemars(with = "String")]
    pub start_delay: Duration,
    pub concurrency: usize,
    pub prune: bool,
}

impl Default for SyncConfig {
    fn default() -> Self {
        Self {
            interval: Duration::from_secs(24 * 3600),
            start_delay: Duration::ZERO,
            concurrency: 4,
            prune: true,
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Album {
    pub name: String,
    pub description: Option<String>,
    pub prune: Option<bool>,
    #[serde(rename = "match")]
    pub rule: Rule,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub people: Option<IdSet>,
    pub tags: Option<IdSet>,
    pub albums: Option<IdSet>,
    pub country: Option<OneOrMany>,
    pub state: Option<OneOrMany>,
    pub city: Option<OneOrMany>,
    pub path: Option<TextMatch>,
    pub filename: Option<TextMatch>,
    pub description: Option<TextMatch>,
    pub favorite: Option<bool>,
    #[serde(rename = "type")]
    pub asset_type: Option<AssetType>,
    pub taken: Option<DateRange>,
    pub rating: Option<NumRange>,
    pub visibility: Option<Vec<Visibility>>,
    #[serde(default)]
    pub any: Vec<Rule>,
    #[schemars(with = "Option<serde_json::Map<String, serde_json::Value>>")]
    pub raw: Option<serde_json::Map<String, serde_json::Value>>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct IdSet {
    #[serde(default)]
    pub all: Vec<String>,
    #[serde(default)]
    pub any: Vec<String>,
    #[serde(default)]
    pub none: Vec<String>,
    /// Only assets whose recognised people are exactly `all` (people only).
    #[serde(default)]
    pub exact: bool,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum OneOrMany {
    One(String),
    Many(Vec<String>),
}

impl OneOrMany {
    pub fn to_vec(&self) -> Vec<String> {
        match self {
            OneOrMany::One(s) => vec![s.clone()],
            OneOrMany::Many(v) => v.clone(),
        }
    }
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TextMatch {
    pub contains: Option<String>,
    pub starts_with: Option<String>,
    pub ends_with: Option<String>,
    /// SQL LIKE pattern, passed through as is.
    pub like: Option<String>,
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum AssetType {
    Image,
    Video,
    Audio,
    Other,
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Visibility {
    Timeline,
    Archive,
    Hidden,
    Locked,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DateRange {
    #[serde(default, deserialize_with = "de_date")]
    #[schemars(with = "Option<String>")]
    pub from: Option<NaiveDate>,
    /// Inclusive.
    #[serde(default, deserialize_with = "de_date")]
    #[schemars(with = "Option<String>")]
    pub to: Option<NaiveDate>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NumRange {
    pub min: Option<u8>,
    pub max: Option<u8>,
}

fn de_date<'de, D: Deserializer<'de>>(d: D) -> Result<Option<NaiveDate>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Input {
        Toml(toml::value::Datetime),
        Str(String),
    }
    let s = match Input::deserialize(d)? {
        Input::Toml(dt) => match (dt.date, dt.time) {
            (Some(date), None) => date.to_string(),
            _ => return Err(serde::de::Error::custom("expected a date like 2024-06-01")),
        },
        Input::Str(s) => s,
    };
    NaiveDate::parse_from_str(&s, "%Y-%m-%d")
        .map(Some)
        .map_err(|e| serde::de::Error::custom(format!("invalid date {s:?}: {e}")))
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        Self::parse(&text).with_context(|| format!("invalid config {}", path.display()))
    }

    pub fn parse(text: &str) -> Result<Self> {
        let config: Config = toml::from_str(text)?;
        config.validate()?;
        Ok(config)
    }

    fn validate(&self) -> Result<()> {
        if self.sync.concurrency == 0 {
            bail!("sync.concurrency must be at least 1");
        }
        let mut names = std::collections::HashSet::new();
        for album in &self.albums {
            if album.name.trim().is_empty() {
                bail!("album name must not be empty");
            }
            if !names.insert(album.name.as_str()) {
                bail!("album {:?} is defined twice", album.name);
            }
            album
                .rule
                .validate(true)
                .with_context(|| format!("album {:?}", album.name))?;
        }
        Ok(())
    }
}

impl Rule {
    fn validate(&self, top: bool) -> Result<()> {
        if !top && !self.any.is_empty() {
            bail!("`any` branches cannot be nested");
        }
        if !top && self.visibility.is_some() {
            bail!("`visibility` is only allowed at the top level of `match`");
        }
        if let Some(p) = &self.people {
            p.validate("people")?;
            if p.exact && (p.all.is_empty() || !p.any.is_empty()) {
                bail!("people.exact requires people.all and cannot be combined with people.any");
            }
            if p.exact && !top {
                bail!("people.exact is only allowed at the top level of `match`");
            }
        }
        for (name, set) in [("tags", &self.tags), ("albums", &self.albums)] {
            if let Some(s) = set {
                s.validate(name)?;
                if s.exact {
                    bail!("{name}.exact is not supported");
                }
            }
        }
        for (name, m) in [
            ("path", &self.path),
            ("filename", &self.filename),
            ("description", &self.description),
        ] {
            if let Some(m) = m {
                let n = [&m.contains, &m.starts_with, &m.ends_with, &m.like]
                    .iter()
                    .filter(|o| o.is_some())
                    .count();
                if n != 1 {
                    bail!("{name} needs exactly one of contains, starts_with, ends_with, like");
                }
            }
        }
        if let Some(DateRange {
            from: Some(f),
            to: Some(t),
        }) = &self.taken
            && f > t
        {
            bail!("taken.from ({f}) is after taken.to ({t})");
        }
        if let Some(r) = &self.rating {
            if r.min.is_none() && r.max.is_none() {
                bail!("rating needs min or max");
            }
            if [r.min, r.max]
                .into_iter()
                .flatten()
                .any(|v| !(1..=5).contains(&v))
            {
                bail!("rating values must be between 1 and 5");
            }
        }
        if let Some(v) = &self.visibility
            && v.is_empty()
        {
            bail!("visibility must not be empty");
        }
        for (i, branch) in self.any.iter().enumerate() {
            branch
                .validate(false)
                .with_context(|| format!("any[{i}]"))?;
        }
        Ok(())
    }
}

impl IdSet {
    fn validate(&self, name: &str) -> Result<()> {
        if self.all.is_empty() && self.any.is_empty() && self.none.is_empty() {
            bail!("{name} needs at least one of all, any, none");
        }
        Ok(())
    }
}
