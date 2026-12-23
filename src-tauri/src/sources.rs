//! Wikidata, Wikipedia, Wikimedia Commons, Openverse ve GDELT sorguları.
use crate::{model::*, net::get_json, text::*};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

const WIKIDATA: &str = "https://www.wikidata.org/w/api.php";
const COMMONS: &str = "https://commons.wikimedia.org/w/api.php";
const LANGS: [&str; 3] = ["tr", "en", "mul"];

type Http = reqwest::Client;
type Res<T> = Result<T, String>;

/// Aranan kişi veya kurum: Wikidata kaydı bulunduysa `claims` doludur.
#[derive(Clone, Default)]
pub struct Subject {
    pub id: Option<String>,
    pub entity: Value,
    pub names: Vec<String>,
}

fn s(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

fn label(entity: &Value, field: &str) -> String {
    LANGS
        .iter()
        .find_map(|l| entity[field][l]["value"].as_str())
        .unwrap_or_default()
        .to_string()
}

fn values<'a>(entity: &'a Value, prop: &str) -> Vec<&'a Value> {
    entity["claims"][prop]
        .as_array()
        .map(|a| {
            let mut v: Vec<_> = a.iter().filter(|c| c["rank"] != "deprecated").collect();
            v.sort_by_key(|c| c["rank"] != "preferred");
            v.into_iter()
                .map(|c| &c["mainsnak"]["datavalue"]["value"])
                .filter(|v| !v.is_null())
                .collect()
        })
        .unwrap_or_default()
}

fn ids(entity: &Value, prop: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    values(entity, prop)
        .iter()
        .filter_map(|v| v["id"].as_str().map(String::from))
        .filter(|id| seen.insert(id.clone()))
        .collect()
}

/// Sona ermiş ilişkileri (eski sahip, eski bağlı şirket) dışarıda bırakır.
fn current_ids(entity: &Value, prop: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    entity["claims"][prop]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["rank"] != "deprecated" && c["qualifiers"]["P582"].is_null())
        .filter_map(|c| c["mainsnak"]["datavalue"]["value"]["id"].as_str().map(String::from))
        .filter(|id| seen.insert(id.clone()))
        .collect()
}

fn text_value(entity: &Value, prop: &str) -> Option<String> {
    values(entity, prop).first().and_then(|v| v.as_str()).map(String::from)
}

/// Wikidata tarihini okunur yapar: "+1946-09-08T00:00:00Z" → "8 Eylül 1946".
pub fn wikidata_date(v: &Value) -> Option<String> {
    const MONTHS: [&str; 12] = [
        "Ocak", "Şubat", "Mart", "Nisan", "Mayıs", "Haziran", "Temmuz", "Ağustos", "Eylül", "Ekim",
        "Kasım", "Aralık",
    ];
    let time = v["time"].as_str()?;
    let bc = time.starts_with('-');
    let mut parts = time.trim_start_matches(['+', '-']).split('T').next()?.split('-');
    let year: u32 = parts.next()?.parse().ok()?;
    let month: usize = parts.next()?.parse().ok()?;
    let day: u32 = parts.next()?.parse().ok()?;
    let precision = v["precision"].as_u64().unwrap_or(9);
    if precision < 9 {
        return None;
    }
    let year = if bc { format!("MÖ {year}") } else { year.to_string() };
    let month = month.checked_sub(1).and_then(|m| MONTHS.get(m));
    Some(match (precision, month) {
        (11.., Some(m)) if day > 0 => format!("{day} {m} {year}"),
        (10.., Some(m)) => format!("{m} {year}"),
        _ => year,
    })
}

