//! Téléchargement, mise en cache et lecture du guide XMLTV (xmltvfr.fr).

use std::collections::HashMap;
use std::fs;
use std::io::{BufReader, Read};
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use chrono::DateTime;
use flate2::read::GzDecoder;
use quick_xml::events::Event;
use quick_xml::Reader;

/// Guide complet : TNT + bouquets (Canal+, OCS, Ciné+, beIN, RMC Sport, chaînes thématiques…).
pub const XMLTV_URL: &str = "https://xmltvfr.fr/xmltv/xmltv_fr.xml.gz";

/// Au-delà, le fichier en cache est retéléchargé.
const CACHE_MAX_AGE: Duration = Duration::from_secs(6 * 3600);

/// Ordre des chaînes de la TNT (gratuites puis payantes), identifiants XMLTV.
const TNT_ORDER: &[&str] = &[
    "TF1.fr",
    "France2.fr",
    "France3.fr",
    "CanalPlus.fr",
    "France5.fr",
    "M6.fr",
    "Arte.fr",
    "LaChaineParlementaire.fr",
    "W9.fr",
    "TMC.fr",
    "NT1.fr",
    "Gulli.fr",
    "BFMTV.fr",
    "CNews.fr",
    "LCI.fr",
    "FranceInfo.fr",
    "CStar.fr",
    "T18.fr",
    "NOVO19.fr",
    "TF1SeriesFilms.fr",
    "LEquipe21.fr",
    "6ter.fr",
    "Numero23.fr",
    "RMCDecouverte.fr",
    "Cherie25.fr",
    "France4.fr",
    "ParisPremiere.fr",
    "CanalPlusSport.fr",
    "CanalPlusCinema.fr",
    "PlanetePlus.fr",
];

