//! Jaquettes de films via TMDB (The Movie Database).
//!
//! Le guide XMLTV ne fournit presque que des photos horizontales. Si une clé
//! TMDB est présente dans `~/.epgtv/tmdb_key.txt`, les affiches sont cherchées
//! en arrière-plan (titre + année) et mémorisées dans `~/.epgtv/affiches.tsv`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};

use crate::epg::{app_dir, Programme};

const IMAGE_BASE: &str = "https://image.tmdb.org/t/p/w342";

pub enum Poster {
    Found(String),
    /// Recherche en cours, ou pas de clé, ou film introuvable.
    Unavailable,
}

pub struct Posters {
    enabled: bool,
    /// clé « titre|année » → URL de l'affiche (None : introuvable).
    cache: HashMap<String, Option<String>>,
    requested: HashSet<String>,
    to_worker: Option<Sender<(String, String, String)>>,
    from_worker: Option<Receiver<(String, Option<String>)>>,
}

fn key_path() -> PathBuf {
    app_dir().join("tmdb_key.txt")
}

fn cache_path() -> PathBuf {
    app_dir().join("affiches.tsv")
}

fn cache_key(p: &Programme) -> String {
    format!("{}|{}", p.title.trim().to_lowercase(), p.year)
}

impl Posters {
    pub fn new(ctx: &egui::Context) -> Self {
        let key = fs::read_to_string(key_path())
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let mut cache = HashMap::new();
        if let Ok(content) = fs::read_to_string(cache_path()) {
            for line in content.lines() {
                let mut parts = line.splitn(2, '\t');
                if let (Some(k), Some(v)) = (parts.next(), parts.next()) {
                    let url = (!v.is_empty()).then(|| v.to_string());
                    cache.insert(k.to_string(), url);
                }
            }
        }

        let (to_worker, from_worker) = match key {
            Some(key) => {
                let (tx_req, rx_req) = mpsc::channel::<(String, String, String)>();
                let (tx_res, rx_res) = mpsc::channel();
                let ctx = ctx.clone();
                // Un seul thread : les recherches passent une par une, sans saturer l'API.
                std::thread::spawn(move || {
                    for (k, title, year) in rx_req {
                        // Erreur réseau ou clé refusée : rien n'est mémorisé,
                        // la recherche sera retentée au prochain lancement.
                        let Ok(url) = search(&key, &title, &year) else { continue };
                        if let Ok(mut f) = fs::OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open(cache_path())
                        {
                            let _ = writeln!(f, "{k}\t{}", url.as_deref().unwrap_or(""));
                        }
                        if tx_res.send((k, url)).is_err() {
                            break;
                        }
                        ctx.request_repaint();
                    }
                });
                (Some(tx_req), Some(rx_res))
            }
            None => (None, None),
        };

        Self {
            enabled: to_worker.is_some(),
            cache,
            requested: HashSet::new(),
            to_worker,
            from_worker,
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn poll(&mut self) {
        if let Some(rx) = &self.from_worker {
            while let Ok((k, url)) = rx.try_recv() {
                self.cache.insert(k, url);
            }
        }
    }

    /// Affiche du film, lancée en recherche si elle n'est pas encore connue.
    pub fn get(&mut self, p: &Programme) -> Poster {
        if !p.is_movie() {
            return Poster::Unavailable;
        }
        let k = cache_key(p);
        if let Some(found) = self.cache.get(&k) {
            return match found {
                Some(url) => Poster::Found(url.clone()),
                None => Poster::Unavailable,
            };
        }
        if let Some(tx) = &self.to_worker {
            if self.requested.insert(k.clone()) {
                let _ = tx.send((k, p.title.clone(), p.year.clone()));
            }
        }
        Poster::Unavailable
    }
}

/// Recherche TMDB : d'abord avec l'année (plus précis), puis sans.
fn search(key: &str, title: &str, year: &str) -> Result<Option<String>, String> {
    let title = clean_title(title);
    if !year.is_empty() {
        if let Some(url) = search_once(key, &title, Some(year))? {
            return Ok(Some(url));
        }
    }
    search_once(key, &title, None)
}

fn search_once(key: &str, title: &str, year: Option<&str>) -> Result<Option<String>, String> {
    let mut req = ureq::get("https://api.themoviedb.org/3/search/movie")
        .query("query", title)
        .query("language", "fr-FR")
        .query("include_adult", "false");
    if let Some(y) = year {
        req = req.query("year", y);
    }
    // Jeton « lecture » v4 (long, JWT) ou clé v3 (32 caractères).
    req = if key.len() > 40 {
        req.header("Authorization", &format!("Bearer {key}"))
    } else {
        req.query("api_key", key)
    };
    let body = req
        .call()
        .map_err(|e| e.to_string())?
        .into_body()
        .read_to_string()
        .map_err(|e| e.to_string())?;
    let json: serde_json::Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    Ok(json["results"]
        .as_array()
        .and_then(|results| results.iter().find_map(|r| r["poster_path"].as_str()))
        .map(|path| format!("{IMAGE_BASE}{path}")))
}

/// « Kong : Skull Island *2016 » → « Kong : Skull Island »
fn clean_title(title: &str) -> String {
    let t = title.split(" *").next().unwrap_or(title);
    t.trim().to_string()
}