async fn entities(http: &Http, ids: &[String], props: &str) -> Res<HashMap<String, Value>> {
    let mut out = HashMap::new();
    for chunk in ids.chunks(50) {
        let data = get_json(
            http,
            WIKIDATA,
            &[
                ("action", "wbgetentities"),
                ("format", "json"),
                ("ids", &chunk.join("|")),
                ("props", props),
                ("languages", "tr|en|mul"),
            ],
        )
        .await?;
        if let Some(map) = data["entities"].as_object() {
            out.extend(map.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
    }
    Ok(out)
}

async fn labels(http: &Http, ids: &[String]) -> Res<HashMap<String, String>> {
    Ok(entities(http, ids, "labels")
        .await?
        .into_iter()
        .map(|(k, v)| (k, label(&v, "labels")))
        .filter(|(_, l)| !l.is_empty())
        .collect())
}

fn join_labels(ids: &[String], names: &HashMap<String, String>, max: usize) -> String {
    ids.iter()
        .filter_map(|i| names.get(i).cloned())
        .take(max)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Aynı ada sahip kişileri ve kurumları listeler; kişiler önce gelir.
pub async fn candidates(http: &Http, name: &str) -> Res<Vec<Candidate>> {
    let data = get_json(
        http,
        WIKIDATA,
        &[
            ("action", "wbsearchentities"),
            ("format", "json"),
            ("search", name),
            ("language", "tr"),
            ("uselang", "tr"),
            ("limit", "10"),
        ],
    )
    .await?;
    let found: Vec<Candidate> = data["search"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| Candidate { id: s(&r["id"]), label: s(&r["label"]), description: s(&r["description"]) })
        .collect();
    if found.is_empty() {
        return Ok(found);
    }
    let ids_: Vec<String> = found.iter().map(|c| c.id.clone()).collect();
    let info = entities(http, &ids_, "labels|aliases|claims").await?;
    let wanted = fold(name);
    let mut ranked: Vec<((bool, u8), Candidate)> = found
        .into_iter()
        .filter_map(|c| {
            let e = info.get(&c.id)?;
            let kinds = ids(e, "P31");
            // Soyadı, erkek/kadın adı ve anlam ayrımı sayfaları aranan şey değildir.
            const SKIP: [&str; 7] = ["Q4167836", "Q101352", "Q12308941", "Q11879590", "Q202444", "Q4167410", "Q3409032"];
            if kinds.iter().any(|k| SKIP.contains(&k.as_str())) {
                return None;
            }
            let human = kinds.iter().any(|k| k == "Q5");
            let org = ["P452", "P1454", "P169", "P112"].iter().any(|p| !values(e, p).is_empty());
            // Tam adaş önce: "Baykar" araması "Baykar Sivasliyan"dan önce şirketi getirmeli.
            let partial = !LANGS.iter().any(|l| {
                fold(e["labels"][l]["value"].as_str().unwrap_or_default()) == wanted
                    || e["aliases"][l].as_array().into_iter().flatten().any(|a| fold(a["value"].as_str().unwrap_or_default()) == wanted)
            });
            Some(((partial, if human { 0 } else if org { 1 } else { 2 }), c))
        })
        .collect();
    ranked.sort_by_key(|r| r.0);
    // Kişi veya kurum bulunduysa albüm, gemi gibi kayıtlar listeyi kalabalıklaştırmasın.
    if ranked.iter().any(|r| r.0 .1 < 2) {
        ranked.retain(|r| r.0 .1 < 2);
    }
    if ranked.iter().any(|r| !r.0 .0) {
        ranked.retain(|r| !r.0 .0);
    }
    Ok(ranked.into_iter().take(6).map(|r| r.1).collect())
}

impl Subject {
    pub fn websites(&self) -> Vec<String> {
        text_value(&self.entity, "P856").into_iter().collect()
    }
}

pub async fn subject(http: &Http, query: &str, id: Option<String>) -> Res<Subject> {
    let mut out = Subject { id: id.clone(), ..Default::default() };
    if let Some(id) = id {
        out.entity = entities(http, &[id.clone()], "labels|aliases|descriptions|claims|sitelinks")
            .await?
            .remove(&id)
            .unwrap_or_default();
        for l in LANGS {
            if let Some(n) = out.entity["labels"][l]["value"].as_str() {
                if !out.names.iter().any(|x| x == n) {
                    out.names.push(n.into());
                }
            }
        }
    }
    if out.names.is_empty() || fold(query).contains(' ') {
        out.names.push(query.into());
    }
    // Diğer adlar yalnızca en az iki kelimeyse kullanılır; tek kelimelik lakap başkasını getirir.
    let other: Vec<String> = LANGS
        .iter()
        .flat_map(|l| out.entity["aliases"][l].as_array().into_iter().flatten())
        .filter_map(|a| a["value"].as_str().map(String::from))
        .filter(|a| fold(a).contains(' '))
        .take(4)
        .collect();
    out.names.extend(other);
    // Dosya adlarının çoğu Türkçe harfsiz yazılır: "Abdullah Kigili"
    let plain: Vec<String> = out.names.iter().map(|n| fold(n)).collect();
    out.names.extend(plain);
    let mut seen = HashSet::new();
    out.names.retain(|n| !n.is_empty() && seen.insert(n.to_lowercase()));
    out.names.truncate(8);
    Ok(out)
}

// ---------------------------------------------------------------- Resimler

fn clean_url(u: &str) -> String {
    u.split("?utm_").next().unwrap_or(u).to_string()
}

/// Commons, asıl dosyalar yerine hazır genişliklerin indirilmesini ister
/// (https://w.wiki/GHai). Resmi büyütmeyen en geniş hazır boy seçilir.
fn commons_large(thumb: &str, original: &str, width: u64) -> String {
    match [1920, 1280, 960].iter().find(|w| width > **w) {
        Some(w) if thumb.contains("/500px-") => thumb.replacen("/500px-", &format!("/{w}px-"), 1),
        _ => original.to_string(),
    }
}

fn commons_image(page: &Value) -> Option<(Image, String)> {
    let info = &page["imageinfo"][0];
    let mime = info["mime"].as_str()?;
    if !matches!(mime, "image/jpeg" | "image/png" | "image/webp" | "image/svg+xml") {
        return None;
    }
    let vector = mime == "image/svg+xml";
    let (width, height) = (info["width"].as_u64()?, info["height"].as_u64()?);
    // Çizim dosyaları her boyda net olduğu için boyut şartı yalnızca fotoğraflara uygulanır.
    if !vector && width.min(height) < 200 {
        return None;
    }
    let meta = |k: &str| strip_html(info["extmetadata"][k]["value"].as_str().unwrap_or_default());
    let file = page["title"].as_str()?.trim_start_matches("File:");
    let title = file.rsplit_once('.').map_or(file, |x| x.0).replace('_', " ");
    let original = clean_url(info["url"].as_str()?);
    let thumb = clean_url(info["thumburl"].as_str().unwrap_or(&original));
    let context = format!("{} | {}", title, meta("ImageDescription"));
    Some((
        Image {
            id: format!("c{}", page["pageid"].as_u64()?),
            large: commons_large(&thumb, &original, if vector { 1300 } else { width }),
            group: "person",
            about: String::new(),
            title,
            thumb,
            original,
            width,
            height,
            page: s(&info["descriptionurl"]),
            author: meta("Artist"),
            license: meta("LicenseShortName"),
            license_url: meta("LicenseUrl"),
            provider: "Wikimedia Commons".into(),
        },
        context,
    ))
}

async fn commons_pages(http: &Http, extra: &[(&str, &str)], limit: usize) -> Res<Vec<(Image, String)>> {
    let mut out: Vec<(Image, String)> = vec![];
    let mut cont: Vec<(String, String)> = vec![];
    // Resim dışı dosyalar elenebildiği için birkaç sayfa daha bakılır, ama sınırsız değil.
    for _ in 0..(limit / 50 + 2) {
        let mut q: Vec<(&str, &str)> = vec![
            ("action", "query"),
            ("format", "json"),
            ("prop", "imageinfo"),
            ("iiprop", "url|size|mime|extmetadata"),
            ("iiurlwidth", "500"),
            ("iiextmetadatafilter", "Artist|LicenseShortName|LicenseUrl|ImageDescription"),
        ];
        q.extend_from_slice(extra);
        q.extend(cont.iter().map(|(k, v)| (k.as_str(), v.as_str())));
        let data = get_json(http, COMMONS, &q).await?;
        if let Some(pages) = data["query"]["pages"].as_object() {
            let mut pages: Vec<&Value> = pages.values().collect();
            pages.sort_by_key(|p| p["index"].as_i64().unwrap_or(0));
            out.extend(pages.into_iter().filter_map(commons_image));
        }
        cont = data["continue"]
            .as_object()
            .map(|c| c.iter().map(|(k, v)| (k.clone(), v.as_str().map_or(v.to_string(), String::from))).collect())
            .unwrap_or_default();
        if cont.is_empty() || out.len() >= limit {
            break;
        }
    }
    Ok(out)
}

/// "X in 2015", "X by year" gibi, kişinin kendisini gösteren alt kategoriler.
fn is_portrait_subcategory(root: &str, sub: &str) -> bool {
    let person = root.split(" (").next().unwrap_or(root);
    ["in", "by", "at", "with", "during"]
        .iter()
        .any(|w| sub.starts_with(&format!("{person} {w} ")))
        || sub == format!("Portraits of {person}")
        || sub == format!("Portrait photographs of {person}")
}

async fn subcategories(http: &Http, root: Option<&str>, parent: &str) -> Res<Vec<String>> {
    let data = get_json(
        http,
        COMMONS,
        &[
            ("action", "query"),
            ("format", "json"),
            ("list", "categorymembers"),
            ("cmtitle", &format!("Category:{parent}")),
            ("cmtype", "subcat"),
            ("cmlimit", "500"),
        ],
    )
    .await?;
    Ok(data["query"]["categorymembers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c["title"].as_str())
        .map(|t| t.trim_start_matches("Category:").to_string())
        .filter(|t| root.is_none_or(|root| is_portrait_subcategory(root, t)))
        .collect())
}

async fn category_images(http: &Http, category: &str, limit: usize) -> Res<Vec<(Image, String)>> {
    let mut queue = std::collections::VecDeque::from([(category.to_string(), 0)]);
    let mut seen = HashSet::from([category.to_string()]);
    let mut out = vec![];
    let mut visited = 0;
    while let Some((cat, depth)) = queue.pop_front() {
        let title = format!("Category:{cat}");
        let images = [
            ("generator", "categorymembers"),
            ("gcmtitle", title.as_str()),
            ("gcmtype", "file"),
            ("gcmlimit", "50"),
        ];
        let left = limit.saturating_sub(out.len());
        out.extend(commons_pages(http, &images, left).await?);
        visited += 1;
        if out.len() >= limit || visited >= (limit / 25).max(40) {
            break;
        }
        if depth < 3 {
            for sub in subcategories(http, Some(category), &cat).await? {
                if seen.insert(sub.clone()) {
                    queue.push_back((sub, depth + 1));
                }
            }
        }
    }
    Ok(out)
}

async fn commons_search(http: &Http, query: &str, limit: usize) -> Res<Vec<(Image, String)>> {
    let q = [
        ("generator", "search"),
        ("gsrsearch", query),
        ("gsrnamespace", "6"),
        ("gsrlimit", "50"),
    ];
    commons_pages(http, &q, limit).await
}

async fn openverse(http: &Http, names: &[String], pages: usize) -> Res<Vec<Image>> {
    let mut out = vec![];
    let q = format!("\"{}\"", names[0].replace('"', " "));
    for page in 1..=pages {
        let data = get_json(
            http,
            "https://api.openverse.org/v1/images/",
            &[
                ("q", q.as_str()),
                ("page_size", "20"),
                ("page", &page.to_string()),
                ("excluded_source", "wikimedia"),
            ],
        )
        .await?;
        for r in data["results"].as_array().into_iter().flatten() {
            let title = s(&r["title"]);
            let tags: Vec<&str> =
                r["tags"].as_array().into_iter().flatten().filter_map(|t| t["name"].as_str()).collect();
            let tagged = tags.iter().any(|t| {
                mentions(t, names)
                    // Flickr etiketleri boşluksuz olabilir: "azizsancar"
                    || names.iter().any(|n| fold(n).replace(' ', "") == fold(t))
            });
            if !(mentions(&title, names) || tagged) || is_namesake_thing(&title, names) {
                continue;
            }
            let url = s(&r["url"]);
            if !url.starts_with("https://") {
                continue;
            }
            let version = s(&r["license_version"]);
            let code = s(&r["license"]);
            let license = match code.as_str() {
                "pdm" => "Public Domain Mark".to_string(),
                "cc0" => "CC0".to_string(),
                c => format!("CC {} {}", c.to_uppercase(), version),
            };
            out.push(Image {
                id: format!("o{}", s(&r["id"])),
                group: "person",
                about: String::new(),
                title,
                thumb: s(&r["thumbnail"]),
                large: url.clone(),
                original: url,
                width: r["width"].as_u64().unwrap_or(0),
                height: r["height"].as_u64().unwrap_or(0),
                page: s(&r["foreign_landing_url"]),
                author: s(&r["creator"]),
                license,
                license_url: s(&r["license_url"]),
                provider: format!("Openverse / {}", s(&r["source"])),
            });
        }
        if page as u64 >= data["page_count"].as_u64().unwrap_or(0) {
            break;
        }
    }
    Ok(out)
}

/// Farklı dillerdeki Wikipedia maddelerinde kullanılan ortak dosyalar.
async fn article_images(http: &Http, subject: &Subject) -> Vec<(Image, String)> {
    let mut titles: Vec<String> = vec![];
    for lang in ["tr", "en", "az", "de", "fr", "es", "it", "ru"] {
        let Some(title) = subject.entity["sitelinks"][format!("{lang}wiki")]["title"].as_str() else {
            continue;
        };
        let q = [
            ("action", "query"),
            ("format", "json"),
            ("formatversion", "2"),
            ("prop", "images"),
            ("imlimit", "100"),
            ("titles", title),
        ];
        let url = format!("https://{lang}.wikipedia.org/w/api.php");
        let Ok(data) = get_json(http, &url, &q).await else { continue };
        for i in data["query"]["pages"][0]["images"].as_array().into_iter().flatten() {
            let file = i["title"].as_str().and_then(|t| t.split_once(':')).map(|t| format!("File:{}", t.1));
            if let Some(f) = file.filter(|f| !f.to_lowercase().ends_with(".svg") && !titles.contains(f)) {
                titles.push(f);
            }
        }
    }
    let mut out = vec![];
    for chunk in titles.chunks(50).take(4) {
        out.extend(commons_pages(http, &[("titles", &chunk.join("|"))], 1).await.unwrap_or_default());
    }
    out
}

/// Kişinin (veya aranan kurumun) kendi resimleri ve onunla dolaylı ilgili olanlar.
pub async fn images(http: &Http, subject: &Subject, limit: usize) -> Res<Vec<Image>> {
    let portraits = file_titles(&subject.entity, "P18").join("|");
    let category = text_value(&subject.entity, "P373");
    let phrases = |prefix: &str| {
        let quoted: Vec<String> =
            subject.names.iter().map(|n| format!("{prefix}\"{}\"", n.replace('"', " "))).collect();
        quoted.join(" OR ")
    };
    // Commons'ta tam metin araması sık sık "çok yoğun" hatası verir, başlık araması vermez.
    // Bu yüzden başlık araması esastır; tam metin araması bulabildiğini ekler.
    let title_query = phrases("intitle:");
    let text_query = phrases("");
    let depicts_query = subject.id.as_ref().map(|id| format!("haswbstatement:P180={id}"));

    let main = async {
        match portraits.is_empty() {
            false => commons_pages(http, &[("titles", &portraits)], 1).await,
            true => Ok(vec![]),
        }
    };
    let cat = async {
        match &category {
            Some(c) => category_images(http, c, limit).await,
            None => Ok(vec![]),
        }
    };
    // Commons aynı adresten eşzamanlı aramaları reddedebiliyor; iki arama sırayla yapılır.
    let searches = async {
        let depicts = match &depicts_query {
            Some(q) => commons_search(http, q, limit).await,
            None => Ok(vec![]),
        };
        let titled = commons_search(http, &title_query, limit).await;
        let text = commons_search(http, &text_query, limit).await.unwrap_or_default();
        (depicts, titled.map(|t| [t, text].concat()))
    };
    let ascii = [fold(&subject.names[0])];
    let web = async {
        let found = openverse(http, &subject.names, 5).await;
        if fold(&subject.names[0]) == subject.names[0].to_lowercase() {
            return found;
        }
        // Türkçe harfli adlar bir de harfleri sadeleştirilerek aranır.
        let plain = openverse(http, &ascii, 3).await.unwrap_or_default();
        found.map(|f| [f, plain].concat())
    };
    let (main, cat, (depicts, text), open, article) =
        tokio::join!(main, cat, searches, web, article_images(http, subject));
    let mut failures = vec![];
    let mut take = |r: Res<Vec<(Image, String)>>| {
        r.unwrap_or_else(|e| {
            failures.push(e);
            vec![]
        })
    };
    // Kişiye elle bağlanmış dosyalara güvenilir; serbest metin aramasında isim şartı aranır.
    let about = |text: &str| mentions(text, &subject.names);
    let main = take(main);
    let (named, unnamed): (Vec<_>, Vec<_>) =
        [take(cat), take(depicts), article].concat().into_iter().partition(|(_, ctx)| about(ctx));
    let searched: Vec<_> = take(text).into_iter().filter(|(_, ctx)| about(ctx)).collect();
    let open = open.unwrap_or_else(|e| {
        failures.push(e);
        vec![]
    });
    // Adını taşıyan yerler ve onu anmayan dosyalar "ilgili" sayılır, sona konur.
    let namesake = |i: &Image| is_namesake_thing(&i.title, &subject.names);
    let (own, places): (Vec<Image>, Vec<Image>) = main
        .into_iter()
        .chain(named)
        .chain(searched)
        .map(|(i, _)| i)
        .chain(open)
        .partition(|i| !namesake(i));
    // Çok küçük resimler kendi grubunun sonuna gider.
    let mut own = own;
    own.sort_by_key(|i| i.width * i.height < 250_000 && i.width > 0);
    let related = places.into_iter().chain(unnamed.into_iter().map(|(i, _)| i)).map(|mut i| {
        i.group = "related";
        i
    });
    let mut seen = HashSet::new();
    let all: Vec<Image> = own
        .into_iter()
        .chain(related)
        .filter(|i| !i.original.ends_with(".svg") && seen.insert(i.original.clone()))
        .collect();
    match (all.is_empty(), failures.into_iter().next()) {
        (true, Some(e)) => Err(e),
        _ => Ok(all),
    }
}

/// Commons dosya adlarını API'nin döndürdüğü biçime getirir.
fn file_titles(entity: &Value, prop: &str) -> Vec<String> {
    values(entity, prop)
        .iter()
        .filter_map(|v| v.as_str())
        .map(|f| {
            let f = f.replace('_', " ");
            let mut c = f.chars();
            let first = c.next().map(|x| x.to_uppercase().collect::<String>()).unwrap_or_default();
            format!("File:{first}{}", c.as_str())
        })
        .collect()
}

async fn company_category(http: &Http, category: &str, cap: usize) -> Vec<Image> {
    let mut out = vec![];
    let mut queue = vec![category.to_string()];
    let mut first = true;
    let mut visited = 0;
    while let Some(cat) = queue.pop() {
        let title = format!("Category:{cat}");
        let q = [
            ("generator", "categorymembers"),
            ("gcmtitle", title.as_str()),
            ("gcmtype", "file"),
            ("gcmlimit", "50"),
        ];
        let Ok(found) = commons_pages(http, &q, cap - out.len()).await else { break };
        out.extend(found.into_iter().map(|(i, _)| i));
        visited += 1;
        if out.len() >= cap || visited > 6 {
            break;
        }
        if first {
            first = false;
            // Listenin sonundan alınır: binalar ve logolar en önce gezilir.
            queue = subcategories(http, None, &cat).await.unwrap_or_default();
            queue.sort_by_key(|c| {
                let c = fold(c);
                ["logo", "building", "headquarter", "bina", "factor", "store", "branch"].iter().any(|w| c.contains(w))
            });
        }
    }
    out.truncate(cap);
    out
}

/// Bağlı kurumların logoları, binaları ve ürünleri.
pub async fn company_images(http: &Http, links: &[Connection], limit: usize) -> Vec<Image> {
    use futures_util::{stream, StreamExt};
    let links = &links[..links.len().min(60)];
    let mut wanted: HashMap<String, (&'static str, &str)> = HashMap::new();
    let mut titles: Vec<String> = vec![];
    for l in links {
        for (prop, group) in [("P154", "logo"), ("P18", "company")] {
            for t in file_titles(&l.entity, prop) {
                if wanted.insert(t.clone(), (group, &l.name)).is_none() {
                    titles.push(t);
                }
            }
        }
    }
    let mut known = vec![];
    for chunk in titles.chunks(50) {
        let joined = chunk.join("|");
        for (mut i, _) in commons_pages(http, &[("titles", &joined)], 1).await.unwrap_or_default() {
            // Kimlik yerine başlıkla eşlenir; uzantı `title` alanında olmadığı için adresten bakılmaz.
            let Some((_, (group, name))) = wanted.iter().find(|(t, _)| {
                t.trim_start_matches("File:").rsplit_once('.').is_some_and(|(stem, _)| stem == i.title)
            }) else {
                continue;
            };
            i.group = group;
            i.about = name.to_string();
            known.push(i);
        }
    }

    // Yalnızca anılan kurumlardan logo ve ana resim yeter; arşivleri aranan kişiyi göstermez.
    let sources: Vec<(String, String)> = links
        .iter()
        .filter(|l| !l.institution)
        .filter_map(|l| Some((l.name.clone(), text_value(&l.entity, "P373")?)))
        .collect();
    let firms = sources.len().max(1);
    let firm_cap = (limit / firms).clamp(30, 200);
    let mut lists: Vec<(usize, Vec<Image>)> = stream::iter(sources.into_iter().enumerate())
        .map(|(n, (name, cat))| async move {
            let mut found = company_category(http, &cat, firm_cap).await;
            for i in &mut found {
                i.group = if fold(&i.title).split(' ').any(|w| w.starts_with("logo")) { "logo" } else { "company" };
                i.about = name.clone();
            }
            (n, found)
        })
        .buffer_unordered(3)
        .collect()
        .await;
    lists.sort_by_key(|l| l.0);

    // Commons kategorisi olmayan şirketler adlarıyla aranır.
    for l in links.iter().filter(|l| !l.institution && text_value(&l.entity, "P373").is_none()).take(12) {
        let name = [l.name.split(" (").next().unwrap_or(&l.name).to_string()];
        let query = format!("intitle:\"{}\"", name[0].replace('"', " "));
        let mut found: Vec<Image> = commons_search(http, &query, 40)
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|(i, _)| i)
            .filter(|i| mentions(&i.title, &name))
            .collect();
        for i in &mut found {
            i.group = if fold(&i.title).split(' ').any(|w| w.starts_with("logo")) { "logo" } else { "company" };
            i.about = l.name.clone();
        }
        lists.push((lists.len(), found));
    }

    let total: usize = known.len() + lists.iter().map(|l| l.1.len()).sum::<usize>();
    if total < limit {
        let names: Vec<String> =
            links.iter().filter(|l| !l.institution).take(4).map(|l| l.name.clone()).collect();
        for name in names {
            let mut found = openverse(http, std::slice::from_ref(&name), 1).await.unwrap_or_default();
            for i in &mut found {
                i.group = "company";
                i.about = name.clone();
            }
            lists.push((0, found));
        }
    }

    // Tek bir kurum listeyi doldurmasın diye her kurumdan sırayla bir resim alınır.
    let mut iters: Vec<_> = lists.into_iter().map(|l| l.1.into_iter()).collect();
    let mut mixed = vec![];
    loop {
        let before = mixed.len();
        mixed.extend(iters.iter_mut().filter_map(|i| i.next()));
        if mixed.len() == before {
            break;
        }
    }
    let mut seen = HashSet::new();
    let mut all: Vec<Image> =
        known.into_iter().chain(mixed).filter(|i| seen.insert(i.original.clone())).collect();
    all.sort_by_key(|i| i.group != "logo");
    all
}

/// Bütün resimleri tek listede birleştirir. Kişinin kendi resimleri en az beşte üç pay alır;
/// istenmişse web resimlerine de yer ayrılır.
pub fn merge_images(own: Vec<Image>, web: Vec<Image>, firms: Vec<Image>, limit: usize) -> Vec<Image> {
    let (person, related): (Vec<_>, Vec<_>) = own.into_iter().partition(|i| i.group == "person");
    let web_share = web.len().min(limit.saturating_sub(person.len() + firms.len()).max(limit / 4));
    let rest = limit - web_share;
    let share = rest.saturating_sub(firms.len()).max(rest * 3 / 5);
    let mut seen = HashSet::new();
    person
        .into_iter()
        .take(share)
        .chain(web.into_iter().take(web_share))
        .chain(firms)
        .chain(related)
        .filter(|i| seen.insert(i.original.clone()))
        .take(limit)
        .collect()
}

// ---------------------------------------------------------------- Haberler

static GDELT_LAST: tokio::sync::Mutex<Option<Instant>> = tokio::sync::Mutex::const_new(None);

/// GDELT beş saniyede bir istek kabul eder; istekler sıraya alınır.
async fn gdelt(http: &Http, subject: &Subject) -> Res<Vec<News>> {
    let query = format!("\"{}\"", subject.names[0].replace('"', " "));
    let mut last = GDELT_LAST.lock().await;
    for _ in 0..2 {
        if let Some(t) = *last {
            tokio::time::sleep(Duration::from_millis(5500).saturating_sub(t.elapsed())).await;
        }
        let resp = http
            .get("https://api.gdeltproject.org/api/v2/doc/doc")
            .query(&[
                ("query", query.as_str()),
                ("mode", "artlist"),
                ("format", "json"),
                ("maxrecords", "100"),
                ("sort", "datedesc"),
                ("timespan", "3months"),
            ])
            .timeout(Duration::from_secs(16))
            .send()
            .await;
        *last = Some(Instant::now());
        let Ok(resp) = resp else { continue };
        if !resp.status().is_success() {
            continue;
        }
        // Hata iletileri de 200 koduyla ve düz metin olarak gelebiliyor.
        let Ok(data) = serde_json::from_str::<Value>(&resp.text().await.unwrap_or_default()) else {
            continue;
        };
        return Ok(data["articles"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|a| {
                let d = s(&a["seendate"]);
                News {
                    title: s(&a["title"]).split_whitespace().collect::<Vec<_>>().join(" "),
                    url: s(&a["url"]),
                    outlet: s(&a["domain"]),
                    date: match (d.get(0..4), d.get(4..6), d.get(6..8)) {
                        (Some(y), Some(m), Some(g)) => format!("{g}.{m}.{y}"),
                        _ => String::new(),
                    },
                    via: "GDELT".into(),
                }
            })
            .collect());
    }
    Err("Güncel haber servisi (GDELT) şu an yanıt vermiyor.".into())
}

/// `{{...}}` şablonunu en üst düzeydeki `|` işaretlerinden böler.
fn split_template(body: &str) -> Vec<&str> {
    let (mut depth, mut start, mut out) = (0i32, 0, vec![]);
    let bytes = body.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match &bytes[i..(i + 2).min(bytes.len())] {
            b"{{" | b"[[" => {
                depth += 1;
                i += 2;
                continue;
            }
            b"}}" | b"]]" => {
                depth -= 1;
                i += 2;
                continue;
            }
            _ => {}
        }
        if bytes[i] == b'|' && depth == 0 {
            out.push(&body[start..i]);
            start = i + 1;
        }
        i += 1;
    }
    out.push(&body[start..]);
    out
}

fn plain_wikitext(v: &str) -> String {
    let mut out = v.replace("'''", "").replace("''", "");
    while let Some(a) = out.find("[[") {
        let Some(len) = out[a..].find("]]") else { break };
        let inner = out[a + 2..a + len].rsplit('|').next().unwrap_or("").to_string();
        out.replace_range(a..a + len + 2, &inner);
    }
    strip_html(&out)
}

/// Wikipedia maddesinde kaynak gösterilen haberleri çıkarır.
pub fn cited_news(wikitext: &str) -> Vec<News> {
    let mut out = vec![];
    for (at, _) in wikitext.match_indices("{{") {
        let body = &wikitext[at + 2..];
        let name = body.split(['|', '}']).next().unwrap_or("").trim().to_lowercase().replace('_', " ");
        if !matches!(name.as_str(), "cite news" | "haber kaynağı") {
            continue;
        }
        let mut depth = 1;
        let mut end = None;
        let b = body.as_bytes();
        let mut i = 0;
        while i + 1 < b.len() {
            match &b[i..i + 2] {
                b"{{" => {
                    depth += 1;
                    i += 2;
                }
                b"}}" => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(i);
                        break;
                    }
                    i += 2;
                }
                _ => i += 1,
            }
        }
        let Some(end) = end else { continue };
        let params: HashMap<String, String> = split_template(&body[..end])
            .into_iter()
            .skip(1)
            .filter_map(|p| p.split_once('='))
            .map(|(k, v)| (k.trim().to_lowercase(), plain_wikitext(v)))
            .filter(|(_, v)| !v.is_empty())
            .collect();
        let get = |keys: &[&str]| keys.iter().find_map(|k| params.get(*k).cloned()).unwrap_or_default();
        let (title, url) = (get(&["başlık", "title"]), get(&["url"]));
        if title.is_empty() || !(url.starts_with("http://") || url.starts_with("https://")) {
            continue;
        }
        let host = url::Url::parse(&url)
            .ok()
            .and_then(|u| u.host_str().map(|h| h.trim_start_matches("www.").to_string()))
            .unwrap_or_default();
        let outlet = get(&["gazete", "çalışma", "newspaper", "work", "yayıncı", "publisher", "website", "ajans", "agency"]);
        out.push(News {
            title,
            url,
            outlet: if outlet.is_empty() { host } else { outlet },
            date: get(&["tarih", "date"]),
            via: "Wikipedia".into(),
        });
    }
    out
}

async fn wikipedia_news(http: &Http, subject: &Subject) -> Res<Vec<News>> {
    let mut out = vec![];
    for lang in ["tr", "en"] {
        let Some(title) = subject.entity["sitelinks"][format!("{lang}wiki")]["title"].as_str() else {
            continue;
        };
        let data = get_json(
            http,
            &format!("https://{lang}.wikipedia.org/w/api.php"),
            &[
                ("action", "query"),
                ("format", "json"),
                ("formatversion", "2"),
                ("prop", "revisions"),
                ("rvprop", "content"),
                ("rvslots", "main"),
                ("titles", title),
            ],
        )
        .await?;
        let text = &data["query"]["pages"][0]["revisions"][0]["slots"]["main"]["content"];
        out.extend(cited_news(text.as_str().unwrap_or_default()));
    }
    Ok(out)
}

/// Dönen ikinci değer, kaynaklardan biri yanıt vermediyse kullanıcıya gösterilecek nottur.
pub async fn news(http: &Http, subject: &Subject) -> Res<(Vec<News>, Option<String>)> {
    let (recent, cited) = tokio::join!(gdelt(http, subject), wikipedia_news(http, subject));
    let note = recent.as_ref().err().or(cited.as_ref().err()).cloned();
    let mut urls = HashSet::new();
    let mut titles = HashSet::new();
    let mut fresh = |list: Vec<News>, max: usize| -> Vec<News> {
        // Başlığında isim geçen haberler öne alınır.
        let (named, other): (Vec<_>, Vec<_>) =
            list.into_iter().partition(|n| mentions(&n.title, &subject.names));
        named
            .into_iter()
            .chain(other)
            .filter(|n| !n.title.is_empty() && urls.insert(n.url.clone()) && titles.insert(fold(&n.title)))
            .take(max)
            .collect()
    };
    let mut all = fresh(recent.unwrap_or_default(), 60);
    all.extend(fresh(cited.unwrap_or_default(), 60));
    match (all.is_empty(), note) {
        (true, Some(e)) => Err(e),
        (_, note) => Ok((all, note)),
    }
}

// ---------------------------------------------------------------- Şirketler

/// Aranan kişi veya kurumla bağlantılı bir kurum.
#[derive(Clone)]
pub struct Connection {
    pub id: String,
    pub name: String,
    pub relation: String,
    pub entity: Value,
    /// Takım, federasyon, parti gibi: logosu alınır ama şirket listesinde gösterilmez.
    pub institution: bool,
}

const ROLES: [(&str, &str); 6] = [
    ("P112", "Kurucusu"),
    ("P169", "CEO"),
    ("P488", "Başkanı"),
    ("P1037", "Yöneticisi"),
    ("P3320", "Yönetim kurulu üyesi"),
    ("P127", "Sahibi"),
];

fn is_org(e: &Value) -> bool {
    ["P452", "P1454", "P169", "P112", "P1128", "P159", "P488", "P749", "P355"]
        .iter()
        .any(|p| !values(e, p).is_empty())
}

fn is_human(e: &Value) -> bool {
    ids(e, "P31").iter().any(|k| k == "Q5")
}

async fn statement_search(http: &Http, terms: &[String]) -> Res<Vec<String>> {
    if terms.is_empty() {
        return Ok(vec![]);
    }
    let data = get_json(
        http,
        WIKIDATA,
        &[
            ("action", "query"),
            ("format", "json"),
            ("list", "search"),
            ("srsearch", &format!("haswbstatement:{}", terms.join("|"))),
            ("srnamespace", "0"),
            ("srlimit", "60"),
        ],
    )
    .await?;
    Ok(data["query"]["search"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|h| h["title"].as_str().map(String::from))
        .collect())
}

/// Marka, şirket, kulüp veya federasyon mu? Okul, ülke ve şehirler sayılmaz.
fn is_mentioned_org(e: &Value) -> bool {
    let kinds = ids(e, "P31");
    let brand = kinds.iter().any(|k| ["Q431289", "Q4830453", "Q783794", "Q6881511"].contains(&k.as_str()));
    let place = ["P1082", "P36", "P297", "P2196"].iter().any(|p| !values(e, p).is_empty());
    let name = ["tr", "en"].map(|l| fold(e["labels"][l]["value"].as_str().unwrap_or_default())).join(" ");
    let school = ["lise", "okul", "univers", "school", "college", "akademi", "academy", "fakulte"]
        .iter()
        .any(|s| name.split(' ').any(|w| w.starts_with(s)));
    (brand || is_org(e)) && !is_human(e) && !place && !school
}

/// Wikipedia maddesinin giriş bölümündeki bağlantıların Wikidata kimlikleri.
async fn lead_links(http: &Http, subject: &Subject) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for lang in ["tr", "en"] {
        let Some(title) = subject.entity["sitelinks"][format!("{lang}wiki")]["title"].as_str() else {
            continue;
        };
        let url = format!("https://{lang}.wikipedia.org/w/api.php");
        // Bilgi kutusu ve altlıktaki toplu bağlantılar girmesin diye giriş metni okunur.
        let q = [
            ("action", "query"),
            ("format", "json"),
            ("formatversion", "2"),
            ("prop", "revisions"),
            ("rvprop", "content"),
            ("rvslots", "main"),
            ("rvsection", "0"),
            ("titles", title),
        ];
        let Ok(data) = get_json(http, &url, &q).await else { continue };
        let text = s(&data["query"]["pages"][0]["revisions"][0]["slots"]["main"]["content"]);
        let mut titles = vec![];
        for part in text.split("[[").skip(1) {
            let target = part.split("]]").next().unwrap_or("").split(['|', '#']).next().unwrap_or("").trim();
            if !target.is_empty() && !target.contains(':') && !titles.contains(&target) {
                titles.push(target);
            }
        }
        titles.truncate(50);
        if titles.is_empty() {
            continue;
        }
        let q = [
            ("action", "query"),
            ("format", "json"),
            ("formatversion", "2"),
            ("prop", "pageprops"),
            ("ppprop", "wikibase_item"),
            ("redirects", "1"),
            ("titles", &titles.join("|")),
        ];
        let Ok(data) = get_json(http, &url, &q).await else { continue };
        for p in data["query"]["pages"].as_array().into_iter().flatten() {
            if let Some(id) = p["pageprops"]["wikibase_item"].as_str() {
                if !out.iter().any(|x| x == id) {
                    out.push(id.into());
                }
            }
        }
    }
    out
}

