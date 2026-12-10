use std::collections::HashMap;

use anyhow::{Result, bail};
use chrono::{Days, NaiveDate};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::config::{AssetType, DateRange, IdSet, Rule, TextMatch, Visibility};

#[derive(Debug, Default)]
pub struct Lookup {
    pub people: HashMap<String, Vec<String>>,
    pub tags: HashMap<String, Vec<String>>,
    pub albums: HashMap<String, Vec<String>>,
}

impl Lookup {
    pub fn insert(map: &mut HashMap<String, Vec<String>>, name: &str, id: &str) {
        if !name.is_empty() {
            map.entry(name.to_owned()).or_default().push(id.to_owned());
        }
    }
}

#[derive(Debug, PartialEq)]
pub struct Compiled {
    pub filter: Value,
    pub exact_people: Option<usize>,
}

const DEFAULT_VISIBILITY: [Visibility; 2] = [Visibility::Timeline, Visibility::Archive];

pub fn compile(rule: &Rule, lookup: &Lookup) -> Result<Compiled> {
    let mut filter = fields(rule, lookup)?;

    let visibility = rule.visibility.as_deref().unwrap_or(&DEFAULT_VISIBILITY);
    let visibility: Vec<&str> = visibility.iter().map(|v| visibility_str(*v)).collect();
    filter.insert("visibility".into(), json!({ "in": visibility }));

    if !rule.any.is_empty() {
        let branches = rule
            .any
            .iter()
            .map(|b| fields(b, lookup).map(Value::Object))
            .collect::<Result<Vec<_>>>()?;
        filter.insert("or".into(), Value::Array(branches));
    }

    let exact_people = rule
        .people
        .as_ref()
        .filter(|p| p.exact)
        .map(|p| p.all.len());

    Ok(Compiled {
        filter: Value::Object(filter),
        exact_people,
    })
}

fn fields(rule: &Rule, lookup: &Lookup) -> Result<Map<String, Value>> {
    let mut f = Map::new();

    if let Some(set) = &rule.people {
        f.insert("personIds".into(), ids(set, &lookup.people, "person")?);
    }
    if let Some(set) = &rule.tags {
        f.insert("tagIds".into(), ids(set, &lookup.tags, "tag")?);
    }
    if let Some(set) = &rule.albums {
        f.insert("albumIds".into(), ids(set, &lookup.albums, "album")?);
    }
    for (key, value) in [
        ("country", &rule.country),
        ("state", &rule.state),
        ("city", &rule.city),
    ] {
        if let Some(v) = value {
            f.insert(key.into(), json!({ "in": v.to_vec() }));
        }
    }
    for (key, value) in [
        ("originalPath", &rule.path),
        ("originalFileName", &rule.filename),
        ("description", &rule.description),
    ] {
        if let Some(m) = value {
            f.insert(key.into(), text(m));
        }
    }
    if let Some(fav) = rule.favorite {
        f.insert("isFavorite".into(), json!({ "eq": fav }));
    }
    if let Some(t) = rule.asset_type {
        f.insert("type".into(), json!({ "eq": asset_type_str(t) }));
    }
    if let Some(range) = &rule.taken {
        f.insert("takenAt".into(), dates(range));
    }
    if let Some(r) = &rule.rating {
        let mut o = Map::new();
        if let Some(min) = r.min {
            o.insert("gte".into(), min.into());
        }
        if let Some(max) = r.max {
            o.insert("lte".into(), max.into());
        }
        f.insert("rating".into(), Value::Object(o));
    }
    if let Some(raw) = &rule.raw {
        for (k, v) in raw {
            if f.contains_key(k) {
                bail!("raw.{k} conflicts with a field set elsewhere in the same rule");
            }
            f.insert(k.clone(), v.clone());
        }
    }
    Ok(f)
}