const ADULT_KEYWORDS: &[&str] = &[
    "dorcel", "brazzers", "xxl", "playboy", "pinktv", "manx", "men's up", "hustler", "penthouse",
    "vivid", "redlight",
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Group {
    Tnt,
    Bouquet,
    Regional,
}

#[derive(Clone, Debug)]
pub struct Programme {
    pub start: i64,
    pub stop: i64,
    pub title: String,
    pub sub_title: String,
    pub desc: String,
    pub category: String,
    /// Images du programme, dans l'ordre du guide (affiche et/ou photos).
    pub icons: Vec<String>,
    pub episode: String,
    pub rating: String,
    pub directors: Vec<String>,
    /// Acteurs et invités : (nom, rôle éventuel).
    pub cast: Vec<(String, String)>,
    pub presenters: Vec<String>,
    pub writers: Vec<String>,
    pub year: String,
    pub country: String,
    pub star_rating: String,
    pub review: String,
}

impl Programme {
    /// Film ou téléfilm.
    pub fn is_movie(&self) -> bool {
        self.category.to_lowercase().contains("film")
    }

    /// Distribution « à l'écran » (sans musique, scénario…), noms uniquement.
    pub fn actors(&self) -> impl Iterator<Item = &str> {
        const CREW: &[&str] = &["musique", "scénario", "production", "réalisation", "réalisateur"];
        let mut seen: Vec<&str> = Vec::new();
        self.cast.iter().filter_map(move |(name, role)| {
            let r = role.to_lowercase();
            if CREW.iter().any(|c| r.contains(c)) || seen.contains(&name.as_str()) {
                return None;
            }
            seen.push(name);
            Some(name.as_str())
        })
    }
}

/// « Angela Winkler (Katharina Blum) » → (« Angela Winkler », « Katharina Blum »).
fn split_role(s: &str) -> (String, String) {
    if let (Some(open), true) = (s.find('('), s.ends_with(')')) {
        let name = s[..open].trim();
        let role = s[open + 1..s.len() - 1].trim();
        if !name.is_empty() {
            let role = if role.eq_ignore_ascii_case("acteur") { "" } else { role };
            return (name.to_string(), role.to_string());
        }
    }
    (s.trim().to_string(), String::new())
}

/// Certaines descriptions recopient la distribution en fin de texte : on la retire
/// quand elle est déjà fournie à part.
fn strip_credits_from_desc(desc: &mut String) {
    for marker in ["\nRéalisateur(s) :", "\nActeurs :", "\nPrésentateur(s) :"] {
        if let Some(i) = desc.find(marker) {
            desc.truncate(i);
        }
    }
    let trimmed = desc.trim_end().len();
    desc.truncate(trimmed);
}

#[derive(Clone, Debug)]
pub struct Channel {
    pub id: String,
    pub name: String,
    pub icon: Option<String>,
    pub group: Group,
    pub adult: bool,
    /// Triés par heure de début.
    pub programmes: Vec<Programme>,
}

impl Channel {
    /// Index du premier programme qui se termine après `t`.
    pub fn first_ending_after(&self, t: i64) -> usize {
        self.programmes.partition_point(|p| p.stop <= t)
    }

    pub fn programmes_between(&self, from: i64, to: i64) -> impl Iterator<Item = &Programme> {
        self.programmes[self.first_ending_after(from)..]
            .iter()
            .take_while(move |p| p.start < to)
    }

    pub fn current(&self, t: i64) -> Option<&Programme> {
        self.programmes_between(t, t + 1).find(|p| p.start <= t)
    }
}

pub struct Epg {
    pub channels: Vec<Channel>,
    pub fetched: SystemTime,
}

/// Dossier de l'application : `~/.epgtv` (guide en cache, chaînes masquées, réglages).
///
/// Les anciennes versions utilisaient `~/.config/epgtv` : s'il existe encore,
/// il est déplacé ici au premier appel.
pub fn app_dir() -> PathBuf {
    let Some(home) = dirs::home_dir() else {
        return std::env::temp_dir().join("epgtv");
    };
    let dir = home.join(".epgtv");
    if !dir.exists() {
        if let Some(old) = dirs::config_dir().map(|c| c.join("epgtv")) {
            if old.is_dir() {
                let _ = fs::rename(&old, &dir);
            }
        }
    }
    dir
}

fn cache_path() -> PathBuf {
    let path = app_dir().join("xmltv_fr.xml.gz");
    // Anciennes versions : cache dans ~/.cache/epgtv, déplacé ici une fois.
    if !path.exists() {
        if let Some(old_dir) = dirs::cache_dir().map(|c| c.join("epgtv")) {
            let old = old_dir.join("xmltv_fr.xml.gz");
            if old.is_file() {
                let _ = fs::create_dir_all(app_dir());
                if fs::rename(&old, &path).is_ok() {
                    let _ = fs::remove_dir(&old_dir); // seulement s'il est vide
                }
            }
        }
    }
    path
}

/// Renvoie le fichier gzip (depuis le cache s'il est récent, sinon téléchargé).
fn fetch(force: bool) -> Result<(Vec<u8>, SystemTime), String> {
    let path = cache_path();
    let cached = fs::metadata(&path).and_then(|m| m.modified()).ok();
    let fresh = cached
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age < CACHE_MAX_AGE);

    if fresh && !force {
        if let Ok(bytes) = fs::read(&path) {
            return Ok((bytes, cached.unwrap()));
        }
    }

    match download() {
        Ok(bytes) => {
            if let Some(dir) = path.parent() {
                let _ = fs::create_dir_all(dir);
            }
            let _ = fs::write(&path, &bytes);
            Ok((bytes, SystemTime::now()))
        }
        // Hors ligne : on se rabat sur le cache, même ancien.
        Err(e) => match fs::read(&path) {
            Ok(bytes) => Ok((bytes, cached.unwrap_or(SystemTime::UNIX_EPOCH))),
            Err(_) => Err(e),
        },
    }
}

