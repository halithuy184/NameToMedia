mod export;
mod model;
mod net;
mod sources;
mod text;
mod web;

use model::*;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager, State, Theme, WebviewWindow};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_updater::{Update, UpdaterExt};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Settings {
    /// "system", "light" veya "dark"
    theme: String,
    folder: String,
    image_limit: usize,
    original_size: bool,
    bibliography: bool,
    categories: Categories,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: "system".into(),
            folder: String::new(),
            image_limit: 200,
            original_size: false,
            bibliography: false,
            categories: Categories::default(),
        }
    }
}

struct App {
    http: reqwest::Client,
    settings: Mutex<Settings>,
    results: Mutex<Results>,
    search: AtomicU64,
    downloading: AtomicBool,
    cancel: AtomicBool,
    update: Mutex<Option<(Update, Vec<u8>)>>,
    checking: tokio::sync::Mutex<()>,
}

fn settings_path(app: &AppHandle) -> Option<PathBuf> {
    Some(app.path().app_config_dir().ok()?.join("settings.json"))
}

fn load_settings(app: &AppHandle) -> Settings {
    let mut s: Settings = settings_path(app)
        .and_then(|p| std::fs::read(p).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    if s.folder.is_empty() {
        let base = app.path().download_dir().or_else(|_| app.path().home_dir());
        s.folder = base.unwrap_or_default().join("NameToMedia").to_string_lossy().into();
    }
    s.image_limit = s.image_limit.clamp(10, 5000);
    s
}

fn apply_theme(window: &WebviewWindow, theme: &str) {
    let _ = window.set_theme(match theme {
        "light" => Some(Theme::Light),
        "dark" => Some(Theme::Dark),
        _ => None,
    });
}

#[tauri::command]
fn get_settings(state: State<App>) -> Settings {
    state.settings.lock().unwrap().clone()
}

#[tauri::command]
fn save_settings(
    app: AppHandle,
    window: WebviewWindow,
    state: State<App>,
    mut settings: Settings,
) -> Result<(), String> {
    settings.image_limit = settings.image_limit.clamp(10, 5000);
    let mut current = state.settings.lock().unwrap();
    if settings.theme != current.theme {
        apply_theme(&window, &settings.theme);
    }
    *current = settings;
    let path = settings_path(&app).ok_or("Ayar klasörü bulunamadı.")?;
    let write = || -> std::io::Result<()> {
        std::fs::create_dir_all(path.parent().unwrap())?;
        std::fs::write(&path, serde_json::to_vec_pretty(&*current)?)
    };
    write().map_err(|e| format!("Ayarlar kaydedilemedi: {e}"))
}

#[tauri::command]
async fn pick_folder(app: AppHandle) -> Option<String> {
    let picked = app.dialog().file().set_title("İndirme klasörünü seç").blocking_pick_folder()?;
    Some(picked.into_path().ok()?.to_string_lossy().into())
}

#[tauri::command]
async fn find_candidates(state: State<'_, App>, name: String) -> Result<Vec<Candidate>, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Önce bir isim yaz.".into());
    }
    sources::candidates(&state.http, name).await
}

#[derive(Clone, Serialize)]
struct Part<T: Clone + Serialize> {
    search: u64,
    category: &'static str,
    items: T,
    note: Option<String>,
    /// Aynı kategorinin devamı gelecek
    partial: bool,
}

