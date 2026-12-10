use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use futures::stream::{self, StreamExt};
use serde_json::json;
use tracing::{info, warn};

use crate::config::{self, Config};
use crate::filter::{self, Lookup};
use crate::immich::{self, BulkResult, Immich};

const MIN_VERSION: (u64, u64) = (3, 2);

#[derive(Debug, Default)]
pub struct Summary {
    pub albums_ok: usize,
    pub albums_failed: usize,
}

pub async fn run(immich: &Immich, config: &Config, dry_run: bool) -> Result<Summary> {
    let v = immich.version().await.context("cannot reach Immich")?;
    info!("Immich {}.{}.{}", v.major, v.minor, v.patch);
    if (v.major, v.minor) < MIN_VERSION {
        bail!(
            "Immich {}.{} is too old, search filters need at least {}.{}",
            v.major,
            v.minor,
            MIN_VERSION.0,
            MIN_VERSION.1
        );
    }

    let (people, tags, albums) = tokio::try_join!(immich.people(), immich.tags(), immich.albums())?;
    let mut lookup = Lookup::default();
    for p in &people {
        Lookup::insert(&mut lookup.people, &p.name, &p.id);
    }
    for t in &tags {
        Lookup::insert(&mut lookup.tags, &t.value, &t.id);
    }
    let mut existing: HashMap<String, Vec<immich::Album>> = HashMap::new();
    for a in albums {
        Lookup::insert(&mut lookup.albums, &a.album_name, &a.id);
        existing.entry(a.album_name.clone()).or_default().push(a);
    }

    let lookup = Arc::new(lookup);
    let existing = Arc::new(existing);
    let results: Vec<(String, Result<()>)> = stream::iter(&config.albums)
        .map(|album| {
            let lookup = lookup.clone();
            let existing = existing.clone();
            async move {
                let prune = album.prune.unwrap_or(config.sync.prune);
                let res = sync_album(immich, album, &lookup, &existing, prune, dry_run).await;
                (album.name.clone(), res)
            }
        })
        .buffer_unordered(config.sync.concurrency)
        .collect()
        .await;

    let mut summary = Summary::default();
    for (name, res) in results {
        match res {
            Ok(()) => summary.albums_ok += 1,
            Err(e) => {
                summary.albums_failed += 1;
                warn!(album = %name, "sync failed: {e:#}");
            }
        }
    }
    Ok(summary)
}

async fn sync_album(
    immich: &Immich,
    album: &config::Album,
    lookup: &Lookup,
    existing: &HashMap<String, Vec<immich::Album>>,
    prune: bool,
    dry_run: bool,
) -> Result<()> {
    let compiled = filter::compile(&album.rule, lookup)?;
    tracing::debug!(album = %album.name, filter = %compiled.filter, "search filter");

    let mut matched = immich
        .search(&compiled.filter, compiled.exact_people.is_some())
        .await?;
    if let Some(n) = compiled.exact_people {
        matched.retain(|a| a.people == n);
    }
    let wanted: HashSet<String> = matched.into_iter().map(|a| a.id).collect();

    let target = match existing.get(&album.name).map(Vec::as_slice) {
        Some([a]) => Some(a.clone()),
        Some(many) if many.len() > 1 => bail!(
            "{} albums are named {:?}, rename the duplicates",
            many.len(),
            album.name
        ),
        _ => None,
    };

    let current: HashSet<String> = match &target {
        Some(a) => immich
            .search(&json!({ "albumIds": { "all": [a.id] } }), false)
            .await?
            .into_iter()
            .map(|a| a.id)
            .collect(),
        None => HashSet::new(),
    };

    let mut to_add: Vec<String> = wanted.difference(&current).cloned().collect();
    let mut to_remove: Vec<String> = if prune {
        current.difference(&wanted).cloned().collect()
    } else {
        Vec::new()
    };
    to_add.sort();
    to_remove.sort();

    info!(
        album = %album.name,
        matched = wanted.len(),
        current = current.len(),
        add = to_add.len(),
        remove = to_remove.len(),
        create = target.is_none(),
        dry_run,
    );
    if dry_run {
        return Ok(());
    }

    let album_id = match target {
        Some(a) => a.id,
        None => {
            let created = immich
                .create_album(&album.name, album.description.as_deref())
                .await?;
            info!(album = %album.name, id = %created.id, "created album");
            created.id
        }
    };
    if !to_remove.is_empty() {
        report(
            &album.name,
            "remove",
            immich.remove_assets(&album_id, &to_remove).await?,
        );
    }
    if !to_add.is_empty() {
        report(
            &album.name,
            "add",
            immich.add_assets(&album_id, &to_add).await?,
        );
    }
    Ok(())
}

fn report(album: &str, action: &str, results: Vec<BulkResult>) {
    let failed: Vec<_> = results.iter().filter(|r| !r.success).collect();
    if failed.is_empty() {
        return;
    }
    let mut reasons: HashMap<&str, usize> = HashMap::new();
    for r in &failed {
        *reasons
            .entry(r.error.as_deref().unwrap_or("unknown"))
            .or_default() += 1;
    }
    warn!(album, action, failed = failed.len(), first = %failed[0].id, ?reasons, "some assets were rejected");
}