fn ids(set: &IdSet, map: &HashMap<String, Vec<String>>, kind: &str) -> Result<Value> {
    let mut o = Map::new();
    for (key, items) in [("all", &set.all), ("any", &set.any), ("none", &set.none)] {
        if !items.is_empty() {
            let resolved = items
                .iter()
                .map(|i| resolve(i, map, kind))
                .collect::<Result<Vec<_>>>()?;
            o.insert(key.into(), json!(resolved));
        }
    }
    Ok(Value::Object(o))
}

fn resolve(item: &str, map: &HashMap<String, Vec<String>>, kind: &str) -> Result<String> {
    if let Ok(id) = Uuid::parse_str(item) {
        return Ok(id.hyphenated().to_string());
    }
    match map.get(item).map(Vec::as_slice) {
        Some([id]) => Ok(id.clone()),
        Some(many) if many.len() > 1 => {
            bail!(
                "{kind} {item:?} is ambiguous ({} matches), use the id instead",
                many.len()
            )
        }
        _ => bail!("{kind} {item:?} not found in Immich"),
    }
}

fn text(m: &TextMatch) -> Value {
    if let Some(s) = &m.contains {
        json!({ "like": format!("%{s}%") })
    } else if let Some(s) = &m.starts_with {
        json!({ "startsWith": s })
    } else if let Some(s) = &m.ends_with {
        json!({ "endsWith": s })
    } else {
        json!({ "like": m.like })
    }
}

fn dates(range: &DateRange) -> Value {
    let ts = |d: NaiveDate| format!("{d}T00:00:00.000Z");
    let mut o = Map::new();
    if let Some(from) = range.from {
        o.insert("gte".into(), ts(from).into());
    }
    if let Some(to) = range.to {
        let next = to.checked_add_days(Days::new(1)).unwrap_or(to);
        o.insert("lt".into(), ts(next).into());
    }
    Value::Object(o)
}

fn asset_type_str(t: AssetType) -> &'static str {
    match t {
        AssetType::Image => "IMAGE",
        AssetType::Video => "VIDEO",
        AssetType::Audio => "AUDIO",
        AssetType::Other => "OTHER",
    }
}