fn download() -> Result<Vec<u8>, String> {
    let resp = ureq::get(XMLTV_URL)
        .header("User-Agent", concat!("epgtv/", env!("CARGO_PKG_VERSION")))
        .call()
        .map_err(|e| format!("Téléchargement impossible : {e}"))?;
    let mut bytes = Vec::new();
    resp.into_body()
        .into_reader()
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Téléchargement interrompu : {e}"))?;
    Ok(bytes)
}

pub fn load(force_download: bool) -> Result<Epg, String> {
    let (gz, fetched) = fetch(force_download)?;
    let channels = parse(GzDecoder::new(&gz[..]))?;
    if channels.is_empty() {
        return Err("Le guide ne contient aucune chaîne.".into());
    }
    Ok(Epg { channels, fetched })
}

fn parse_time(s: &str) -> Option<i64> {
    DateTime::parse_from_str(s.trim(), "%Y%m%d%H%M%S %z")
        .ok()
        .map(|d| d.timestamp())
}

fn resolve_entity(name: &str) -> Option<String> {
    if let Some(num) = name.strip_prefix('#') {
        let code = match num.strip_prefix('x') {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => num.parse().ok()?,
        };
        return char::from_u32(code).map(String::from);
    }
    let s = match name {
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" => "'",
        _ => return None,
    };
    Some(s.to_string())
}

/// Certaines sources sont doublement échappées (« S&amp;eacute;ries »).
fn fix_html_entities(s: String) -> String {
    if !s.contains('&') {
        return s;
    }
    const MAP: &[(&str, &str)] = &[
        ("&eacute;", "é"),
        ("&egrave;", "è"),
        ("&ecirc;", "ê"),
        ("&agrave;", "à"),
        ("&acirc;", "â"),
        ("&ccedil;", "ç"),
        ("&ocirc;", "ô"),
        ("&icirc;", "î"),
        ("&ugrave;", "ù"),
        ("&ucirc;", "û"),
        ("&Eacute;", "É"),
        ("&nbsp;", " "),
        ("&rsquo;", "’"),
        ("&quot;", "\""),
        ("&amp;", "&"),
    ];
    MAP.iter().fold(s, |acc, (from, to)| acc.replace(from, to))
}

#[derive(Default)]
struct ChannelDraft {
    id: String,
    name: String,
    icon: Option<String>,
}

#[allow(deprecated)]
fn attr(e: &quick_xml::events::BytesStart, key: &[u8]) -> Option<String> {
    e.attributes()
        .flatten()
        .find(|a| a.key.as_ref().as_bytes() == key)
        .and_then(|a| a.unescape_value().ok().map(|v| v.into_owned()))
}