/// Her kategori hazır oldukça "search-part" olayıyla ekrana gönderilir.
#[tauri::command]
async fn search(
    app: AppHandle,
    state: State<'_, App>,
    name: String,
    id: Option<String>,
    token: u64,
) -> Result<bool, String> {
    if state.downloading.load(Ordering::SeqCst) {
        return Err("İndirme sürerken yeni arama yapılamaz.".into());
    }
    state.search.store(token, Ordering::SeqCst);
    let (cats, limit) = {
        let s = state.settings.lock().unwrap();
        (s.categories, s.image_limit)
    };
    let http = &state.http;
    let subject = sources::subject(http, name.trim(), id).await?;
    let title = subject.names.first().cloned().unwrap_or_default();
    let current = || state.search.load(Ordering::SeqCst) == token;
    {
        let mut results = state.results.lock().unwrap();
        if !current() {
            return Ok(false);
        }
        *results = Results { name: title, ..Default::default() };
    }

    // Kilit altında denetlenir: eski aramanın sonucu yeni aramaya karışmaz.
    let store = |put: &mut dyn FnMut(&mut Results)| -> bool {
        let mut r = state.results.lock().unwrap();
        let ok = current();
        if ok {
            put(&mut r);
        }
        ok
    };
    macro_rules! publish {
        ($cat:literal, $field:ident, $result:expr) => {
            publish!($cat, $field, $result, false)
        };
        ($cat:literal, $field:ident, $result:expr, $partial:expr) => {{
            let (items, note) = match $result {
                Ok((items, note)) => (items, note),
                Err(e) => (Default::default(), Some(e)),
            };
            if store(&mut |r| r.$field = items.clone()) {
                let _ = app.emit("search-part", Part { search: token, category: $cat, items, note, partial: $partial });
            }
        }};
    }
    let (near_tx, near_rx) = tokio::sync::watch::channel(None);
    let connections = async {
        if cats.companies || (cats.images && cats.company_images) {
            let _ = near_tx.send(Some(sources::connections(http, &subject).await));
        }
    };
    let near = || {
        let mut rx = near_rx.clone();
        async move {
            let found = rx.wait_for(|n| n.is_some()).await;
            found.ok().and_then(|n| n.clone()).unwrap_or_else(|| Ok(vec![]))
        }
    };
    let images = async {
        if !cats.images {
            return;
        }
        let own = sources::images(http, &subject, limit).await;
        if !cats.company_images && !cats.web_images {
            publish!("images", images, own.map(|i| (sources::merge_images(i, vec![], vec![], limit), None)));
            return;
        }
        // Kişinin resimleri hemen gösterilir, kurumlarınki ve web resimleri arkadan eklenir.
        if let Ok(own) = &own {
            let first = sources::merge_images(own.clone(), vec![], vec![], limit);
            publish!("images", images, Ok::<_, String>((first, None)), true);
        }
        let firms = async {
            if !cats.company_images {
                return vec![];
            }
            let mut links = near().await.unwrap_or_default();
            let own_company = Some(sources::itself(&subject)).filter(|c| !c.institution);
            links.splice(0..0, own_company);
            sources::company_images(http, &links, limit).await
        };
        let web = async {
            match cats.web_images {
                true => web::images(http, &subject, limit).await,
                false => vec![],
            }
        };
        let (firms, web) = tokio::join!(firms, web);
        let all = match own {
            Err(e) if firms.is_empty() && web.is_empty() => Err(e),
            own => Ok((sources::merge_images(own.unwrap_or_default(), web, firms, limit), None)),
        };
        publish!("images", images, all);
    };
    let news = async {
        if cats.news {
            publish!("news", news, sources::news(http, &subject).await);
        }
    };
    let companies = async {
        if cats.companies {
            let list = match near().await {
                Ok(links) => sources::companies(http, &subject, &links).await,
                Err(e) => Err(e),
            };
            publish!("companies", companies, list.map(|c| (c, None)));
        }
    };
    let bio = async {
        if cats.bio {
            publish!("bio", bio, sources::bio(http, &subject).await.map(|b| (b, None)));
        }
    };
    let links = async {
        if cats.links {
            publish!("links", links, Ok::<_, String>((sources::links(&subject), None)));
        }
    };
    tokio::join!(connections, images, news, companies, bio, links);
    Ok(current())
}

#[derive(Serialize)]
struct DownloadReport {
    folder: String,
    saved: usize,
    failed: usize,
    reduced: usize,
    cancelled: bool,
}

#[tauri::command]
async fn download(app: AppHandle, state: State<'_, App>, images: Vec<String>) -> Result<DownloadReport, String> {
    if state.downloading.swap(true, Ordering::SeqCst) {
        return Err("Zaten bir indirme sürüyor.".into());
    }
    state.cancel.store(false, Ordering::SeqCst);
    let results = state.results.lock().unwrap().clone();
    let settings = state.settings.lock().unwrap().clone();
    let chosen: Vec<Image> = results.images.iter().filter(|i| images.contains(&i.id)).cloned().collect();
    let plan = export::Plan {
        root: PathBuf::from(&settings.folder),
        categories: settings.categories,
        original_size: settings.original_size,
        bibliography: settings.bibliography,
    };
    let progress = |done: usize, total: usize| {
        let _ = app.emit("download-progress", (done, total));
    };
    let out = export::run(&state.http, &results, &chosen, &plan, &state.cancel, progress).await;
    state.downloading.store(false, Ordering::SeqCst);
    let out = out?;
    Ok(DownloadReport {
        folder: out.folder.to_string_lossy().into(),
        saved: out.saved,
        failed: out.failed,
        reduced: out.reduced,
        cancelled: out.cancelled,
    })
}