/// Doğrudan bağlı şirketler, onların çatı şirketleri ve aynı çatının altındakiler.
pub async fn connections(http: &Http, subject: &Subject) -> Res<Vec<Connection>> {
    const PROPS: &str = "labels|descriptions|claims";
    let Some(id) = &subject.id else { return Ok(vec![]) };
    let me = &subject.entity;
    let mut out: Vec<Connection> = vec![];
    let mut seen: HashSet<String> = HashSet::from([id.clone()]);
    let mut add = |out: &mut Vec<Connection>, cid: &str, e: &Value, relation: String, institution: bool| {
        let name = label(e, "labels");
        if !name.is_empty() && !is_human(e) && seen.insert(cid.to_string()) {
            out.push(Connection { id: cid.into(), name, relation, entity: e.clone(), institution });
        }
    };

    // 1. Doğrudan bağlar ve aile şirketleri
    let family = ids(me, "P53");
    let mut terms: Vec<String> = ROLES.iter().map(|(p, _)| format!("{p}={id}")).collect();
    terms.extend(family.iter().flat_map(|f| [format!("P127={f}"), format!("P112={f}")]));
    let owned: Vec<String> = ids(me, "P1830").into_iter().take(20).collect();
    let worked: Vec<String> = ids(me, "P108").into_iter().take(20).collect();
    let mut order = statement_search(http, &terms).await?;
    order.extend(owned.iter().chain(&worked).cloned());
    let mut unique = HashSet::new();
    order.retain(|i| i != id && unique.insert(i.clone()));
    let info = entities(http, &order, PROPS).await?;

    let mut holdings: Vec<String> = vec![];
    // Çatı şirket yalnızca kurumun kendisinden ya da kişinin yönettiği şirketten aranır;
    // sahibi olunan bir şirketin diğer ortakları aranan kişiyle ilgili değildir.
    let mut climb: Vec<String> = vec![];
    if !is_human(me) && is_org(me) {
        holdings.push(id.clone());
        climb.push(id.clone());
    }
    for cid in &order {
        let Some(e) = info.get(cid) else { continue };
        let mut roles: Vec<&str> =
            ROLES.iter().filter(|(p, _)| ids(e, p).contains(id)).map(|(_, r)| *r).collect();
        if owned.contains(cid) && !roles.contains(&"Sahibi") {
            roles.push("Sahibi");
        }
        let kin = ["P127", "P112"].iter().any(|p| ids(e, p).iter().any(|x| family.contains(x)));
        if roles.is_empty() && kin {
            roles.push("Aile şirketi");
        }
        let controls = !roles.is_empty();
        if worked.contains(cid) {
            roles.push("Çalıştığı kurum");
        }
        if roles.is_empty() || !(is_org(e) || worked.contains(cid)) {
            continue;
        }
        if controls && holdings.len() < 12 {
            holdings.push(cid.clone());
            if is_human(me) && !roles.contains(&"Sahibi") && !roles.contains(&"Kurucusu") {
                climb.push(cid.clone());
            }
        }
        add(&mut out, cid, e, roles.join(", "), false);
    }

    // 2. Çatı şirketler. Çok ortaklı şirketlerde ortaklar (fonlar gibi) çatı sayılmaz.
    let above: Vec<String> = climb
        .iter()
        .filter_map(|h| if h == id { Some(me) } else { info.get(h) })
        .flat_map(|e| {
            let owners = current_ids(e, "P127");
            let owners = if owners.len() <= 2 { owners } else { vec![] };
            current_ids(e, "P749").into_iter().chain(owners)
        })
        .filter(|p| p != id && !holdings.contains(p))
        .collect::<HashSet<_>>()
        .into_iter()
        .take(10)
        .collect();
    let mut names: HashMap<String, String> =
        out.iter().map(|c| (c.id.clone(), c.name.clone())).collect();
    names.insert(id.clone(), label(me, "labels"));
    let mut everything = info;
    for (pid, e) in entities(http, &above, PROPS).await? {
        if is_org(&e) && !is_human(&e) {
            names.insert(pid.clone(), label(&e, "labels"));
            add(&mut out, &pid, &e, "Çatı şirket".into(), false);
            holdings.push(pid.clone());
            everything.insert(pid, e);
        }
    }

    // 3. Çatının altındaki şirketler
    let terms: Vec<String> =
        holdings.iter().flat_map(|h| [format!("P749={h}"), format!("P127={h}")]).collect();
    let mut below = statement_search(http, &terms).await?;
    let listed: Vec<(String, String)> = holdings
        .iter()
        .filter_map(|h| Some((h, if h == id { me } else { everything.get(h)? })))
        .flat_map(|(h, e)| current_ids(e, "P355").into_iter().map(move |c| (c, h.clone())))
        .collect();
    below.extend(listed.iter().map(|(c, _)| c.clone()));
    let mut unique = HashSet::new();
    below.retain(|i| i != id && !names.contains_key(i) && unique.insert(i.clone()));
    below.truncate(60);
    let children = entities(http, &below, PROPS).await?;
    for cid in &below {
        let Some(e) = children.get(cid) else { continue };
        let parent = current_ids(e, "P749")
            .into_iter()
            .chain(current_ids(e, "P127"))
            .chain(listed.iter().filter(|(c, _)| c == cid).map(|(_, h)| h.clone()))
            .find_map(|p| holdings.contains(&p).then(|| names.get(&p).cloned()).flatten());
        if let (Some(parent), true) = (parent, is_org(e)) {
            add(&mut out, cid, e, format!("Bağlı olduğu şirket: {parent}"), false);
        }
    }

    // 4. Wikidata'da bağı yazılmamış kurumlar: Wikipedia maddesinin girişinde anılanlar
    if is_human(me) && out.len() < 8 {
        let near = lead_links(http, subject).await;
        let info = entities(http, &near, PROPS).await?;
        let surname = fold(&subject.names[0]).split(' ').next_back().unwrap_or_default().to_string();
        let namesake = |c: &str| {
            info.get(c).is_some_and(|e| fold(&label(e, "labels")).split(' ').any(|w| w == surname))
        };
        let mut near: Vec<&String> = near.iter().filter(|c| info.get(*c).is_some_and(is_mentioned_org)).collect();
        near.sort_by_key(|c| !namesake(c));
        for cid in near.into_iter().take(8) {
            let e = &info[cid];
            let relation = if namesake(cid) { "Aynı adı taşıyan marka" } else { "Vikipedi maddesinde anılıyor" };
            add(&mut out, cid, e, relation.into(), !namesake(cid));
        }
    }

    // 5. Oynadığı takım ve partisi. Okullar bilerek alınmaz: kişiyi değil binayı gösterirler.
    let teams: Vec<String> =
        ["P54", "P102"].iter().flat_map(|p| ids(me, p).into_iter().take(4)).collect();
    let info = entities(http, &teams, PROPS).await?;
    for cid in &teams {
        if let Some(e) = info.get(cid) {
            add(&mut out, cid, e, String::new(), true);
        }
    }
    Ok(out)
}

