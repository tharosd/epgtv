//! Miniatures d'affiches pour la timeline.
//!
//! Les images du guide font souvent 1920×1080 : les charger telles quelles pour
//! chaque film visible coûterait beaucoup de mémoire. Ici, elles sont
//! téléchargées en arrière-plan, réduites, recadrées et gardées en cache disque
//! (`~/.epgtv/miniatures/`).

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::hash::{Hash, Hasher};
use std::io::Read;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use egui::{ColorImage, TextureHandle, TextureOptions};
use image::imageops::FilterType;
use image::DynamicImage;

use crate::epg::app_dir;

/// Hauteur des miniatures en pixels (assez pour un écran HiDPI).
const THUMB_H: u32 = 120;
const WORKERS: usize = 4;
/// Les miniatures plus anciennes sont supprimées au démarrage.
const MAX_AGE: std::time::Duration = std::time::Duration::from_secs(30 * 24 * 3600);

#[derive(Clone)]
pub struct Thumb {
    pub texture: TextureHandle,
    /// Affiche verticale (sinon photo recadrée).
    pub poster: bool,
}

pub struct Thumbs {
    ready: HashMap<String, Option<Thumb>>,
    requested: HashSet<String>,
    to_workers: Sender<(String, Vec<String>)>,
    from_workers: Receiver<(String, Option<Thumb>)>,
}

fn dir() -> PathBuf {
    app_dir().join("miniatures")
}

fn disk_path(url: &str) -> PathBuf {
    let mut h = DefaultHasher::new();
    url.hash(&mut h);
    dir().join(format!("{:016x}.png", h.finish()))
}

impl Thumbs {
    pub fn new(ctx: &egui::Context) -> Self {
        let (tx_req, rx_req) = mpsc::channel::<(String, Vec<String>)>();
        let (tx_res, rx_res) = mpsc::channel();
        let rx_req = Arc::new(Mutex::new(rx_req));
        let _ = fs::create_dir_all(dir());
        std::thread::spawn(clean_old);
        for _ in 0..WORKERS {
            let rx_req = Arc::clone(&rx_req);
            let tx_res = tx_res.clone();
            let ctx = ctx.clone();
            std::thread::spawn(move || loop {
                let job = rx_req.lock().ok().and_then(|rx| rx.recv().ok());
                let Some((key, urls)) = job else { break };
                let thumb = make_thumb(&ctx, &urls);
                if tx_res.send((key, thumb)).is_err() {
                    break;
                }
                ctx.request_repaint();
            });
        }
        Self {
            ready: HashMap::new(),
            requested: HashSet::new(),
            to_workers: tx_req,
            from_workers: rx_res,
        }
    }

    pub fn poll(&mut self) {
        while let Ok((key, thumb)) = self.from_workers.try_recv() {
            self.ready.insert(key, thumb);
        }
    }

    /// Miniature pour ces images candidates (la première exploitable est retenue).
    /// Lance le chargement au premier appel ; `None` tant qu'elle n'est pas prête.
    pub fn get(&mut self, urls: &[String]) -> Option<Thumb> {
        let key = urls.join("\n");
        if key.is_empty() {
            return None;
        }
        if let Some(t) = self.ready.get(&key) {
            return t.clone();
        }
        if self.requested.insert(key.clone()) {
            let _ = self.to_workers.send((key, urls.to_vec()));
        }
        None
    }
}

fn make_thumb(ctx: &egui::Context, urls: &[String]) -> Option<Thumb> {
    // Affiche TMDB ou image du guide déjà réduite lors d'un lancement précédent.
    for url in urls {
        if let Ok(img) = image::open(disk_path(url)) {
            return Some(to_texture(ctx, url, img));
        }
    }
    let mut fallback: Option<(&String, DynamicImage)> = None;
    for url in urls {
        let Some(img) = download(url) else { continue };
        // Les vignettes minuscules (110×75) ne servent qu'en dernier recours.
        if img.width() >= 150 {
            return Some(store(ctx, url, img));
        }
        if fallback.is_none() {
            fallback = Some((url, img));
        }
    }
    fallback.map(|(url, img)| store(ctx, url, img))
}

fn download(url: &str) -> Option<DynamicImage> {
    let resp = ureq::get(url)
        .header("User-Agent", concat!("epgtv/", env!("CARGO_PKG_VERSION")))
        .call()
        .ok()?;
    let mut bytes = Vec::new();
    resp.into_body()
        .into_reader()
        .take(20 << 20)
        .read_to_end(&mut bytes)
        .ok()?;
    image::load_from_memory(&bytes).ok()
}

/// Réduit et recadre : affiche verticale en 2:3, photo horizontale en 4:3.
fn shrink(img: DynamicImage) -> DynamicImage {
    let (w, h) = (img.width() as f32, img.height() as f32);
    let poster = h > w * 1.1;
    let ratio = if poster { 2.0 / 3.0 } else { 4.0 / 3.0 };
    let (cw, ch) = if w / h > ratio { (h * ratio, h) } else { (w, w / ratio) };
    let x = ((w - cw) / 2.0) as u32;
    let y = ((h - ch) / 2.0) as u32;
    let cropped = img.crop_imm(x, y, cw as u32, ch as u32);
    let tw = (THUMB_H as f32 * ratio).round() as u32;
    cropped.resize_exact(tw, THUMB_H, FilterType::Triangle)
}

fn store(ctx: &egui::Context, url: &str, img: DynamicImage) -> Thumb {
    let small = shrink(img);
    let _ = small.to_rgba8().save(disk_path(url));
    to_texture(ctx, url, small)
}

fn to_texture(ctx: &egui::Context, url: &str, img: DynamicImage) -> Thumb {
    let img = if img.height() > THUMB_H { shrink(img) } else { img };
    let rgba = img.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    let color = ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
    Thumb {
        poster: size[1] > size[0],
        texture: ctx.load_texture(url, color, TextureOptions::LINEAR),
    }
}

/// Supprime les miniatures créées il y a plus de 30 jours (les films ne sont
/// généralement plus à l'antenne ; au besoin elles sont simplement refaites).
fn clean_old() {
    let Ok(entries) = fs::read_dir(dir()) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("png") {
            continue;
        }
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > MAX_AGE);
        if old {
            let _ = fs::remove_file(path);
        }
    }
}