#[tauri::command]
fn cancel_download(state: State<App>) {
    state.cancel.store(true, Ordering::SeqCst);
}

#[tauri::command]
fn open_folder(path: String) -> Result<(), String> {
    if !std::path::Path::new(&path).is_dir() {
        return Err("Klasör bulunamadı.".into());
    }
    tauri_plugin_opener::open_path(path, None::<&str>).map_err(|e| e.to_string())
}

#[tauri::command]
fn open_link(url: String) -> Result<(), String> {
    match url::Url::parse(&url) {
        Ok(u) if matches!(u.scheme(), "http" | "https") => {
            tauri_plugin_opener::open_url(u.as_str(), None::<&str>).map_err(|e| e.to_string())
        }
        _ => Err("Bu bağlantı açılamıyor.".into()),
    }
}

#[derive(Clone, Serialize)]
struct NewVersion {
    version: String,
    notes: String,
}

fn describe(u: &Update) -> NewVersion {
    NewVersion { version: u.version.clone(), notes: u.body.clone().unwrap_or_default() }
}

/// Yeni sürüm varsa indirir, imzasını doğrular ve kurulmaya hazır tutar.
/// İndirme sürerken "update-progress" olayıyla yüzde bildirir.
#[tauri::command]
async fn check_update(app: AppHandle, state: State<'_, App>) -> Result<Option<NewVersion>, String> {
    let _one_at_a_time = state.checking.lock().await;
    if let Some((u, _)) = &*state.update.lock().unwrap() {
        return Ok(Some(describe(u)));
    }
    #[allow(unused_mut)]
    let mut builder = app.updater_builder();
    #[cfg(debug_assertions)]
    if let Ok(url) = std::env::var("NTM_UPDATE_URL") {
        let url = url.parse().map_err(|_| "Geçersiz güncelleme adresi")?;
        builder = builder.endpoints(vec![url]).map_err(|e| e.to_string())?;
    }
    let failed = |e: tauri_plugin_updater::Error| {
        eprintln!("güncelleme: {e}");
        "Güncelleme sunucusuna ulaşılamadı.".to_string()
    };
    let Some(update) = builder.build().map_err(failed)?.check().await.map_err(failed)? else {
        return Ok(None);
    };
    let (mut got, mut last) = (0u64, 0u64);
    let progress = |chunk: usize, total: Option<u64>| {
        got += chunk as u64;
        let percent = total.filter(|t| *t > 0).map_or(0, |t| (got * 100 / t).min(100));
        if percent != last {
            last = percent;
            let _ = app.emit("update-progress", percent);
        }
    };
    let bytes = update.download(progress, || {}).await.map_err(|e| {
        eprintln!("güncelleme: {e}");
        "Güncelleme indirilemedi veya doğrulanamadı.".to_string()
    })?;
    let new = describe(&update);
    *state.update.lock().unwrap() = Some((update, bytes));
    Ok(Some(new))
}

#[tauri::command]
fn install_update(app: AppHandle, state: State<App>) -> Result<(), String> {
    if state.downloading.load(Ordering::SeqCst) {
        return Err("Önce indirmenin bitmesini bekle.".into());
    }
    let pending = state.update.lock().unwrap().take();
    let (update, bytes) = pending.ok_or("Kurulacak güncelleme yok.")?;
    update.install(&bytes).map_err(|e| format!("Güncelleme kurulamadı: {e}"))?;
    app.restart()
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.unminimize();
                let _ = w.set_focus();
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            let settings = load_settings(app.handle());
            if let Some(w) = app.get_webview_window("main") {
                apply_theme(&w, &settings.theme);
            }
            app.manage(App {
                http: net::client(),
                settings: Mutex::new(settings),
                results: Mutex::default(),
                search: AtomicU64::new(0),
                downloading: AtomicBool::new(false),
                cancel: AtomicBool::new(false),
                update: Mutex::new(None),
                checking: tokio::sync::Mutex::new(()),
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_settings,
            save_settings,
            pick_folder,
            find_candidates,
            search,
            download,
            cancel_download,
            open_folder,
            open_link,
            check_update,
            install_update
        ])
        .run(tauri::generate_context!())
        .expect("NameToMedia başlatılamadı");
}