/// Aranan şeyin kendisi bir kurumsa onu da bağlantı biçiminde verir.
pub fn itself(subject: &Subject) -> Connection {
    Connection {
        id: subject.id.clone().unwrap_or_default(),
        name: label(&subject.entity, "labels"),
        relation: "Aranan kurum".into(),
        entity: subject.entity.clone(),
        institution: is_human(&subject.entity) || !is_org(&subject.entity),
    }
}

pub async fn companies(http: &Http, subject: &Subject, links: &[Connection]) -> Res<Vec<Company>> {
    let own = itself(subject);
    let list: Vec<&Connection> =
        std::iter::once(&own).chain(links).filter(|c| !c.institution && !c.name.is_empty()).collect();
    let refs: Vec<String> = list
        .iter()
        .flat_map(|c| ["P452", "P159"].iter().flat_map(|p| ids(&c.entity, p).into_iter().take(3)))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let names = labels(http, &refs).await?;
    Ok(list
        .into_iter()
        .map(|c| {
            let e = &c.entity;
            Company {
                name: c.name.clone(),
                relation: c.relation.clone(),
                description: label(e, "descriptions"),
                industry: join_labels(&ids(e, "P452"), &names, 3),
                founded: values(e, "P571").first().and_then(|v| wikidata_date(v)).unwrap_or_default(),
                place: join_labels(&ids(e, "P159"), &names, 1),
                website: text_value(e, "P856").unwrap_or_default(),
                page: format!("https://www.wikidata.org/wiki/{}", c.id),
            }
        })
        .collect())
}