fn visibility_str(v: Visibility) -> &'static str {
    match v {
        Visibility::Timeline => "timeline",
        Visibility::Archive => "archive",
        Visibility::Hidden => "hidden",
        Visibility::Locked => "locked",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use pretty_assertions::assert_eq;

    const ME: &str = "3364d441-320f-45a3-b6f3-7492b267bddd";
    const HER: &str = "abd50b9e-e499-4dbd-8b23-cec844a148a5";

    fn lookup() -> Lookup {
        let mut l = Lookup::default();
        Lookup::insert(&mut l.people, "Ja", ME);
        Lookup::insert(&mut l.people, "Ona", HER);
        Lookup::insert(
            &mut l.people,
            "Kuba",
            "11111111-1111-4111-8111-111111111111",
        );
        Lookup::insert(
            &mut l.people,
            "Kuba",
            "22222222-2222-4222-8222-222222222222",
        );
        Lookup::insert(
            &mut l.tags,
            "Rodzina/Wyjazdy",
            "33333333-3333-4333-8333-333333333333",
        );
        l
    }

    fn compile_one(toml: &str) -> Result<Compiled> {
        let config = Config::parse(toml)?;
        compile(&config.albums[0].rule, &lookup())
    }

    #[test]
    fn people_by_name_and_id() {
        let c = compile_one(&format!(
            r#"
            [[album]]
            name = "x"
            match.people = {{ all = ["Ja", "{HER}"], exact = true }}
            "#
        ))
        .unwrap();
        assert_eq!(
            c,
            Compiled {
                filter: json!({
                    "personIds": { "all": [ME, HER] },
                    "visibility": { "in": ["timeline", "archive"] },
                }),
                exact_people: Some(2),
            }
        );
    }

    #[test]
    fn full_rule() {
        let c = compile_one(
            r#"
            [[album]]
            name = "x"
            [album.match]
            country = ["Thailand", "Laos"]
            city = "Bangkok"
            favorite = true
            type = "image"
            taken = { from = 2022-07-20, to = 2022-08-25 }
            path = { contains = "Football" }
            rating = { min = 4 }
            tags = { any = ["Rodzina/Wyjazdy"] }
            visibility = ["timeline"]
            raw = { make = { eq = "FUJIFILM" } }
            "#,
        )
        .unwrap();
        assert_eq!(
            c.filter,
            json!({
                "country": { "in": ["Thailand", "Laos"] },
                "city": { "in": ["Bangkok"] },
                "isFavorite": { "eq": true },
                "type": { "eq": "IMAGE" },
                "takenAt": { "gte": "2022-07-20T00:00:00.000Z", "lt": "2022-08-26T00:00:00.000Z" },
                "originalPath": { "like": "%Football%" },
                "rating": { "gte": 4 },
                "tagIds": { "any": ["33333333-3333-4333-8333-333333333333"] },
                "make": { "eq": "FUJIFILM" },
                "visibility": { "in": ["timeline"] },
            })
        );
        assert_eq!(c.exact_people, None);
    }

    #[test]
    fn any_branches_become_or() {
        let c = compile_one(
            r#"
            [[album]]
            name = "x"
            [album.match]
            people = { any = ["Ja"] }
            any = [
              { taken = { from = "2024-06-01", to = "2024-06-03" } },
              { taken = { from = 2025-01-15 } },
            ]
            "#,
        )
        .unwrap();
        assert_eq!(
            c.filter,
            json!({
                "personIds": { "any": [ME] },
                "visibility": { "in": ["timeline", "archive"] },
                "or": [
                    { "takenAt": { "gte": "2024-06-01T00:00:00.000Z", "lt": "2024-06-04T00:00:00.000Z" } },
                    { "takenAt": { "gte": "2025-01-15T00:00:00.000Z" } },
                ],
            })
        );
    }

    #[test]
    fn ambiguous_and_unknown_names() {
        let toml = |who: &str| {
            format!("[[album]]\nname = \"x\"\nmatch.people = {{ all = [\"{who}\"] }}\n")
        };
        let err = compile_one(&toml("Kuba")).unwrap_err().to_string();
        assert!(err.contains("ambiguous"), "{err}");
        let err = compile_one(&toml("Nikt")).unwrap_err().to_string();
        assert!(err.contains("not found"), "{err}");
    }

    #[test]
    fn raw_conflict() {
        let err = compile_one(
            r#"
            [[album]]
            name = "x"
            match = { favorite = true, raw = { isFavorite = { eq = false } } }
            "#,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("conflicts"), "{err}");
    }

    #[test]
    fn validation_errors() {
        let cases = [
            ("match = { peeple = { all = [\"Ja\"] } }", "unknown field"),
            (
                "match = { people = { any = [\"Ja\"], exact = true } }",
                "exact",
            ),
            (
                "match = { taken = { from = 2025-01-02, to = 2025-01-01 } }",
                "after",
            ),
            (
                "match = { path = { contains = \"a\", like = \"b\" } }",
                "exactly one",
            ),
            (
                "match = { any = [{ any = [{ favorite = true }] }] }",
                "nested",
            ),
            ("match = { rating = { min = 7 } }", "between 1 and 5"),
            ("match = { people = {} }", "at least one"),
        ];
        for (body, expected) in cases {
            let err = Config::parse(&format!("[[album]]\nname = \"x\"\n{body}\n")).unwrap_err();
            let msg = format!("{err:#}");
            assert!(msg.contains(expected), "{body}: {msg}");
        }
    }

    #[test]
    fn duplicate_album_names() {
        let err = Config::parse(
            "[[album]]\nname = \"x\"\nmatch.favorite = true\n[[album]]\nname = \"x\"\nmatch.favorite = false\n",
        )
        .unwrap_err();
        assert!(err.to_string().contains("twice"));
    }

    #[test]
    fn example_config_is_valid() {
        let config = Config::parse(include_str!("../albums.example.toml")).unwrap();
        assert!(!config.albums.is_empty());
    }
}