pub fn parse(input: impl Read) -> Result<Vec<Channel>, String> {
    let mut reader = Reader::from_reader(BufReader::with_capacity(1 << 16, input));
    let mut buf = Vec::new();

    let mut drafts: Vec<ChannelDraft> = Vec::new();
    let mut programmes: HashMap<String, Vec<Programme>> = HashMap::new();

    let mut chan: Option<ChannelDraft> = None;
    let mut prog: Option<(String, Programme)> = None;
    // Élément texte en cours de lecture (title, desc…) et son contenu.
    let mut field: Option<Vec<u8>> = None;
    // <rating> ou <star-rating> en cours (pour savoir à qui appartient <value>).
    let mut parent: Option<Vec<u8>> = None;
    let mut text = String::new();

    loop {
        let ev = reader
            .read_event_into(&mut buf)
            .map_err(|e| format!("XML invalide (position {}) : {e}", reader.buffer_position()))?;
        match ev {
            Event::Start(ref e) | Event::Empty(ref e) => {
                let is_empty = matches!(ev, Event::Empty(_));
                let name = e.name().as_ref().as_bytes().to_vec();
                match name.as_slice() {
                    b"channel" => {
                        chan = Some(ChannelDraft {
                            id: attr(e, b"id").unwrap_or_default(),
                            ..Default::default()
                        });
                    }
                    b"programme" => {
                        let start = attr(e, b"start").as_deref().and_then(parse_time);
                        let stop = attr(e, b"stop").as_deref().and_then(parse_time);
                        let channel = attr(e, b"channel").unwrap_or_default();
                        prog = match (start, stop) {
                            (Some(start), Some(stop)) if stop > start => Some((
                                channel,
                                Programme {
                                    start,
                                    stop,
                                    title: String::new(),
                                    sub_title: String::new(),
                                    desc: String::new(),
                                    category: String::new(),
                                    icons: Vec::new(),
                                    episode: String::new(),
                                    rating: String::new(),
                                    directors: Vec::new(),
                                    cast: Vec::new(),
                                    presenters: Vec::new(),
                                    writers: Vec::new(),
                                    year: String::new(),
                                    country: String::new(),
                                    star_rating: String::new(),
                                    review: String::new(),
                                },
                            )),
                            _ => None,
                        };
                    }
                    b"rating" | b"star-rating" if !is_empty => {
                        parent = Some(name.clone());
                    }
                    b"icon" => {
                        let src = attr(e, b"src");
                        if let Some((_, p)) = prog.as_mut() {
                            // Les icônes de <rating> (logo CSA) ne sont pas des visuels.
                            if parent.is_none() {
                                p.icons.extend(src);
                            }
                        } else if let Some(c) = chan.as_mut() {
                            c.icon = src;
                        }
                    }
                    b"display-name" | b"title" | b"sub-title" | b"desc" | b"category"
                    | b"episode-num" | b"value" | b"director" | b"actor" | b"guest"
                    | b"presenter" | b"writer" | b"date" | b"country" | b"review"
                        if !is_empty =>
                    {
                        field = Some(name);
                        text.clear();
                    }
                    _ => {}
                }
            }
            Event::Text(t) if field.is_some() => text.push_str(&t.xml10_content()),
            Event::CData(t) if field.is_some() => text.push_str(&t.xml10_content()),
            Event::GeneralRef(r) if field.is_some() => {
                let name = r.xml10_content();
                match resolve_entity(&name) {
                    Some(s) => text.push_str(&s),
                    None => {
                        text.push('&');
                        text.push_str(&name);
                        text.push(';');
                    }
                }
            }
            Event::End(e) => {
                let name = e.name();
                let name = name.as_ref().as_bytes();
                if field.as_deref() == Some(name) {
                    field = None;
                    let value = fix_html_entities(text.trim().to_string());
                    if let Some((_, p)) = prog.as_mut() {
                        if !value.is_empty() {
                            match name {
                                b"director" => p.directors.push(value.clone()),
                                b"actor" | b"guest" => p.cast.push(split_role(&value)),
                                b"presenter" => p.presenters.push(value.clone()),
                                b"writer" => p.writers.push(value.clone()),
                                _ => {}
                            }
                        }
                        let in_star = parent.as_deref() == Some(b"star-rating".as_slice());
                        let slot = match name {
                            b"title" => Some(&mut p.title),
                            b"sub-title" => Some(&mut p.sub_title),
                            b"desc" => Some(&mut p.desc),
                            b"category" => Some(&mut p.category),
                            b"episode-num" => Some(&mut p.episode),
                            b"value" if in_star => Some(&mut p.star_rating),
                            b"value" => Some(&mut p.rating),
                            b"date" => Some(&mut p.year),
                            b"country" => Some(&mut p.country),
                            b"review" => Some(&mut p.review),
                            _ => None,
                        };
                        if let Some(slot) = slot {
                            if slot.is_empty() {
                                *slot = value;
                            }
                        }
                    } else if let Some(c) = chan.as_mut() {
                        if name == b"display-name" && c.name.is_empty() {
                            c.name = value;
                        }
                    }
                } else if name == b"channel" {
                    if let Some(c) = chan.take() {
                        if !c.id.is_empty() {
                            drafts.push(c);
                        }
                    }
                } else if parent.as_deref() == Some(name) {
                    parent = None;
                } else if name == b"programme" {
                    if let Some((ch, mut p)) = prog.take() {
                        if !p.directors.is_empty() || !p.cast.is_empty() {
                            strip_credits_from_desc(&mut p.desc);
                        }
                        // <date> peut être « 1975 » ou « 19750101 ».
                        p.year = p.year.chars().take(4).collect();
                        programmes.entry(ch).or_default().push(p);
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }

    let mut channels: Vec<Channel> = drafts
        .into_iter()
        .map(|d| {
            let mut progs = programmes.remove(&d.id).unwrap_or_default();
            progs.sort_by_key(|p| p.start);
            // Supprime les chevauchements éventuels.
            progs.dedup_by(|b, a| b.start < a.stop && b.start == a.start);
            let name = if d.name.is_empty() { d.id.clone() } else { d.name };
            let lname = format!("{} {}", name.to_lowercase(), d.id.to_lowercase());
            let group = if TNT_ORDER.contains(&d.id.as_str()) {
                Group::Tnt
            } else if name.starts_with("France 3 ") {
                Group::Regional
            } else {
                Group::Bouquet
            };
            Channel {
                adult: ADULT_KEYWORDS.iter().any(|k| lname.contains(k)),
                id: d.id,
                name,
                icon: d.icon,
                group,
                programmes: progs,
            }
        })
        .collect();

    channels.sort_by_cached_key(|c| {
        let tnt_rank = TNT_ORDER
            .iter()
            .position(|id| *id == c.id)
            .unwrap_or(usize::MAX);
        let group_rank = match c.group {
            Group::Tnt => 0,
            Group::Bouquet => 1,
            Group::Regional => 2,
        };
        (group_rank, tnt_rank, c.name.to_lowercase())
    });
    Ok(channels)
}

#[cfg(test)]
mod tests {
    #[test]
    fn parse_real_file() {
        let Ok(path) = std::env::var("EPG_FILE") else { return };
        let gz = std::fs::read(path).unwrap();
        let t = std::time::Instant::now();
        let chans = super::parse(flate2::read::GzDecoder::new(&gz[..])).unwrap();
        let n: usize = chans.iter().map(|c| c.programmes.len()).sum();
        eprintln!("{} chaînes, {} programmes en {:?}", chans.len(), n, t.elapsed());
        for c in chans.iter().take(32) {
            eprintln!("{:?} {} [{}] {}", c.group, c.name, c.programmes.len(), c.programmes.first().map(|p| p.title.as_str()).unwrap_or(""));
        }
        for title in ["Kong : Skull Island", "L'honneur perdu de Katharina Blum"] {
            if let Some(p) = chans.iter().flat_map(|c| &c.programmes).find(|p| p.title == title) {
                eprintln!("--- {} | film={} | {} {} {} | réal={:?}", p.title, p.is_movie(), p.year, p.country, p.star_rating, p.directors);
                eprintln!("acteurs={:?}", p.actors().take(6).collect::<Vec<_>>());
                eprintln!("cast[0..4]={:?}", &p.cast[..p.cast.len().min(4)]);
                eprintln!("icons={} rating={:?} review={}", p.icons.len(), p.rating, p.review.chars().take(50).collect::<String>());
                eprintln!("desc fin={:?}", p.desc.chars().rev().take(60).collect::<String>().chars().rev().collect::<String>());
            }
        }
        let amp: Vec<_> = chans.iter().filter(|c| c.name.contains('&')).map(|c| c.name.clone()).collect();
        eprintln!("{amp:?}; adultes: {:?}", chans.iter().filter(|c| c.adult).map(|c| &c.name).collect::<Vec<_>>());
    }
}