// ---------------------------------------------------------------- Biyografi ve bağlantılar

pub async fn bio(http: &Http, subject: &Subject) -> Res<Option<Bio>> {
    let Some(id) = &subject.id else { return Ok(None) };
    let e = &subject.entity;
    let mut out = Bio { facts_page: format!("https://www.wikidata.org/wiki/{id}"), ..Default::default() };

    for lang in ["tr", "en"] {
        let Some(title) = e["sitelinks"][format!("{lang}wiki")]["title"].as_str() else { continue };
        let data = get_json(
            http,
            &format!("https://{lang}.wikipedia.org/w/api.php"),
            &[
                ("action", "query"),
                ("format", "json"),
                ("formatversion", "2"),
                ("prop", "extracts|info"),
                ("inprop", "url"),
                ("exintro", "1"),
                ("explaintext", "1"),
                ("redirects", "1"),
                ("titles", title),
            ],
        )
        .await?;
        let page = &data["query"]["pages"][0];
        let text = s(&page["extract"]).trim().to_string();
        if !text.is_empty() {
            out.text = text;
            out.page = s(&page["fullurl"]);
            break;
        }
    }

    const LINKED: [(&str, &str, usize); 6] = [
        ("P19", "Doğum yeri", 1),
        ("P27", "Vatandaşlık", 3),
        ("P106", "Meslek", 6),
        ("P69", "Eğitim", 6),
        ("P39", "Görevler", 8),
        ("P166", "Ödüller", 10),
    ];
    let refs: Vec<String> = LINKED
        .iter()
        .flat_map(|(p, _, n)| ids(e, p).into_iter().take(*n))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let names = labels(http, &refs).await?;
    let mut fact = |l: &str, v: String| {
        if !v.is_empty() {
            out.facts.push(Fact { label: l.into(), value: v });
        }
    };
    let date = |p: &str| values(e, p).first().and_then(|v| wikidata_date(v)).unwrap_or_default();
    fact("Tanım", label(e, "descriptions"));
    fact("Doğum tarihi", date("P569"));
    fact("Ölüm tarihi", date("P570"));
    fact("Kuruluş", date("P571"));
    for (p, l, n) in LINKED {
        fact(l, join_labels(&ids(e, p), &names, n));
    }
    Ok((!out.text.is_empty() || !out.facts.is_empty()).then_some(out))
}

pub fn links(subject: &Subject) -> Vec<Link> {
    const SITES: [(&str, &str, &str); 12] = [
        ("P856", "Resmî site", ""),
        ("P2002", "X (Twitter)", "https://x.com/"),
        ("P2003", "Instagram", "https://www.instagram.com/"),
        ("P2013", "Facebook", "https://www.facebook.com/"),
        ("P2397", "YouTube", "https://www.youtube.com/channel/"),
        ("P7085", "TikTok", "https://www.tiktok.com/@"),
        ("P6634", "LinkedIn", "https://www.linkedin.com/in/"),
        ("P4264", "LinkedIn (şirket)", "https://www.linkedin.com/company/"),
        ("P2037", "GitHub", "https://github.com/"),
        ("P345", "IMDb", "https://www.imdb.com/name/"),
        ("P1902", "Spotify", "https://open.spotify.com/artist/"),
        ("P1960", "Google Akademik", "https://scholar.google.com/citations?user="),
    ];
    let mut out: Vec<Link> = SITES
        .iter()
        .filter_map(|(p, l, prefix)| {
            let v = text_value(&subject.entity, p)?;
            Some(Link { label: (*l).into(), url: format!("{prefix}{v}") })
        })
        .collect();
    for (lang, l) in [("tr", "Vikipedi (Türkçe)"), ("en", "Wikipedia (İngilizce)")] {
        if let Some(t) = subject.entity["sitelinks"][format!("{lang}wiki")]["title"].as_str() {
            if let Ok(mut u) = url::Url::parse(&format!("https://{lang}.wikipedia.org/")) {
                u.set_path(&format!("wiki/{}", t.replace(' ', "_")));
                out.push(Link { label: l.into(), url: u.into() });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn dates_follow_their_precision() {
        let d = |t: &str, p: u64| wikidata_date(&json!({"time": t, "precision": p}));
        assert_eq!(d("+1946-09-08T00:00:00Z", 11).unwrap(), "8 Eylül 1946");
        assert_eq!(d("+1976-04-00T00:00:00Z", 10).unwrap(), "Nisan 1976");
        assert_eq!(d("+1976-00-00T00:00:00Z", 9).unwrap(), "1976");
        assert_eq!(d("-0044-03-15T00:00:00Z", 11).unwrap(), "15 Mart MÖ 44");
        assert_eq!(d("+1900-00-00T00:00:00Z", 7), None);
    }

    #[test]
    fn cited_news_reads_both_languages() {
        let w = "Metin{{Haber kaynağı|başlık=Nobel [[Nobel Ödülü|ödülü]] geldi|url=https://www.ornek.com/a|tarih=7 Ekim 2015|gazete=''Örnek''}} ve \
                 {{cite news |title=DNA {{lang|en|repair}} |url=https://x.org/b |work=[[The Times]]}} \
                 {{cite web|title=Haber değil|url=https://x.org/c}} {{cite news|title=Bozuk|url=javascript:x}} {{cite news|title=Kapanmamış|url=https://y";
        let n = cited_news(w);
        assert_eq!(n.len(), 2);
        assert_eq!((n[0].title.as_str(), n[0].outlet.as_str()), ("Nobel ödülü geldi", "Örnek"));
        assert_eq!((n[1].url.as_str(), n[1].outlet.as_str()), ("https://x.org/b", "The Times"));
    }

    #[test]
    fn large_version_never_upscales() {
        let t = "https://thumb.wikimedia.org/a/500px-X.jpg";
        assert!(commons_large(t, "orig", 4000).contains("/1920px-"));
        assert!(commons_large(t, "orig", 1200).contains("/960px-"));
        assert_eq!(commons_large(t, "orig", 900), "orig");
    }

    #[test]
    fn merging_keeps_room_for_the_person() {
        let img = |n: usize, group| Image {
            id: format!("{group}{n}"),
            group,
            about: String::new(),
            title: String::new(),
            thumb: String::new(),
            original: format!("{group}{n}"),
            large: String::new(),
            width: 0,
            height: 0,
            page: String::new(),
            author: String::new(),
            license: String::new(),
            license_url: String::new(),
            provider: String::new(),
        };
        let many = |g, n| (0..n).map(|i| img(i, g)).collect::<Vec<_>>();
        let count = |l: &[Image], g| l.iter().filter(|i| i.group == g).count();
        let full = merge_images(many("person", 500), vec![], many("logo", 500), 200);
        assert_eq!((full.len(), count(&full, "person"), count(&full, "logo")), (200, 120, 80));
        let few = merge_images([many("person", 5), many("related", 9)].concat(), vec![], many("logo", 3), 200);
        assert_eq!((few.len(), count(&few, "related")), (17, 9));
        let web = merge_images(many("person", 500), many("web", 500), many("logo", 500), 200);
        assert_eq!((web.len(), count(&web, "person"), count(&web, "web"), count(&web, "logo")), (200, 90, 50, 60));
    }

    #[test]
    fn ended_ownership_is_ignored() {
        let claim = |id: &str, q: Value| json!({"rank": "normal", "qualifiers": q, "mainsnak": {"datavalue": {"value": {"id": id}}}});
        let e = json!({"claims": {"P127": [claim("Q1", json!({"P582": [{}]})), claim("Q2", json!({}))]}});
        assert_eq!(current_ids(&e, "P127"), ["Q2"]);
    }

    #[test]
    fn only_portrait_subcategories() {
        assert!(is_portrait_subcategory("Barack Obama", "Barack Obama in 2009"));
        assert!(is_portrait_subcategory("Barack Obama", "Barack Obama by year"));
        assert!(!is_portrait_subcategory("Barack Obama", "Barack Obama Presidential Center"));
    }

    /// Gerçek servislere bağlanır: `cargo test -- --ignored`
    #[tokio::test]
    #[ignore]
    async fn live_search() {
        let http = crate::net::client();
        let c = candidates(&http, "Aziz Sancar").await.unwrap();
        println!("{c:#?}");
        let sub = subject(&http, "Aziz Sancar", Some(c[0].id.clone())).await.unwrap();
        let t = Instant::now();
        let timed = async { (images(&http, &sub, 50).await, t.elapsed()) };
        let ((i, took), n, b) = tokio::join!(timed, news(&http, &sub), bio(&http, &sub));
        let i = i.unwrap();
        println!("resimler {took:?}, hepsi {:?}", t.elapsed());
        println!("{} resim", i.len());
        for x in &i {
            println!("  {} [{}] {}", x.title, x.provider, x.license);
        }
        println!("haber: {:?}", n.as_ref().map(|(l, e)| (l.len(), e.clone())));
        let b = b.unwrap().unwrap();
        println!("{:#?} {:#?}", b.facts, links(&sub));
        assert!(i.len() >= 5 && b.text.contains("Sancar"));
    }

    #[tokio::test]
    #[ignore]
    async fn live_images_show_the_person() {
        let http = crate::net::client();
        let c = candidates(&http, "Barış Manço").await.unwrap();
        println!("{c:?}");
        let sub = subject(&http, "Barış Manço", Some(c[0].id.clone())).await.unwrap();
        let list = images(&http, &sub, 50).await.unwrap();
        for x in &list {
            println!("  {}", x.title);
        }
        assert!(!list.is_empty());
    }

    async fn show_companies(q: &str, limit: usize) {
        let http = crate::net::client();
        let t = Instant::now();
        let c = candidates(&http, q).await.unwrap();
        println!("{q} → {} ({:?})", c[0].description, t.elapsed());
        let sub = subject(&http, q, Some(c[0].id.clone())).await.unwrap();
        let mut near = connections(&http, &sub).await.unwrap();
        let list = companies(&http, &sub, &near).await.unwrap();
        near.extend(Some(itself(&sub)).filter(|c| !c.institution));
        println!("{} kayıt ({:?})", list.len(), t.elapsed());
        for x in &list {
            println!("  {} | {} | {} | {} | {}", x.name, x.relation, x.industry, x.founded, x.place);
        }
        assert!(!list.is_empty());
        let (own, firms) = tokio::join!(images(&http, &sub, limit), company_images(&http, &near, limit));
        let all = merge_images(own.unwrap(), vec![], firms, limit);
        println!("{} resim ({:?})", all.len(), t.elapsed());
        for g in ["person", "logo", "company", "related"] {
            let of: Vec<_> = all.iter().filter(|i| i.group == g).collect();
            println!("== {g}: {}", of.len());
            for i in of.iter().take(14) {
                println!("  [{}] {}", i.about, i.title);
            }
        }
    }

    #[tokio::test]
    #[ignore]
    async fn live_little_known_person() {
        show_companies("Abdullah Kığılı", 200).await;
    }

    #[tokio::test]
    #[ignore]
    async fn live_group_of_companies() {
        show_companies("Ali Koç", 200).await;
    }

    #[tokio::test]
    #[ignore]
    async fn live_companies_of_person() {
        show_companies("Elon Musk", 1000).await;
    }

    #[tokio::test]
    #[ignore]
    async fn live_company_itself() {
        show_companies("Baykar", 200).await;
    }
}
